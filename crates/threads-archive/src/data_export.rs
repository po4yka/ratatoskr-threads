//! The import of a Threads Data Export: its receipt, its reading, and the facts that come of it.
//!
//! The receipt stores the bytes and the pending work in one step and answers. The import runs later,
//! in a task of its own. It stores what the export says, and the facts follow in small portions,
//! because each one costs one analysis.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ratatoskr_service_runtime::{Attempt, BoxError};
use sqlx::PgConnection;
use tokio::io::AsyncRead;
use uuid::Uuid;

use crate::account_sync::{PORTION, RUN_INTERVAL};
use crate::database::Database;
use crate::library;
use crate::publishing;
use crate::raw_objects::{self, RawObjectError, RawObjectStore, ReceiveObjectError, StoredRaw};

mod operations;
/// The reading of the list of saved posts.
pub mod saved_posts;

use saved_posts::{Note, NoteKind, ReadError, Refusal, SavedPost, SavedPosts, read_saved_posts};

/// The form of the export that the parser reads.
const DETECTED_VERSION: &str = "meta-saved-threads";
/// The revision of the parser. An archive that an older one read is read again when it comes again.
const PARSER_VERSION: &str = "meta-saved-threads-parser-1";

/// How often the service looks for work.
const POLL_INTERVAL: Duration = Duration::from_secs(5);

const IMPORTS_METRIC: &str = "threads_data_exports_total";

/// What Platform declares about an archive that it delivers.
#[derive(Debug, Clone, Copy)]
pub struct Delivery {
    /// The owner of the archive.
    pub owner: Uuid,
    /// The operation that waits for the end of the import.
    pub operation_id: Uuid,
    /// The digest of the archive.
    pub sha256: [u8; 32],
    /// The size of the archive.
    pub byte_size: u64,
}

/// Why an archive was not received.
#[derive(Debug, thiserror::Error)]
pub enum ReceiveError {
    /// The sender stopped before the end.
    #[error("the archive did not arrive")]
    Sender(#[source] std::io::Error),
    /// The archive has another size or another digest than declared.
    #[error("the archive differs from its declaration")]
    Mismatch,
    /// The operation already delivered another archive.
    #[error("the operation belongs to another archive")]
    OperationTaken,
    /// The storage failed. The same delivery can work later.
    #[error(transparent)]
    Storage(#[from] ImportError),
}

/// The storage failed, so the work stays and is tried again.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// The database failed.
    #[error("the data export could not be stored")]
    Database(#[from] sqlx::Error),
    /// The directory of the archives failed.
    #[error(transparent)]
    Archive(#[from] RawObjectError),
    /// A report did not meet its contract.
    #[error("the end of an import could not be reported: {0}")]
    Report(String),
}

/// How an import ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportEnd {
    /// Every record of the list gave its post and its text.
    Completed,
    /// Some records gave no post, or a post without its text.
    CompletedWithWarnings,
    /// The export gave nothing, and the user can act on the reason.
    Failed(Refusal),
}

impl ImportEnd {
    const fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::CompletedWithWarnings => "completed_with_warnings",
            Self::Failed(refusal) => refusal.code(),
        }
    }
}

/// The Data Exports of every owner.
#[derive(Debug, Clone)]
pub struct DataExports {
    database: Database,
    raw_objects: RawObjectStore,
}

impl DataExports {
    /// Stores the archives in `raw_objects` and everything else in `database`.
    #[must_use]
    pub const fn new(database: Database, raw_objects: RawObjectStore) -> Self {
        Self {
            database,
            raw_objects,
        }
    }

