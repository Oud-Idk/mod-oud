use crate::features::tickets::database;
use crate::features::tickets::types::TicketLogPayload;
use crate::shared::task;
use sqlx::PgPool;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tracing::{debug, error, info, instrument};

/// Starts the background worker that batches ticket message logs and flushes them to the database.
pub fn start_ticket_logger(rx: UnboundedReceiver<TicketLogPayload>, pool: PgPool) {
    task::spawn("ticket_logger_worker", async move {
        let stream = UnboundedReceiverStream::new(rx)
            .map(|payload| {
                debug!(
                    ticket_channel_id = %payload.ticket_channel_id,
                    message_id = %payload.message_id,
                    author_id = %payload.author_id,
                    "ticket log payload received"
                );
                payload
            })
            .chunks_timeout(100, Duration::from_secs(2));

        tokio::pin!(stream);

        while let Some(mut batch) = stream.next().await {
            let batch_size = batch.len();
            if let Err(e) = flush_batch(&pool, &mut batch).await {
                error!(error = ?e, batch_size, "ticket log flush failed");
            }
        }

        info!("ticket logger channel closed; worker task stopped");
    });
}

#[instrument(skip(db, buffer))]
async fn flush_batch(db: &PgPool, buffer: &mut Vec<TicketLogPayload>) -> Result<(), sqlx::Error> {
    let records = std::mem::replace(buffer, Vec::with_capacity(100));
    let batch_size = records.len();
    database::flush_ticket_logs_to_db(db, &records).await?;
    debug!(batch_size, "committed ticket log batch to database");

    Ok(())
}
