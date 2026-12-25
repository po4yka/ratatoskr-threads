//! Durable, at-least-once intake for Platform-routed Threads captures.

use ratatoskr_service_runtime::{BoxError, Handler, Incoming, Outcome};
use ratatoskr_social_contracts::{
    SocialContractError, SourceUnavailability, handed_over_report, preserved_report, queued_report,
    unavailable_report,
};
use sqlx::{PgConnection, PgTransaction};
use uuid::Uuid;

use crate::browser_capture_command::{BrowserCaptureCommand, Intake, RejectedCommand};
use crate::capture_reporting::{ReportAggregate, ReportError, ReportTarget, append_report};
use crate::library;
use crate::publishing::{Cause, PublishError, Waiting, publish, source_identity};

/// A failure while accepting or refusing a browser-capture command.
#[derive(Debug, thiserror::Error)]
pub enum BrowserCaptureInboxError {
    /// The archive database refused the capture or outbox write.
    #[error("the capture could not be stored")]
    Persistence(#[from] sqlx::Error),
    /// The report did not satisfy its contract.
    #[error("the operation progress report could not be constructed")]
    Contract(#[from] SocialContractError),
    /// The fact of the capture could not be queued.
    #[error("the capture could not be published")]
    Publication(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl From<PublishError> for BrowserCaptureInboxError {
    fn from(error: PublishError) -> Self {
        Self::Publication(Box::new(error))
    }
}

impl From<ReportError> for BrowserCaptureInboxError {
    fn from(error: ReportError) -> Self {
        match error {
            ReportError::Contract(error) => Self::Contract(error),
            ReportError::Persistence(error) => Self::Persistence(error),
        }
    }
}

/// Handles the capture commands. The inbox row, the capture, its fact and the operation reports
/// commit in one transaction, so a redelivery repeats none of them.
///
/// A Threads command that this build refuses (an unmappable permalink, widened provenance) still
/// names an operation and an owner, and so does one that Platform issued before the owner removed
/// the post, so a terminal `Inaccessible` report commits with its inbox row.
/// Input nobody is waiting on (undecodable, another provider, no owner) gets no report. The bus
/// delivers neither again.
#[derive(Debug, Clone, Copy)]
pub struct BrowserCaptureHandler;

impl Handler for BrowserCaptureHandler {
    async fn handle(
        &self,
        transaction: &mut PgTransaction<'_>,
        message: &Incoming,
    ) -> Result<Outcome, BoxError> {
        match BrowserCaptureCommand::intake(&message.payload) {
            Intake::Accepted(command) if removed_since(transaction, &command).await? => {
                tracing::warn!("reporting a capture command from before a removal as inaccessible");
                refuse(transaction, &command.answer_to()).await?;
                Ok(Outcome::Rejected)
            }
            Intake::Accepted(command) => {
                accept(transaction, &command).await?;
                Ok(Outcome::Applied)
            }
            Intake::Rejected { command, reason } => {
                tracing::warn!(%reason, "reporting a refused Threads capture command as inaccessible");
                refuse(transaction, &command).await?;
                Ok(Outcome::Rejected)
            }
            Intake::Invalid(reason) => {
                tracing::warn!(%reason, "refusing a capture command that nobody is waiting on");
                Ok(Outcome::Rejected)
            }
        }
    }
}

/// Whether the owner removed the post at or after the time at which Platform issued the command. A
/// late delivery must not bring the post back.
async fn removed_since(
    connection: &mut PgConnection,
    command: &BrowserCaptureCommand,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "select exists (select 1 from threads_archive.local_source_removals \
                        where user_ref = $1 and social_source_id = $2 and removed_at >= $3)",
    )
    .bind(command.user_ref())
    .bind(source_identity(
        command.user_ref(),
        command.canonical_permalink(),
    ))
    .bind(command.issued_at())
    .fetch_one(connection)
    .await
}

/// Stores the capture of an accepted command with its original URL, provenance, capture time and
/// text, publishes what the archive now knows about the post, and answers the operation. Returns
/// the capture, which is an earlier one when the owner already used the idempotency key.
///
/// With a known text, the fact carries the operation and Knowledge ends it. Without one there is
/// nothing to analyse, so the operation ends here. Nobody asks the provider for anything.
///
/// # Errors
///
/// [`BrowserCaptureInboxError`] when a write fails. The caller owns the transaction.
pub async fn accept(
    connection: &mut PgConnection,
    command: &BrowserCaptureCommand,
) -> Result<Uuid, BrowserCaptureInboxError> {
    let (capture_id, post_id) = store(connection, command).await?;
    let target = ReportTarget {
        owner: command.user_ref(),
        operation_id: command.operation_id(),
        command_id: command.command_id(),
        aggregate: ReportAggregate::Capture(capture_id),
    };
    append_report(connection, &target, &queued_report(command.operation_id())?).await?;
    let published = publish(
        connection,
        command.user_ref(),
        post_id,
        Cause::Capture(capture_id),
        Some(Waiting {
            operation_id: command.operation_id(),
            command_id: command.command_id(),
        }),
    )
    .await?;
    let answer = if published.handed_over {
        handed_over_report(command.operation_id(), published.source_id)?
    } else {
        preserved_report(command.operation_id(), published.source_id)?
    };
    append_report(connection, &target, &answer).await?;
    Ok(capture_id)
}

/// Stores the capture, unless the owner already used the idempotency key. The stored one wins, so
/// that a repeat changes nothing. Returns the capture and the post.
async fn store(
    connection: &mut PgConnection,
    command: &BrowserCaptureCommand,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let known = "select capture_id, post_id from threads_archive.captures \
                 where user_ref = $1 and idempotency_key = $2";
    let stored: Option<(Uuid, Uuid)> = sqlx::query_as(known)
        .bind(command.user_ref())
        .bind(command.idempotency_key())
        .fetch_optional(&mut *connection)
        .await?;
    if let Some(stored) = stored {
        return Ok(stored);
    }
    let (method, client_source) = command.lane();
    let post_id = library::ensure_post(
        connection,
        command.canonical_permalink(),
        method.wire_value(),
        "explicit_user_capture",
    )
    .await?;
    let inserted: Option<(Uuid, Uuid)> = sqlx::query_as(
        "insert into threads_archive.captures \
         (capture_id, user_ref, post_id, idempotency_key, canonical_url, original_url, \
          acquisition_method, saved_authority, client_source, post_text, captured_at, accepted_at) \
         values ($1, $2, $3, $4, $5, $6, $7, 'explicit_user_capture', $8, $9, $10, $11) \
         on conflict (user_ref, idempotency_key) do nothing returning capture_id, post_id",
    )
    .bind(Uuid::now_v7())
    .bind(command.user_ref())
    .bind(post_id)
    .bind(command.idempotency_key())
    .bind(command.canonical_permalink())
    .bind(command.original_permalink())
    .bind(method.wire_value())
    .bind(client_source.wire_value())
    .bind(command.text())
    .bind(command.captured_at())
    .bind(command.issued_at())
    .fetch_optional(&mut *connection)
    .await?;
    if let Some((capture_id, post_id)) = inserted {
        library::insert_captured(connection, capture_id).await?;
        return Ok((capture_id, post_id));
    }
    // Another delivery stored the key in the meantime.
    sqlx::query_as(known)
        .bind(command.user_ref())
        .bind(command.idempotency_key())
        .fetch_one(connection)
        .await
}

/// Queues the one terminal report of a refused command, so its operation is never left waiting.
async fn refuse(
    connection: &mut PgConnection,
    command: &RejectedCommand,
) -> Result<(), BrowserCaptureInboxError> {
    let target = ReportTarget {
        owner: command.user_ref(),
        operation_id: command.operation_id(),
        command_id: command.command_id(),
        aggregate: ReportAggregate::Operation,
    };
    let failed = unavailable_report(command.operation_id(), SourceUnavailability::Inaccessible)?;
    append_report(connection, &target, &failed).await?;
    Ok(())
}
