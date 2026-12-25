//! What a deletion does to the published source of a post.

use std::time::Duration;

use ratatoskr_identifiers::{OperationId, SocialSourceId};
use ratatoskr_social_contracts::{SourceUnavailability, preserved_report, unavailable_report};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{DeletionRequest, DeletionTarget, PrivacyDeletionError};
use crate::capture_reporting::{ReportAggregate, ReportTarget, append_report};
use crate::database::PersistenceError;
use crate::library;
use crate::publishing::{self, Cause};

/// Removes the source of a post that nothing of the owner holds but the target of the deletion, and
/// tells Knowledge. The guard row makes the archive refuse a late command for the post.
pub(super) async fn remove_unheld(
    connection: &mut PgConnection,
    request: DeletionRequest,
    post_id: Uuid,
) -> Result<(), PrivacyDeletionError> {
    let (capture_id, account_id) = match request.target {
        DeletionTarget::Capture(id) => (Some(id), None),
        DeletionTarget::Connection(id) => (None, Some(id)),
    };
    if library::held_elsewhere(
        connection,
        request.user_ref,
        post_id,
        capture_id,
        account_id,
    )
    .await?
    {
        return Ok(());
    }
    let Some(source_id) = source_of(connection, request.user_ref, post_id).await? else {
        return Ok(());
    };
    retract(connection, request, source_id, false).await?;
    sqlx::query(
        "insert into threads_archive.local_source_removals \
         (user_ref, social_source_id, post_id, operation_id, reason, removed_at) \
         values ($1, $2, $3, $4, 'user_requested', now()) \
         on conflict (user_ref, social_source_id) do update set post_id = excluded.post_id, \
         operation_id = excluded.operation_id, removed_at = excluded.removed_at",
    )
    .bind(request.user_ref)
    .bind(source_id)
    .bind(post_id)
    .bind(request.operation_id)
    .execute(&mut *connection)
    .await
    .map_err(PersistenceError::Query)?;
    sqlx::query("delete from threads_archive.social_sources where social_source_id = $1")
        .bind(source_id)
        .execute(connection)
        .await
        .map_err(PersistenceError::Query)?;
    Ok(())
}

/// Whether the post stays with its owner after the deletion of the capture, its text was published,
/// and no other capture, no data export and no account of the owner has that text.
pub(super) async fn only_place_of_its_text(
    connection: &mut PgConnection,
    capture_id: Uuid,
) -> Result<bool, PrivacyDeletionError> {
    let only: Option<bool> = sqlx::query_scalar(
        "select listed.export_text is distinct from target.post_text \
           and listed.official_text is distinct from target.post_text and not exists ( \
           select 1 from threads_archive.captures other \
           where other.user_ref = target.user_ref and other.capture_id <> target.capture_id \
             and split_part(other.canonical_url, '/', -1) = listed.provider_post_id \
             and other.post_text = target.post_text) \
           and exists ( \
           select 1 from threads_archive.social_sources source \
           join threads_archive.social_source_revisions revision using (social_source_id) \
           where source.user_ref = target.user_ref and source.post_id = target.post_id \
             and revision.snapshot ->> 'text' = target.post_text) \
         from threads_archive.captures target \
         join threads_archive.library_posts listed on listed.user_ref = target.user_ref \
           and listed.provider_post_id = split_part(target.canonical_url, '/', -1) \
         where target.capture_id = $1 and target.post_text is not null",
    )
    .bind(capture_id)
    .fetch_optional(connection)
    .await
    .map_err(PersistenceError::Query)?;
    Ok(only == Some(true))
}

/// The posts whose published text came from the account alone, and which stay because a capture or a
/// data export holds them.
pub(super) async fn with_an_official_text_alone(
    connection: &mut PgConnection,
    account_id: Uuid,
) -> Result<Vec<Uuid>, PrivacyDeletionError> {
    sqlx::query_scalar(
        "select post_id from threads_archive.library_posts listed \
         join threads_archive.posts using (provider_post_id) \
         join threads_archive.social_sources source using (user_ref, post_id) \
         where listed.account_id = $1 and listed.export_text is distinct from listed.official_text \
           and not exists ( \
             select 1 from threads_archive.captures \
             where user_ref = listed.user_ref and post_text = listed.official_text \
               and split_part(canonical_url, '/', -1) = listed.provider_post_id) \
           and exists ( \
             select 1 from threads_archive.social_source_revisions \
             where social_source_id = source.social_source_id \
               and snapshot ->> 'text' = listed.official_text) \
         order by post_id",
    )
    .bind(account_id)
    .fetch_all(connection)
    .await
    .map_err(|error| PersistenceError::Query(error).into())
}

