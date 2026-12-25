//! The deletion of raw evidence that nothing refers to any more.

use std::future::Future;
use std::pin::Pin;

use uuid::Uuid;

use crate::raw_objects::{RawObjectError, RawObjectStore};
use crate::{Database, PersistenceError};

/// Safe bounded failure vocabulary for post-commit `BlobStore` deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobDeletionFailure {
    /// The service-owned storage path could not be read or changed.
    StorageUnavailable,
    /// The object bytes did not match the task's expected digest.
    DigestMismatch,
    /// A database-wide live reference still requires the object.
    StillReferenced,
}

impl BlobDeletionFailure {
    const fn as_str(self) -> &'static str {
        match self {
            Self::StorageUnavailable => "storage_unavailable",
            Self::DigestMismatch => "digest_mismatch",
            Self::StillReferenced => "still_referenced",
        }
    }
}

impl BlobDeletionBackend for RawObjectStore {
    fn delete_if_matches<'a>(
        &'a self,
        blob_ref: &'a str,
        content_hash: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), BlobDeletionFailure>> + Send + 'a>> {
        Box::pin(async move {
            RawObjectStore::delete_if_matches(self, blob_ref, content_hash)
                .await
                .map_err(|error| match error {
                    RawObjectError::DigestMismatch => BlobDeletionFailure::DigestMismatch,
                    _ => BlobDeletionFailure::StorageUnavailable,
                })
        })
    }
}

/// Async digest-bound `BlobStore` deletion seam used by the durable worker.
pub trait BlobDeletionBackend {
    /// Deletes the named object only when its current bytes match `content_hash`.
    fn delete_if_matches<'a>(
        &'a self,
        blob_ref: &'a str,
        content_hash: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), BlobDeletionFailure>> + Send + 'a>>;
}

/// Durable state returned by one idempotent blob-task attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobDeletionTaskOutcome {
    /// The task remains durable for retry.
    Pending(BlobDeletionFailure),
    /// The object is verified absent and the task is terminal.
    Complete,
}

/// Processes one durable `BlobStore` deletion task.
///
/// # Errors
///
/// Returns a persistence failure when task state cannot be loaded or advanced.
pub async fn process_blob_deletion_task<B>(
    database: &Database,
    backend: &B,
    task_id: Uuid,
) -> Result<BlobDeletionTaskOutcome, PersistenceError>
where
    B: BlobDeletionBackend + Sync,
{
    let (blob_ref, content_hash, state): (String, Vec<u8>, String) = sqlx::query_as(
        "select blob_ref, content_hash, state from threads_archive.blob_deletion_tasks \
         where task_id = $1",
    )
    .bind(task_id)
    .fetch_one(database.pool())
    .await
    .map_err(PersistenceError::Query)?;
    if state == "complete" {
        return Ok(BlobDeletionTaskOutcome::Complete);
    }

    let (live_references,): (i64,) = sqlx::query_as(
        "select coalesce(sum(reference_count), 0)::bigint from (\
           select count(*)::bigint as reference_count from threads_archive.raw_objects \
            where blob_ref = $1 and content_hash = $2 \
           union all \
           select count(*)::bigint from threads_archive.export_runs \
            where archive_blob_ref = $1 and archive_hash = $2\
         ) as live_references",
    )
    .bind(&blob_ref)
    .bind(&content_hash)
    .fetch_one(database.pool())
    .await
    .map_err(PersistenceError::Query)?;
    if live_references > 0 {
        record_blob_failure(database, task_id, BlobDeletionFailure::StillReferenced).await?;
        return Ok(BlobDeletionTaskOutcome::Pending(
            BlobDeletionFailure::StillReferenced,
        ));
    }

    if let Err(failure) = backend.delete_if_matches(&blob_ref, &content_hash).await {
        record_blob_failure(database, task_id, failure).await?;
        return Ok(BlobDeletionTaskOutcome::Pending(failure));
    }

    sqlx::query(
        "update threads_archive.blob_deletion_tasks \
         set state = 'complete', attempt_count = attempt_count + 1, last_failure_class = null, \
             completed_at = now(), updated_at = now() \
         where task_id = $1 and state = 'pending'",
    )
    .bind(task_id)
    .execute(database.pool())
    .await
    .map_err(PersistenceError::Query)?;
    Ok(BlobDeletionTaskOutcome::Complete)
}

async fn record_blob_failure(
    database: &Database,
    task_id: Uuid,
    failure: BlobDeletionFailure,
) -> Result<(), PersistenceError> {
    sqlx::query(
        "update threads_archive.blob_deletion_tasks \
         set attempt_count = attempt_count + 1, last_failure_class = $2, updated_at = now() \
         where task_id = $1 and state = 'pending'",
    )
    .bind(task_id)
    .bind(failure.as_str())
    .execute(database.pool())
    .await
    .map_err(PersistenceError::Query)?;
    Ok(())
}
