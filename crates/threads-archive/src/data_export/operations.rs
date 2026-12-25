//! The Platform operations that wait for the end of an import.

use ratatoskr_error_contracts::{ErrorCode, ErrorEnvelope, WarningEnvelope};
use ratatoskr_identifiers::{
    CommandId, EntityRef, EventId, Extensions, OperationId, SafeMessage, UserId,
};
use ratatoskr_operation_contracts::{
    OperationReported, OperationResultKind, OperationResultRef, OperationStatus,
};
use ratatoskr_social_contracts::data_export_receipt::{DATA_EXPORT_KIND, IMPORT_RESULT_KIND};
use ratatoskr_social_contracts::report_envelope;
use sqlx::PgConnection;
use uuid::Uuid;

use super::ImportError;
use crate::outbox;
use crate::publishing::PRODUCER;

/// The warning about records whose post is not known.
pub(super) const POST_NOT_IDENTIFIED: &str = "post_not_identified";
/// The warning about posts whose text the parser did not take.
pub(super) const TEXT_NOT_FOUND: &str = "text_not_found";

/// Queues one report for each operation of a data export that has none yet. The run has ended.
pub(super) async fn report_end(
    connection: &mut PgConnection,
    run_id: Uuid,
) -> Result<(), ImportError> {
    let (owner, failure, warnings): (Uuid, Option<String>, Vec<String>) = sqlx::query_as(
        "select user_ref, failure, warnings from threads_archive.export_runs where run_id = $1",
    )
    .bind(run_id)
    .fetch_one(&mut *connection)
    .await?;
    let operations: Vec<Uuid> = sqlx::query_scalar(
        "update threads_archive.export_operations set reported_at = now() \
         where run_id = $1 and reported_at is null returning operation_id",
    )
    .bind(run_id)
    .fetch_all(&mut *connection)
    .await?;
    for operation in operations {
        let operation = OperationId(operation);
        let report = end(operation, run_id, failure.as_deref(), &warnings)?;
        // Platform sent no command, so nothing caused this fact but the operation itself.
        let mut envelope = report_envelope(
            PRODUCER,
            UserId(owner),
            operation,
            target(run_id)?,
            CommandId(Uuid::nil()),
            EventId(Uuid::now_v7()),
            &report,
        )
        .map_err(contract)?;
        envelope.causation_id = None;
        outbox::enqueue(connection, &envelope).await?;
    }
    Ok(())
}

fn end(
    operation_id: OperationId,
    run_id: Uuid,
    failure: Option<&str>,
    warnings: &[String],
) -> Result<OperationReported, ImportError> {
    let status = match (failure, warnings) {
        (Some(_), _) => OperationStatus::Failed,
        (None, []) => OperationStatus::Succeeded,
        (None, _) => OperationStatus::PartiallySucceeded,
    };
    let results = if failure.is_none() {
        vec![OperationResultRef {
            result_kind: OperationResultKind::parse(IMPORT_RESULT_KIND).map_err(contract)?,
            target: target(run_id)?,
            blob: None,
            ai_archive_import_summary: None,
            extensions: Extensions::new(),
        }]
    } else {
        Vec::new()
    };
    let error = failure
        .map(|failure| {
            Ok::<_, ImportError>(ErrorEnvelope {
                code: code(failure)?,
                message: SafeMessage::parse(super::saved_posts::Refusal::message_of(failure))
                    .map_err(contract)?,
                retryable: false,
                field_violations: Vec::new(),
                correlation_id: Some(operation_id.as_entity_ref()),
                trace_id: None,
                extensions: Extensions::new(),
            })
        })
        .transpose()?;
    let warnings = if failure.is_none() {
        warnings
            .iter()
            .map(|warning| {
                Ok(WarningEnvelope {
                    code: code(warning)?,
                    message: SafeMessage::parse(warning_message(warning)).map_err(contract)?,
                    field_path: None,
                    extensions: Extensions::new(),
                })
            })
            .collect::<Result<_, ImportError>>()?
    } else {
        Vec::new()
    };
    Ok(OperationReported {
        operation_id,
        status,
        stage: None,
        progress_percent: None,
        results,
        error,
        warnings,
        extensions: Extensions::new(),
    })
}

fn warning_message(warning: &str) -> &'static str {
    if warning == TEXT_NOT_FOUND {
        "Some saved posts came without their text, because the export has it under a name that \
         Ratatoskr does not know."
    } else {
        "Some entries of the export do not say which post they mean, so they were left out."
    }
}

fn target(run_id: Uuid) -> Result<EntityRef, ImportError> {
    EntityRef::parse(&format!("{DATA_EXPORT_KIND}:{run_id}")).map_err(contract)
}

fn code(name: &str) -> Result<ErrorCode, ImportError> {
    ErrorCode::parse(&format!("threads.data_export.{name}")).map_err(contract)
}

fn contract(error: impl std::fmt::Display) -> ImportError {
    ImportError::Report(error.to_string())
}
