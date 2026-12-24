//! A capture command that Platform issued before a deletion and that arrives after it.

#![allow(
    clippy::expect_used,
    reason = "the disposable database is the integration contract"
)]

mod common;

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use ratatoskr_event_envelope::CommandEnvelope;
use ratatoskr_identifiers::{TenantRef, UserId, WireTimestamp};
use ratatoskr_service_runtime::{Disposition, Incoming, Processor as _};
use ratatoskr_threads_archive::browser_capture_inbox::BrowserCaptureHandler;
use ratatoskr_threads_archive::nats;
use ratatoskr_threads_archive::permalink::CanonicalizedUrl;
use ratatoskr_threads_archive::privacy_deletion::{DeletionRequest, DeletionStore, DeletionTarget};
use ratatoskr_threads_archive::public_resolution::{
    PublicResolutionStore, RawObjectStore, parse_observation,
};
use ratatoskr_threads_archive::test_support::TestDatabase;
use serde_json::Value;
use uuid::Uuid;

use common::{PERMALINK, threads_command};

const REFUSED: Disposition = Disposition::Reject("rejected_by_handler");

struct Archive {
    test: TestDatabase,
    raw_root: PathBuf,
    owner: Uuid,
}

impl Archive {
    async fn new() -> Self {
        Self {
            test: TestDatabase::create().await.expect("a test database"),
            raw_root: std::env::temp_dir().join(format!("threads-late-{}", Uuid::now_v7())),
            owner: Uuid::now_v7(),
        }
    }

    /// The clock that stamps a removal.
    async fn now(&self) -> DateTime<Utc> {
        sqlx::query_scalar("select clock_timestamp()")
            .fetch_one(self.test.database.pool())
            .await
            .expect("the clock reads")
    }

    /// A command that Platform issued at `issued_at`, with the time of the browser in `captured_at`.
    fn command(&self, issued_at: DateTime<Utc>, captured_at: &str) -> CommandEnvelope {
        let mut command = threads_command(Uuid::now_v7());
        command.tenant_id = Some(TenantRef::of_user(UserId(self.owner)));
        // The wire form has no trailing zeros.
        let issued_at = issued_at.format("%Y-%m-%dT%H:%M:%S%.6f").to_string();
        let issued_at = issued_at.trim_end_matches('0').trim_end_matches('.');
        command.issued_at = WireTimestamp::parse(&format!("{issued_at}Z")).expect("a wire time");
        command
            .payload
            .insert("captured_at".to_owned(), captured_at.into());
        command
    }

    async fn deliver(&self, command: &CommandEnvelope) -> Disposition {
        nats::processor(
            &self.test.database,
            nats::CONSUMER_NAME,
            BrowserCaptureHandler,
        )
        .expect("the consumer builds")
        .process(&Incoming::new(
            nats::COMMAND_SUBJECT,
            command.to_canonical_json().expect("the command serializes"),
        ))
        .await
    }

    /// Delivers a command that Platform issues now, and returns its capture.
    async fn capture(&self) -> Uuid {
        let command = self.command(self.now().await, "2026-08-17T06:30:00Z");
        assert_eq!(self.deliver(&command).await, Disposition::Done);
        sqlx::query_scalar("select capture_id from threads_archive.captures where command_id = $1")
            .bind(command.command_id.0)
            .fetch_one(self.test.database.pool())
            .await
            .expect("the capture is stored")
    }

    async fn resolve(&self, capture_id: Uuid) {
        let body = serde_json::json!({
            "provider_name": "Threads", "url": PERMALINK, "html": "<blockquote>x</blockquote>"})
        .to_string();
        let requested = CanonicalizedUrl::try_from(PERMALINK).expect("a supported permalink");
        let post = parse_observation(requested.permalink(), &body).expect("a valid answer");
        PublicResolutionStore::new(&self.test.database, RawObjectStore::new(&self.raw_root))
            .record(capture_id, &post, body.as_bytes())
            .await
            .expect("the capture resolves");
    }