    /// Stores an archive while it arrives, binds the operation to it, and leaves the import as
    /// pending work. The same archive of the same owner is the same data export. Returns that one.
    ///
    /// # Errors
    ///
    /// [`ReceiveError`] when the archive is not stored. Then nothing of it stays.
    pub async fn receive<R>(
        &self,
        delivery: &Delivery,
        archive: &mut R,
    ) -> Result<Uuid, ReceiveError>
    where
        R: AsyncRead + Unpin,
    {
        // An operation that cannot take the archive must not leave its bytes behind.
        let bound: Option<bool> = sqlx::query_scalar(
            "select run.user_ref = $2 and run.archive_hash = $3 \
             from threads_archive.export_operations \
             join threads_archive.export_runs run using (run_id) where operation_id = $1",
        )
        .bind(delivery.operation_id)
        .bind(delivery.owner)
        .bind(delivery.sha256.as_slice())
        .fetch_optional(self.database.pool())
        .await
        .map_err(ImportError::from)?;
        if bound == Some(false) {
            return Err(ReceiveError::OperationTaken);
        }
        let raw = self
            .raw_objects
            .receive(archive, &delivery.sha256, delivery.byte_size)
            .await
            .map_err(|error| match error {
                ReceiveObjectError::Sender(error) => ReceiveError::Sender(error),
                ReceiveObjectError::Mismatch => ReceiveError::Mismatch,
                ReceiveObjectError::Storage(error) => ImportError::from(error).into(),
            })?;
        self.bind(delivery, &raw)
            .await?
            .ok_or(ReceiveError::OperationTaken)
    }

    /// Stores the receipt with its pending work, or returns `None` when the operation belongs to
    /// another archive.
    async fn bind(
        &self,
        delivery: &Delivery,
        raw: &StoredRaw,
    ) -> Result<Option<Uuid>, ImportError> {
        let mut transaction = self.database.pool().begin().await?;
        let new_run = Uuid::now_v7();
        // The update of nothing locks the row, so that a run cannot end between the two steps.
        let (run_id, ended, read_again): (Uuid, bool, bool) = sqlx::query_as(
            "insert into threads_archive.export_runs as known \
             (run_id, user_ref, archive_hash, archive_blob_ref, archive_byte_size, parser_version, \
              outcome) \
             values ($1, $2, $3, $4, $5, $6, 'running') \
             on conflict (user_ref, archive_hash) do update set archive_hash = excluded.archive_hash \
             returning run_id, outcome <> 'running', \
               outcome <> 'running' and (failure is not distinct from $7 or parser_version <> $6)",
        )
        .bind(new_run)
        .bind(delivery.owner)
        .bind(&raw.content_hash)
        .bind(&raw.blob_ref)
        .bind(raw.byte_size)
        .bind(PARSER_VERSION)
        .bind(Refusal::ArchiveLost.code())
        .fetch_one(&mut *transaction)
        .await?;
        sqlx::query(
            "insert into threads_archive.export_operations (operation_id, run_id) values ($1, $2) \
             on conflict do nothing",
        )
        .bind(delivery.operation_id)
        .bind(run_id)
        .execute(&mut *transaction)
        .await?;
        let bound: Uuid = sqlx::query_scalar(
            "select run_id from threads_archive.export_operations where operation_id = $1",
        )
        .bind(delivery.operation_id)
        .fetch_one(&mut *transaction)
        .await?;
        if bound != run_id {
            return Ok(None);
        }
        if run_id == new_run {
            sqlx::query(
                "insert into threads_archive.raw_objects \
                 (raw_object_id, object_kind, blob_ref, content_hash, byte_size, media_type, \
                  observed_at) values ($1, 'export_archive', $2, $3, $4, $5, now())",
            )
            .bind(Uuid::now_v7())
            .bind(&raw.blob_ref)
            .bind(&raw.content_hash)
            .bind(raw.byte_size)
            .bind(raw.media_type)
            .execute(&mut *transaction)
            .await?;
        } else if read_again {
            start_again(&mut transaction, run_id).await?;
        } else if ended {
            operations::report_end(&mut transaction, run_id).await?;
        }
        transaction.commit().await?;
        Ok(Some(run_id))
    }

    /// Imports what waits and publishes the portions that are due, until the shutdown.
    ///
    /// # Errors
    ///
    /// [`ImportError`] when the storage fails. The supervisor starts the task again.
    pub async fn keep_importing(&self, attempt: Attempt) -> Result<(), BoxError> {
        let work = async {
            self.raw_objects.remove_abandoned().await?;
            loop {
                attempt.component.ready();
                if self.import_next().await?.is_none() && self.publish_next().await?.is_none() {
                    tokio::time::sleep(POLL_INTERVAL).await;
                }
            }
        };
        // Each step is a transaction of its own, and an import that was cut off starts again.
        attempt
            .shutdown
            .run_until_cancelled(work)
            .await
            .unwrap_or(Ok(()))
    }

