use crate::shared::task;
use chrono::Utc;
use fred::prelude::*;
use fred::types::{Expiration, SetOptions};
use std::future::Future;
use tokio::sync::oneshot;
use tokio::time::{self, Duration};
use tracing::{info, instrument, trace, warn};

/// Owns a distributed Redis lock. Releasing the lock (or dropping the guard)
/// stops the renewal watchdog and deletes the key.
pub struct LockGuard {
    client: Client,
    key: String,
    value: String,
    cancel_tx: Option<oneshot::Sender<()>>,
}

impl LockGuard {
    /// Explicitly release the lock. This stops the watchdog immediately and deletes the key in Redis.
    ///
    /// # Errors
    /// Returns an error if the Lua deletion script cannot be evaluated against Redis.
    #[instrument(skip(self), fields(key = %self.key, value = %self.value))]
    pub async fn release(mut self) -> Result<bool, Error> {
        // Stop the watchdog background task first
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(());
        }

        let script = r#"
            if redis.call("get", KEYS[1]) == ARGV[1] then
                return redis.call("del", KEYS[1])
            else
                return 0
            end
        "#;

        let res: u32 = self
            .client
            .eval(script, self.key.clone(), self.value.clone())
            .await?;
        Ok(res == 1)
    }
}

// If the guard goes out of scope because of a panic or early return,
// we drop the sender
impl Drop for LockGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Acquires a distributed Redis lock. Extends the TTL every `heartbeat_interval_secs`.
/// Returns `None` if the lock is already held by someone else.
///
/// # Errors
/// Returns an error if the initial lock acquisition fails against Redis.
#[instrument(skip(client), fields(key = %key, value = %value))]
pub async fn acquire_lock(
    client: &Client,
    key: &str,
    value: &str,
    heartbeat_interval_secs: u64,
) -> Result<Option<LockGuard>, Error> {
    // We set the initial TTL to 3x the heartbeat.
    // If a heartbeat fails once due to a transient network hiccup, we don't instantly lose the lock.
    let ttl_secs = heartbeat_interval_secs * 3;

    let res: Option<String> = client
        .set(
            key,
            value,
            Some(Expiration::EX(i64::try_from(ttl_secs).unwrap_or(i64::MAX))),
            Some(SetOptions::NX),
            false,
        )
        .await?;

    if res.is_none() {
        return Ok(None);
    }

    let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();

    // Spawn the background watchdog to periodically extend the lock TTL
    let client_clone = client.clone();
    let key_string = key.to_string();
    let value_string = value.to_string();

    // Quiet: the watchdog is released on purpose every few seconds, so an exit line per
    // acquisition is a flood. A panic in here still logs, and the renewals are traced.
    task::spawn_quiet("lock_heartbeat", async move {
        let mut interval = time::interval(Duration::from_secs(heartbeat_interval_secs));
        // Skip the immediate first tick, as `time::interval` fires instantly on creation.
        interval.tick().await;

        loop {
            tokio::select! {
                _ = &mut cancel_rx => {
                    // Lock was explicitly released or the guard was dropped. Stop renewing.
                    break;
                }
                _ = interval.tick() => {
                    // Lua script: Only extend the expiration if we still own the lock!
                    let script = r#"
                        if redis.call("get", KEYS[1]) == ARGV[1] then
                            return redis.call("expire", KEYS[1], ARGV[2])
                        else
                            return 0
                        end
                    "#;

                    let args = vec![value_string.clone(), ttl_secs.to_string()];
                    let res: Result<u32, Error> = client_clone
                        .eval(script, key_string.clone(), args)
                        .await;

                    match res {
                        Ok(1) => {
                            trace!(key = %key_string, "lock TTL extended");
                        }
                        Ok(_) => {
                            warn!(key = %key_string, "lock renewal failed; ownership may have been lost");
                            break;
                        }
                        Err(err) => {
                            warn!(key = %key_string, ?err, "lock renewal to redis failed");
                        }
                    }
                }
            }
        }
    });

    Ok(Some(LockGuard {
        client: client.clone(),
        key: key.to_string(),
        value: value.to_string(),
        cancel_tx: Some(cancel_tx),
    }))
}

/// Identity for one periodic worker run, used to fence its distributed lock.
pub struct WorkerLock {
    /// Redis key for the distributed lock.
    pub key: String,
    /// Fencing value that proves ownership at release.
    pub value: String,
}

impl WorkerLock {
    /// Builds the lock key and fencing value, and logs the worker start.
    pub fn new(job: &'static str) -> Self {
        let value = format!("worker-{}", Utc::now().timestamp_millis());
        info!(job, worker_id = %value, "worker started");
        Self {
            key: format!("lock:{job}"),
            value,
        }
    }
}

/// Runs one unit of periodic work under a distributed lock, logging every lock outcome.
///
/// The work future owns its own failure logging, so each caller keeps its specific message.
pub async fn run_under_lock<Fut>(redis: &Client, lock: &WorkerLock, heartbeat_secs: u64, work: Fut)
where
    Fut: Future<Output = ()>,
{
    match acquire_lock(redis, &lock.key, &lock.value, heartbeat_secs).await {
        Ok(Some(guard)) => {
            work.await;
            match guard.release().await {
                Ok(true) => trace!(lock_key = %lock.key, "lock released"),
                Ok(false) => warn!(lock_key = %lock.key, "lock no longer owned at release"),
                Err(e) => warn!(error = ?e, lock_key = %lock.key, "lock release failed"),
            }
        }
        Ok(None) => trace!(lock_key = %lock.key, "lock held by another instance"),
        Err(e) => warn!(error = ?e, lock_key = %lock.key, "lock acquisition failed"),
    }
}
