//! The deletion of raw objects that nothing refers to.

use ratatoskr_threads_archive::blob_deletion::{
    BlobDeletionBackend, BlobDeletionFailure, BlobDeletionTaskOutcome, process_blob_deletion_task,
};
use ratatoskr_threads_archive::test_support::TestDatabase;

struct FailOnceThenDelete {
    path: std::path::PathBuf,
    failed: std::sync::atomic::AtomicBool,
}

impl BlobDeletionBackend for FailOnceThenDelete {
    fn delete_if_matches<'a>(
        &'a self,
        _blob_ref: &'a str,
        _content_hash: &'a [u8],
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), BlobDeletionFailure>> + Send + 'a>,
    > {
        Box::pin(async move {
            if !self.failed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return Err(BlobDeletionFailure::StorageUnavailable);
            }
            tokio::fs::remove_file(&self.path)
                .await
                .map_err(|_| BlobDeletionFailure::StorageUnavailable)
        })
    }
}

#[tokio::test]
async fn failed_blob_delete_stays_pending_and_retries_to_verified_absence() {
    use sha2::{Digest as _, Sha256};

    let test = TestDatabase::create().await.expect("a fresh test database");
    let root = std::env::temp_dir().join(format!("threads-delete-test-{}", uuid::Uuid::now_v7()));
    let digest = Sha256::digest(b"unreferenced synthetic bytes").to_vec();
    let digest_hex = digest.iter().fold(String::new(), |mut output, byte| {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
        output
    });
    let path = root.join("sha256").join(&digest_hex);
    tokio::fs::create_dir_all(path.parent().expect("digest path has parent"))
        .await
        .expect("test store root");
    tokio::fs::write(&path, b"unreferenced synthetic bytes")
        .await
        .expect("test object stores");
    let task_id = uuid::Uuid::now_v7();
    sqlx::query(
        "insert into threads_archive.blob_deletion_tasks \
         (task_id, blob_ref, content_hash, state) values ($1, $2, $3, 'pending')",
    )
    .bind(task_id)
    .bind(format!("threads-archive/raw/sha256/{digest_hex}"))
    .bind(&digest)
    .execute(test.database.pool())
    .await
    .expect("deletion task stores");
    let backend = FailOnceThenDelete {
        path: path.clone(),
        failed: std::sync::atomic::AtomicBool::new(false),
    };

    let first = process_blob_deletion_task(&test.database, &backend, task_id)
        .await
        .expect("first attempt records failure");
    let second = process_blob_deletion_task(&test.database, &backend, task_id)
        .await
        .expect("retry completes");
    let stored: (String, i32, Option<String>) = sqlx::query_as(
        "select state, attempt_count, last_failure_class \
         from threads_archive.blob_deletion_tasks where task_id = $1",
    )
    .bind(task_id)
    .fetch_one(test.database.pool())
    .await
    .expect("task state reads");

    assert_eq!(
        first,
        BlobDeletionTaskOutcome::Pending(BlobDeletionFailure::StorageUnavailable)
    );
    assert_eq!(second, BlobDeletionTaskOutcome::Complete);
    assert_eq!(stored, ("complete".to_owned(), 2, None));
    assert!(!path.exists(), "complete requires verified absence");

    if root.exists() {
        std::fs::remove_dir_all(root).expect("test storage cleanup");
    }
    test.cleanup().await.expect("cleanup must drop");
}
