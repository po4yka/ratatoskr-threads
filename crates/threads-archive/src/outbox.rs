//! The outbox and the inbox of this service on `ratatoskr-service-runtime`.
//!
//! The relay of the crate publishes each row. It keeps every published row, because a removal that
//! Knowledge has not acknowledged must be published again. [`keep_up`] does what the relay then
//! leaves to the service: it queues a due removal again, refreshes the gauges and deletes the rows
//! that nothing needs any more.

use std::time::Duration;

use ratatoskr_event_envelope::EventEnvelope;
use ratatoskr_service_runtime::{
    Attempt, BoxError, Inbox, Outbox, OutboxMessage, Publisher, Relay, RelaySettings, SchemaName,
};
use sqlx::{PgConnection, PgPool};
use tokio::time::Instant;

use crate::removal_acknowledgement::{self as removal, ResendPolicy};
use crate::{Database, PersistenceError};

/// The wait between two passes of [`keep_up`].
const UPKEEP_INTERVAL: Duration = Duration::from_secs(1);

/// How long a published row stays: the 7 days for which the streams keep a message.
const KEEP_PUBLISHED: Duration = Duration::from_hours(7 * 24);

/// The wait after a deletion that left no old row.
const CLEANUP_INTERVAL: Duration = Duration::from_hours(1);

/// Old rows that one pass deletes.
const CLEANUP_BATCH: i64 = 100;

fn schema() -> Result<SchemaName, sqlx::Error> {
    SchemaName::parse("threads_archive").map_err(|error| sqlx::Error::Configuration(error.into()))
}

/// The inbox of this service.
pub(crate) fn inbox() -> Result<Inbox, sqlx::Error> {
    Ok(Inbox::new(schema()?))
}

/// Queues `envelope` in the caller's transaction, on the subject of its event type.
pub(crate) async fn enqueue(
    connection: &mut PgConnection,
    envelope: &EventEnvelope,
) -> Result<(), sqlx::Error> {
    let message =
        OutboxMessage::event(envelope).map_err(|error| sqlx::Error::Encode(error.into()))?;
    Outbox::new(schema()?).enqueue(connection, &message).await?;
    Ok(())
}

/// The relay that publishes the outbox of `database` over `publisher`.
///
/// A message that fails waits alone. `keep_published` is `None`: the deletion of the crate would
/// also delete a removal that Knowledge has not acknowledged.
///
/// # Errors
///
/// `sqlx::Error` when the schema name is refused, which the tests rule out.
pub fn relay<P: Publisher>(database: &Database, publisher: P) -> Result<Relay<P>, sqlx::Error> {
    let settings = RelaySettings {
        keep_published: None,
        ..RelaySettings::default()
    };
    Ok(Relay::new(
        database.pool().clone(),
        Outbox::new(schema()?),
        publisher,
        settings,
    ))
}

/// Deletes up to `limit` rows that were published more than `age` ago, and returns how many. A
/// removal without an acknowledgement stays, whatever its age.
///
/// # Errors
///
/// [`PersistenceError::Query`] when the delete fails.
pub async fn delete_settled(
    pool: &PgPool,
    age: Duration,
    limit: i64,
) -> Result<u64, PersistenceError> {
    // Only a materialized query is certain to run once and so to keep the limit.
    let deleted = sqlx::query(
        "with old as materialized ( \
             select message_id from threads_archive.outbox \
              where published_at < clock_timestamp() - make_interval(secs => $1) \
                and (subject <> $2 or acknowledged_at is not null) \
              limit $3 for update skip locked) \
         delete from threads_archive.outbox as gone using old \
          where gone.message_id = old.message_id",
    )
    .bind(age.as_secs_f64())
    .bind(removal::REMOVAL_SUBJECT)
    .bind(limit)
    .execute(pool)
    .await
    .map_err(PersistenceError::Query)?;
    Ok(deleted.rows_affected())
}

/// Queues due removals again, refreshes the gauges and deletes old rows, until the shutdown.
///
/// # Errors
///
/// [`PersistenceError`] when the database fails. The supervisor starts the task again.
pub async fn keep_up(
    database: Database,
    policy: ResendPolicy,
    attempt: Attempt,
) -> Result<(), BoxError> {
    let pool = database.pool();
    let work = async {
        let mut clean_up_at = Instant::now();
        loop {
            removal::queue_due_again(pool, policy).await?;
            refresh_gauges(pool).await?;
            if clean_up_at <= Instant::now()
                && delete_settled(pool, KEEP_PUBLISHED, CLEANUP_BATCH).await? == 0
            {
                clean_up_at = Instant::now() + CLEANUP_INTERVAL;
            }
            attempt.component.ready();
            tokio::time::sleep(UPKEEP_INTERVAL).await;
        }
    };
    // Each statement is a transaction of its own, so the shutdown can end a pass anywhere.
    attempt
        .shutdown
        .run_until_cancelled(work)
        .await
        .unwrap_or(Ok(()))
}

/// The gauges never feed readiness: a Knowledge outage must not make Threads unready, and a
/// restart repairs no undeliverable message.
async fn refresh_gauges(pool: &PgPool) -> Result<(), BoxError> {
    let waiting = removal::unacknowledged_removals(pool).await?;
    metrics::gauge!("threads_unacknowledged_tombstones").set(gauge(waiting.count));
    metrics::gauge!("threads_oldest_unacknowledged_tombstone_age_seconds")
        .set(waiting.oldest_age_seconds);
    let mut connection = pool.acquire().await?;
    let stats = Outbox::new(schema()?).stats(&mut connection).await?;
    metrics::gauge!("threads_outbox_undeliverable").set(gauge(stats.undeliverable));
    Ok(())
}

fn gauge(count: i64) -> f64 {
    u32::try_from(count).map_or(f64::from(u32::MAX), f64::from)
}
