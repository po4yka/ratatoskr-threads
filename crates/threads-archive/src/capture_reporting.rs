//! Queues Platform operation reports for explicit captures inside the caller's transaction.

use ratatoskr_identifiers::{CommandId, EntityRef, EventId, OperationId, UserId};
use ratatoskr_operation_contracts::OperationReported;
use ratatoskr_social_contracts::{SocialContractError, report_envelope};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::outbox;

const PRODUCER: &str = "ratatoskr-threads";

/// The entity that a report names as its aggregate.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ReportAggregate {
    /// The explicit capture the operation advances.
    Capture(Uuid),
    /// The operation itself, for a command rejected before any capture existed.
    Operation,
}

/// The operation and the Platform command that one report belongs to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReportTarget {
    /// The Ratatoskr user who owns the capture.
    pub(crate) owner: Uuid,
    /// The Platform operation being reported.
    pub(crate) operation_id: OperationId,
    /// The Platform command that started the operation.
    pub(crate) command_id: Uuid,
    /// What the report is filed under.
    pub(crate) aggregate: ReportAggregate,
}

/// A report could not be queued.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ReportError {
    /// A member of the report or its envelope failed its contract grammar.
    #[error("the operation report could not be constructed")]
    Contract(#[from] SocialContractError),
    /// The outbox write failed.
    #[error("the operation report could not be stored")]
    Persistence(#[from] sqlx::Error),
}

fn construction(error: impl std::fmt::Display) -> ReportError {
    ReportError::Contract(SocialContractError::ReportConstruction(error.to_string()))
}

/// Writes `report` to the outbox as a complete `platform.operation.reported.v1` envelope.
pub(crate) async fn append_report(
    connection: &mut PgConnection,
    target: &ReportTarget,
    report: &OperationReported,
) -> Result<(), ReportError> {
    let event_id = Uuid::now_v7();
    let (aggregate_type, aggregate_id) = match target.aggregate {
        ReportAggregate::Capture(capture_id) => ("capture", capture_id),
        ReportAggregate::Operation => ("operation", target.operation_id.0),
    };
    let aggregate =
        EntityRef::parse(&format!("{aggregate_type}:{aggregate_id}")).map_err(construction)?;
    let envelope = report_envelope(
        PRODUCER,
        UserId(target.owner),
        target.operation_id,
        aggregate,
        CommandId(target.command_id),
        EventId(event_id),
        report,
    )?;
    outbox::enqueue(connection, &envelope).await?;
    Ok(())
}