    /// Imports the archive that waits longest, or returns `None` when none waits.
    ///
    /// # Errors
    ///
    /// [`ImportError`] when the storage fails. Then the import still waits.
    pub async fn import_next(&self) -> Result<Option<ImportEnd>, ImportError> {
        let waiting: Option<(Uuid, String, Vec<u8>)> = sqlx::query_as(
            "select run_id, archive_blob_ref, archive_hash from threads_archive.export_runs \
             where outcome = 'running' order by started_at, run_id limit 1",
        )
        .fetch_optional(self.database.pool())
        .await?;
        let Some((run_id, blob_ref, hash)) = waiting else {
            return Ok(None);
        };
        let end = match self.read(&blob_ref, hash).await? {
            Ok(saved) => self.store(run_id, &saved).await?,
            Err(refusal) => {
                self.fail(run_id, refusal).await?;
                ImportEnd::Failed(refusal)
            }
        };
        metrics::counter!(IMPORTS_METRIC, "outcome" => end.label()).increment(1);
        tracing::info!(outcome = end.label(), "a data export was read");
        Ok(Some(end))
    }

    /// Reads the archive away from the threads that serve requests. The outer error is one of the
    /// storage, so the import is tried again. The inner one ends it.
    async fn read(
        &self,
        blob_ref: &str,
        hash: Vec<u8>,
    ) -> Result<Result<SavedPosts, Refusal>, ImportError> {
        let path = self.raw_objects.path(blob_ref, &hash)?;
        let read = tokio::task::spawn_blocking(move || read_archive(&path, &hash)).await;
        match read {
            Ok(read) => read,
            // Trying again would only fail again.
            Err(error) if error.is_panic() => {
                tracing::error!(%error, "the reading of a data export broke off");
                Ok(Err(Refusal::UnknownForm))
            }
            Err(error) => Err(RawObjectError::Storage(std::io::Error::other(error)).into()),
        }
    }

    async fn fail(&self, run_id: Uuid, refusal: Refusal) -> Result<(), ImportError> {
        let mut transaction = self.database.pool().begin().await?;
        sqlx::query(
            "update threads_archive.export_runs \
             set outcome = 'failed', failure = $2, parser_version = $3, finished_at = now() \
             where run_id = $1",
        )
        .bind(run_id)
        .bind(refusal.code())
        .bind(PARSER_VERSION)
        .execute(&mut *transaction)
        .await?;
        operations::report_end(&mut transaction, run_id).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Stores what the export says, and ends the import, in one step.
    async fn store(&self, run_id: Uuid, saved: &SavedPosts) -> Result<ImportEnd, ImportError> {
        let mut transaction = self.database.pool().begin().await?;
        let (owner, received_at, raw_object_id): (Uuid, DateTime<Utc>, Uuid) = sqlx::query_as(
            "select run.user_ref, run.started_at, ( \
               select raw_object_id from threads_archive.raw_objects raw \
               where raw.object_kind = 'export_archive' and raw.content_hash = run.archive_hash \
               order by observed_at, raw_object_id limit 1) \
             from threads_archive.export_runs run where run_id = $1 for update of run",
        )
        .bind(run_id)
        .fetch_one(&mut *transaction)
        .await?;
        // The file does not say when it was made. It is not older than the last save in it.
        let exported_at = saved
            .posts
            .iter()
            .filter_map(|post| post.saved_at)
            .max()
            .map_or(received_at, |at| at.min(received_at));
        for post in &saved.posts {
            store_post(
                &mut transaction,
                owner,
                run_id,
                raw_object_id,
                exported_at,
                post,
            )
            .await?;
        }
        for note in &saved.notes {
            store_note(&mut transaction, run_id, raw_object_id, note).await?;
        }
        let report = completeness_report(&mut transaction, owner, &saved.posts).await?;
        let warnings = warnings(&saved.notes);
        let end = if warnings.is_empty() {
            ImportEnd::Completed
        } else {
            ImportEnd::CompletedWithWarnings
        };
        sqlx::query(
            "update threads_archive.export_runs set detected_version = $2, parser_version = $3, \
             outcome = $4, records_processed = $5, warnings = $6, completeness_report = $7, \
             finished_at = now(), next_portion_at = coalesce(( \
               select max(next_portion_at) from threads_archive.export_runs where user_ref = $8), \
               now()) \
             where run_id = $1",
        )
        .bind(run_id)
        .bind(DETECTED_VERSION)
        .bind(PARSER_VERSION)
        .bind(end.label())
        .bind(i64::try_from(saved.posts.len() + saved.notes.len()).unwrap_or(i64::MAX))
        .bind(&warnings)
        .bind(sqlx::types::Json(report))
        .bind(owner)
        .execute(&mut *transaction)
        .await?;
        operations::report_end(&mut transaction, run_id).await?;
        transaction.commit().await?;
        Ok(end)
    }

    /// Publishes a few posts of one owner whose next portion is due: at most [`PORTION`], the last
    /// saved first. Returns how many, or `None` when no portion is due.
    ///
    /// # Errors
    ///
    /// [`ImportError`] when the storage fails.
    pub async fn publish_next(&self) -> Result<Option<usize>, ImportError> {
        // The next portion is planned first, so that neither a failure nor a restart shortens the
        // interval that bounds the cost.
        let owners: Vec<Uuid> = sqlx::query_scalar(
            "with due as ( \
               select user_ref from threads_archive.export_runs run \
               where next_portion_at <= now() and exists ( \
                 select 1 from threads_archive.library_posts listed \
                 where listed.user_ref = run.user_ref and listed.publish_due \
                   and listed.data_export_id is not null) \
               order by next_portion_at, user_ref limit 1) \
             update threads_archive.export_runs run \
             set next_portion_at = now() + make_interval(secs => $1) \
             from due where run.user_ref = due.user_ref and run.next_portion_at is not null \
             returning run.user_ref",
        )
        .bind(RUN_INTERVAL.as_secs_f64())
        .fetch_all(self.database.pool())
        .await?;
        let Some(&owner) = owners.first() else {
            return Ok(None);
        };
        let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "select listed.source_id, post.post_id \
             from threads_archive.library_posts listed \
             join threads_archive.posts post using (provider_post_id) \
             where listed.user_ref = $1 and listed.publish_due and listed.data_export_id is not null \
             order by listed.export_saved_at desc nulls last, listed.source_id limit $2",
        )
        .bind(owner)
        .bind(i64::from(PORTION))
        .fetch_all(self.database.pool())
        .await?;
        let mut published = 0;
        for (listed, post_id) in due {
            let transaction = self.database.pool().begin().await?;
            if publishing::publish_waiting(&self.database, transaction, owner, listed, post_id)
                .await?
            {
                published += 1;
            }
        }
        tracing::info!(published, "a portion of the imported posts went out");
        Ok(Some(published))
    }
}