    async fn erase(&self, capture_id: Uuid) {
        DeletionStore::new(&self.test.database)
            .apply(DeletionRequest {
                operation_id: Uuid::now_v7(),
                user_ref: self.owner,
                target: DeletionTarget::Capture(capture_id),
            })
            .await
            .expect("the capture is erased");
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(self.test.database.pool())
            .await
            .expect("the rows count")
    }

    /// Delivers `command` twice, and asserts that it brings nothing back and that its operation
    /// ends once.
    async fn assert_refused(&self, command: &CommandEnvelope) {
        assert_eq!(self.deliver(command).await, REFUSED);
        self.deliver(command).await;
        for sql in [
            "select count(*) from threads_archive.captures",
            "select count(*) from threads_archive.library_posts",
            "select count(*) from threads_archive.outbox \
             where subject in ('evt.social.source.captured.v1', 'evt.social.source.updated.v1')",
        ] {
            assert_eq!(self.count(sql).await, 0, "{sql}");
        }
        let reports: Vec<Value> = sqlx::query_scalar(
            "select payload -> 'payload' from threads_archive.outbox \
             where payload #>> '{payload,operation_id}' = $1",
        )
        .bind(command.payload.get("operation_id").and_then(Value::as_str))
        .fetch_all(self.test.database.pool())
        .await
        .expect("the reports read");
        let ends = reports
            .iter()
            .map(|report| {
                let member = |path| report.pointer(path).and_then(Value::as_str);
                (member("/status"), member("/error/code"))
            })
            .collect::<Vec<_>>();
        assert_eq!(ends, [(Some("failed"), Some("social.source.unavailable"))]);
    }

    async fn drop(self) {
        self.test.cleanup().await.expect("cleanup");
        let _ = std::fs::remove_dir_all(&self.raw_root);
    }
}

#[tokio::test]
async fn a_command_from_before_the_deletion_does_not_bring_the_post_back() {
    let archive = Archive::new().await;
    let capture = archive.capture().await;
    archive.resolve(capture).await;
    // The clock of the browser is ahead, so only the time of Platform tells the order.
    let late = archive.command(archive.now().await, "2090-01-01T00:00:00Z");
    archive.erase(capture).await;

    archive.assert_refused(&late).await;
    archive.drop().await;
}

#[tokio::test]
async fn the_deletion_of_an_unresolved_capture_holds_against_a_late_command_too() {
    let archive = Archive::new().await;
    let capture = archive.capture().await;
    let late = archive.command(archive.now().await, "2090-01-01T00:00:00Z");
    archive.erase(capture).await;

    archive.assert_refused(&late).await;
    archive.drop().await;
}

#[tokio::test]
async fn the_last_deletion_of_a_post_decides() {
    let archive = Archive::new().await;
    let first = archive.capture().await;
    archive.resolve(first).await;
    archive.erase(first).await;
    let second = archive.capture().await;
    archive.resolve(second).await;
    let late = archive.command(archive.now().await, "2090-01-01T00:00:00Z");
    archive.erase(second).await;

    archive.assert_refused(&late).await;
    archive.drop().await;
}

#[tokio::test]
async fn a_slow_browser_clock_does_not_make_a_new_capture_an_old_one() {
    let archive = Archive::new().await;
    let first = archive.capture().await;
    archive.resolve(first).await;
    archive.erase(first).await;

    let new = archive.command(archive.now().await, "2001-01-01T00:00:00Z");
    assert_eq!(archive.deliver(&new).await, Disposition::Done);
    let captures = "select count(*) from threads_archive.captures";
    assert_eq!(archive.count(captures).await, 1);
    archive.drop().await;
}

/// The deletion of one of two captures erases no post, so a late command brings nothing back.
#[tokio::test]
async fn a_late_command_for_a_post_that_the_owner_still_holds_is_accepted() {
    let archive = Archive::new().await;
    let erased = archive.capture().await;
    archive.resolve(erased).await;
    let kept = archive.capture().await;
    archive.resolve(kept).await;
    let late = archive.command(archive.now().await, "2026-08-17T06:30:00Z");
    archive.erase(erased).await;

    assert_eq!(archive.deliver(&late).await, Disposition::Done);
    let captures = "select count(*) from threads_archive.captures";
    assert_eq!(archive.count(captures).await, 2);
    archive.drop().await;
}