/// Takes a deleted text out of a source that stays. Knowledge holds that text too,
/// so it has to forget the source and learn it again from what is left.
pub(super) async fn forget_text(
    connection: &mut PgConnection,
    request: DeletionRequest,
    post_id: Uuid,
) -> Result<(), PrivacyDeletionError> {
    let Some(source_id) = source_of(connection, request.user_ref, post_id).await? else {
        return Ok(());
    };
    retract(connection, request, source_id, true).await?;
    // Knowledge takes every fact as removed whose id was made up to the millisecond of the removal.
    tokio::time::sleep(Duration::from_millis(2)).await;
    publishing::publish(connection, request.user_ref, post_id, Cause::Post, None)
        .await
        .map_err(|_| PrivacyDeletionError::Publication)?;
    Ok(())
}

async fn source_of(
    connection: &mut PgConnection,
    owner: Uuid,
    post_id: Uuid,
) -> Result<Option<Uuid>, PrivacyDeletionError> {
    sqlx::query_scalar(
        "select social_source_id from threads_archive.social_sources \
         where user_ref = $1 and post_id = $2",
    )
    .bind(owner)
    .bind(post_id)
    .fetch_optional(connection)
    .await
    .map_err(|error| PersistenceError::Query(error).into())
}

/// Deletes what was published about a source, queues its removal, and ends the operations whose fact
/// never left. `kept` says whether the owner still has the post.
async fn retract(
    connection: &mut PgConnection,
    request: DeletionRequest,
    source_id: Uuid,
    kept: bool,
) -> Result<(), PrivacyDeletionError> {
    let facts: Vec<(serde_json::Value, bool)> = sqlx::query_as(
        "delete from threads_archive.outbox \
         where payload ->> 'tenant_id' = $1 and payload ->> 'aggregate_id' = $2 \
           and subject <> 'evt.social.source.removed.v1' \
         returning payload, published_at is not null",
    )
    .bind(format!("user:{}", request.user_ref))
    .bind(format!("social_source:{source_id}"))
    .fetch_all(&mut *connection)
    .await
    .map_err(PersistenceError::Query)?;
    for (fact, sent) in facts {
        if !sent {
            end_operation(connection, request.user_ref, source_id, &fact, kept).await?;
        }
    }
    publishing::append_removal(
        connection,
        request.user_ref,
        source_id,
        request.operation_id,
    )
    .await
    .map_err(|_| PrivacyDeletionError::Publication)?;
    for statement in [
        "delete from threads_archive.social_analysis_links where social_source_id = $1",
        "delete from threads_archive.social_source_revisions where social_source_id = $1",
    ] {
        sqlx::query(statement)
            .bind(source_id)
            .execute(&mut *connection)
            .await
            .map_err(PersistenceError::Query)?;
    }
    Ok(())
}

/// Ends the operation of a fact that no one will read any more.
async fn end_operation(
    connection: &mut PgConnection,
    owner: Uuid,
    source_id: Uuid,
    fact: &serde_json::Value,
    kept: bool,
) -> Result<(), PrivacyDeletionError> {
    let named = |pointer: &str, prefix: &str| {
        fact.pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.strip_prefix(prefix))
            .and_then(|value| value.parse::<Uuid>().ok())
    };
    let (Some(operation), Some(command_id)) = (
        named("/payload/operation_id", ""),
        named("/causation_id", "command:"),
    ) else {
        return Ok(());
    };
    let operation_id = OperationId(operation);
    let report = if kept {
        SocialSourceId::parse(&source_id.to_string())
            .map_err(|_| PrivacyDeletionError::Publication)
            .and_then(|source| {
                preserved_report(operation_id, source)
                    .map_err(|_| PrivacyDeletionError::Publication)
            })?
    } else {
        unavailable_report(operation_id, SourceUnavailability::Inaccessible)
            .map_err(|_| PrivacyDeletionError::Publication)?
    };
    let target = ReportTarget {
        owner,
        operation_id,
        command_id,
        aggregate: ReportAggregate::Operation,
    };
    append_report(connection, &target, &report)
        .await
        .map_err(|_| PrivacyDeletionError::Publication)
}