/// Checks the archive against its digest and reads it. This blocks the thread.
fn read_archive(path: &Path, hash: &[u8]) -> Result<Result<SavedPosts, Refusal>, ImportError> {
    match raw_objects::verify(path, hash) {
        Ok(()) => {}
        Err(RawObjectError::DigestMismatch) => return Ok(Err(Refusal::ArchiveLost)),
        Err(RawObjectError::Storage(error)) if error.kind() == ErrorKind::NotFound => {
            return Ok(Err(Refusal::ArchiveLost));
        }
        Err(error) => return Err(error.into()),
    }
    match read_saved_posts(path) {
        Ok(saved) => Ok(Ok(saved)),
        Err(ReadError::Refused(refusal)) => Ok(Err(refusal)),
        Err(ReadError::Storage(error)) => Err(RawObjectError::Storage(error).into()),
    }
}

/// Makes an ended run wait for its import again. What it stored in the library stays there.
async fn start_again(connection: &mut PgConnection, run_id: Uuid) -> Result<(), sqlx::Error> {
    for statement in [
        "delete from threads_archive.export_records where run_id = $1",
        "update threads_archive.export_runs set outcome = 'running', failure = null, \
         warnings = '{}', completeness_report = null, records_processed = 0, finished_at = null \
         where run_id = $1",
    ] {
        sqlx::query(statement)
            .bind(run_id)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

async fn store_post(
    connection: &mut PgConnection,
    owner: Uuid,
    run_id: Uuid,
    raw_object_id: Uuid,
    exported_at: DateTime<Utc>,
    post: &SavedPost,
) -> Result<(), sqlx::Error> {
    let post_id = library::ensure_post(
        connection,
        &post.permalink,
        "data_export",
        "export_observation",
    )
    .await?;
    if library::insert_imported(connection, owner, run_id, exported_at, post).await? {
        // The newest revision leads a fact to the archive that gave its text.
        sqlx::query(
            "insert into threads_archive.post_revisions \
             (revision_id, post_id, raw_object_id, parser_version, observed_at) \
             values ($1, $2, $3, $4, clock_timestamp())",
        )
        .bind(Uuid::now_v7())
        .bind(post_id)
        .bind(raw_object_id)
        .bind(PARSER_VERSION)
        .execute(&mut *connection)
        .await?;
    }
    // The text is only in the library of its owner.
    let payload = serde_json::json!({"permalink": post.permalink, "saved_at": post.saved_at.map(|at| at.timestamp())});
    store_record(
        connection,
        run_id,
        raw_object_id,
        ("normalized", "saved_posts"),
        Some(&post.code),
        payload,
    )
    .await
}

async fn store_note(
    connection: &mut PgConnection,
    run_id: Uuid,
    raw_object_id: Uuid,
    note: &Note,
) -> Result<(), sqlx::Error> {
    let (record_kind, reason) = match note.kind {
        NoteKind::LinkNotFound => ("unknown_record", "link_not_found"),
        NoteKind::RecordTooLarge => ("unknown_record", "record_too_large"),
        NoteKind::AmbiguousLink => ("conflict", "ambiguous_link"),
        NoteKind::TextLabelUnknown => ("warning", "text_label_unknown"),
        NoteKind::TextNotStorable => ("warning", "text_not_storable"),
        NoteKind::FileNotRead => ("unknown_section", "file_not_read"),
    };
    let payload = serde_json::json!({"reason": reason, "details": note.details});
    store_record(
        connection,
        run_id,
        raw_object_id,
        (record_kind, "saved_posts"),
        note.code.as_deref(),
        payload,
    )
    .await
}

async fn store_record(
    connection: &mut PgConnection,
    run_id: Uuid,
    raw_object_id: Uuid,
    (record_kind, category): (&str, &str),
    code: Option<&str>,
    payload: serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "insert into threads_archive.export_records \
         (record_id, run_id, record_kind, category, provider_record_id, raw_object_id, payload) \
         values ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::now_v7())
    .bind(run_id)
    .bind(record_kind)
    .bind(category)
    .bind(code)
    .bind(raw_object_id)
    .bind(payload)
    .execute(connection)
    .await?;
    Ok(())
}

/// The closed codes of what the user should know. A file that is not read is no loss.
fn warnings(notes: &[Note]) -> Vec<String> {
    let codes: BTreeSet<&str> = notes
        .iter()
        .filter_map(|note| match note.kind {
            NoteKind::LinkNotFound | NoteKind::AmbiguousLink | NoteKind::RecordTooLarge => {
                Some(operations::POST_NOT_IDENTIFIED)
            }
            NoteKind::TextLabelUnknown | NoteKind::TextNotStorable => {
                Some(operations::TEXT_NOT_FOUND)
            }
            NoteKind::FileNotRead => None,
        })
        .collect();
    codes.into_iter().map(str::to_owned).collect()
}

async fn completeness_report(
    connection: &mut PgConnection,
    owner: Uuid,
    posts: &[SavedPost],
) -> Result<CompletenessReport, sqlx::Error> {
    let captured: Vec<Option<String>> = sqlx::query_scalar(
        "select post.provider_post_id from threads_archive.captures capture \
         left join threads_archive.posts post on post.post_id = capture.post_id \
         where capture.user_ref = $1",
    )
    .bind(owner)
    .fetch_all(connection)
    .await?;
    let non_comparable_captures = captured.iter().filter(|code| code.is_none()).count();
    let captured: BTreeSet<&str> = captured.iter().flatten().map(String::as_str).collect();
    let exported: BTreeSet<&str> = posts.iter().map(|post| post.code.as_str()).collect();
    Ok(CompletenessReport {
        export_identities: exported.len(),
        matched_captures: exported.intersection(&captured).count(),
        export_only: exported.difference(&captured).count(),
        capture_only: captured.difference(&exported).count(),
        non_comparable_captures,
    })
}

/// How the posts of one export compare with the captures of the owner.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct CompletenessReport {
    /// Distinct posts of the export.
    pub export_identities: usize,
    /// Captured posts that the export names too.
    pub matched_captures: usize,
    /// Posts of the export that no capture names.
    pub export_only: usize,
    /// Captured posts that the export does not name.
    pub capture_only: usize,
    /// Captures without an identity to compare.
    pub non_comparable_captures: usize,
}
