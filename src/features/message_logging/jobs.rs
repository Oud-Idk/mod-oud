use super::database::{prune_old_deleted_logs, prune_old_modified_logs};
use crate::shared::{
    locking::{WorkerLock, run_under_lock},
    task,
};
use chrono::{Duration as ChronoDuration, Utc};
use fred::clients::Client;
use sqlx::PgPool;
use std::time::Duration;
use tracing::warn;

/// Prunes old logs
pub fn start_prune_message_logging_worker(db: PgPool, redis_client: Client) {
    task::spawn("prune_message_logging_worker", async move {
        let lock = WorkerLock::new("prune_message_logging_worker");
        loop {
            tokio::time::sleep(Duration::from_mins(10)).await;
            let now = Utc::now();

            run_under_lock(&redis_client, &lock, 3, async {
                let cutoff = now - ChronoDuration::days(30);
                if let Err(e) = prune_old_deleted_logs(&db, cutoff).await {
                    warn!(error = %e, "prune old deleted logs in database");
                }
                if let Err(e) = prune_old_modified_logs(&db, cutoff).await {
                    warn!(error = %e, "prune old modified logs in database");
                }
            })
            .await;
        }
    });
}
