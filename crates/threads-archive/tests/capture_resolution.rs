//! The capture resolver against a real database and a local HTTP fake of the oEmbed endpoint.

mod common;

use std::io::Write as _;
use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};
use ratatoskr_identifiers::{TenantRef, UserId};
use ratatoskr_threads_archive::browser_capture_command::BrowserCaptureCommand;
use ratatoskr_threads_archive::browser_capture_inbox::accept;
use ratatoskr_threads_archive::capture_resolution::{CaptureResolver, ResolverPolicy};
use ratatoskr_threads_archive::data_export::{DataExportStore, ReceiptOutcome};
use ratatoskr_threads_archive::permalink::CanonicalizedUrl;
use ratatoskr_threads_archive::privacy_deletion::{DeletionRequest, DeletionStore, DeletionTarget};
use ratatoskr_threads_archive::public_resolution::{
    ApprovedOembedClient, PublicResolutionStore, RawObjectStore,
};
use ratatoskr_threads_archive::test_support::TestDatabase;
use ratatoskr_threads_archive::test_support::fake_oembed::{FakeOembed, FakeReply};
use sqlx::PgPool;
use uuid::Uuid;

use common::{PERMALINK, threads_command};

const MAX_ATTEMPTS: u32 = 5;

/// The instant every resolver pass in this file starts from. Delivery stamps `next_resolution_at`
/// with the database's `now()`, so the anchor must lie after any instant a test run can deliver at;
/// a fixed far-future literal does that without the test reading the wall clock. Every use below is
/// a relative offset from it (backoff waits, due times), so it never needs to be real time.
#[expect(
    clippy::expect_used,
    reason = "a fixed literal invalidates the test source rather than exercising production behavior"
)]
fn anchor() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2100-01-01T00:00:00Z")
        .expect("fixed RFC3339 instant")
        .with_timezone(&Utc)
}

struct Harness {
    database: TestDatabase,
    fake: FakeOembed,
    resolver: CaptureResolver,
    raw_root: PathBuf,
    capture_id: Uuid,
    owner: Uuid,
}

impl Harness {
    fn pool(&self) -> &PgPool {
        self.database.database.pool()
    }
}

/// Stores the capture of `command` as the consumer does, and returns it.
#[expect(
    clippy::expect_used,
    reason = "test helper: a failed write is the failure"
)]
async fn accepted(database: &TestDatabase, command: &BrowserCaptureCommand) -> Uuid {
    let mut transaction = database
        .database
        .pool()
        .begin()
        .await
        .expect("a transaction begins");
    let capture_id = accept(&mut transaction, command)
        .await
        .expect("the command persists");
    transaction.commit().await.expect("the capture commits");
    capture_id
}

/// A delivered capture waiting to be resolved, with a fake endpoint answering `replies`.
async fn harness(replies: Vec<FakeReply>) -> Harness {
    harness_of("browser_extension", replies).await
}

/// The same for a command with this `acquisition`.
#[expect(
    clippy::expect_used,
    reason = "test fixture: any failure to set the scenario up is the failure"
)]
async fn harness_of(acquisition: &str, replies: Vec<FakeReply>) -> Harness {
    let database = TestDatabase::create().await.expect("a test database");
    let fake = FakeOembed::start(PERMALINK, replies)
        .await
        .expect("the fake endpoint binds");
    let mut envelope = threads_command(Uuid::now_v7());
    envelope
        .payload
        .insert("acquisition".to_owned(), acquisition.into());
    let command = BrowserCaptureCommand::parse(&envelope).expect("the Threads command is accepted");
    let capture_id = accepted(&database, &command).await;
    let raw_root = std::env::temp_dir().join(format!("ratatoskr-threads-raw-{}", Uuid::now_v7()));
    let resolver = CaptureResolver::new(
        database.database.clone(),
        ApprovedOembedClient::for_loopback_test(&fake.endpoint()).expect("a loopback endpoint"),
        RawObjectStore::new(&raw_root),
        ResolverPolicy {
            max_attempts: MAX_ATTEMPTS,
            batch_size: 8,
            poll_interval: std::time::Duration::from_millis(10),
        },
    );
    Harness {
        database,
        fake,
        resolver,
        raw_root,
        capture_id,
        owner: command.user_ref(),
    }
}

/// The payloads of every operation report in the outbox, oldest first.
#[expect(clippy::expect_used, reason = "test helper: an unanswered query fails")]
async fn reports(pool: &PgPool) -> Vec<serde_json::Value> {
    sqlx::query_scalar(
        "select payload from threads_archive.outbox \
         where subject = 'evt.platform.operation.reported.v1' order by position",
    )
    .fetch_all(pool)
    .await
    .expect("reading reports")
}

/// The terminal report payloads (everything after the queued one).
async fn terminal_reports(pool: &PgPool) -> Vec<serde_json::Value> {
    reports(pool)
        .await
        .into_iter()
        .filter(|envelope| {
            envelope.pointer("/payload/status") != Some(&serde_json::json!("queued"))
        })
        .collect()
}

#[expect(clippy::expect_used, reason = "test helper: an unanswered query fails")]
async fn scalar_count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(pool)
        .await
        .expect("counting rows")
}

#[expect(clippy::expect_used, reason = "test helper: an unanswered query fails")]
async fn capture_state(pool: &PgPool, capture_id: Uuid) -> (String, i32, Option<DateTime<Utc>>) {
    sqlx::query_as(
        "select status, resolution_attempts, next_resolution_at \
         from threads_archive.captures where capture_id = $1",
    )
    .bind(capture_id)
    .fetch_one(pool)
    .await
    .expect("reading the capture")
}

#[expect(
    clippy::expect_used,
    reason = "test helper: a failed pass fails the test"
)]
async fn run_at(harness: &Harness, now: DateTime<Utc>) -> (usize, usize) {
    let summary = harness
        .resolver
        .run_due_once(now)
        .await
        .expect("the resolver pass completes");
    (summary.claimed, summary.reported)
}

#[tokio::test]
async fn a_public_post_is_preserved_and_reported_exactly_once() {
    let harness = harness(vec![FakeReply::Oembed]).await;
    let pool = harness.pool();

    assert_eq!(run_at(&harness, anchor()).await, (1, 1));

    let (status, attempts, _due) = capture_state(pool, harness.capture_id).await;
    assert_eq!((status.as_str(), attempts), ("resolved", 0));
    let reported: Option<DateTime<Utc>> = sqlx::query_scalar(
        "select operation_reported_at from threads_archive.captures where capture_id = $1",
    )
    .bind(harness.capture_id)
    .fetch_one(pool)
    .await
    .expect("reading the idempotency guard");
    assert!(reported.is_some(), "the terminal report sets the guard");

    let facts: Vec<serde_json::Value> = sqlx::query_scalar(
        "select payload from threads_archive.outbox \
         where subject = 'evt.social.source.captured.v1'",
    )
    .fetch_all(pool)
    .await
    .expect("reading facts");
    assert_eq!(facts.len(), 1, "one captured fact");
    assert_eq!(
        facts[0]["tenant_id"],
        format!("user:{}", harness.owner),
        "the fact is owned by the command's tenant"
    );

    let source: Uuid = sqlx::query_scalar(
        "select social_source_id from threads_archive.social_sources where user_ref = $1",
    )
    .bind(harness.owner)
    .fetch_one(pool)
    .await
    .expect("the stored source identity");
    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1, "exactly one terminal report");
    let payload = &terminal[0]["payload"];
    assert_eq!(payload["status"], "succeeded");
    assert_eq!(payload["stage"], "capture_preserved");
    assert_eq!(payload["results"][0]["result_kind"], "social.post");
    assert_eq!(
        payload["results"][0]["target"],
        format!("social_source:{source}"),
        "the report names the actual stored source"
    );
    assert_eq!(
        terminal[0]["tenant_id"],
        format!("user:{}", harness.owner),
        "the report is owned by the command's tenant"
    );

    assert_eq!(
        run_at(&harness, anchor() + Duration::hours(2)).await,
        (0, 0)
    );
    assert_eq!(terminal_reports(pool).await.len(), 1);
    assert_eq!(
        harness.fake.requests(),
        1,
        "a reported capture is never refetched"
    );
    harness.database.cleanup().await.expect("cleanup");
}

/// Imports a Data Export of `owner` that holds the post at [`PERMALINK`] with `text`.
#[expect(
    clippy::expect_used,
    reason = "test fixture: any failure to set the scenario up is the failure"
)]
async fn import(harness: &Harness, text: &str) {
    let code = PERMALINK.rsplit('/').next().expect("a post code");
    let manifest = serde_json::json!({
        "version": "threads-export-v1",
        "posts": [{"id": code, "permalink": PERMALINK, "text": text}],
        "relations": [],
    });
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    archive
        .start_file(
            "threads_export.json",
            zip::write::SimpleFileOptions::default(),
        )
        .expect("an entry starts");
    archive
        .write_all(manifest.to_string().as_bytes())
        .expect("an entry writes");
    let archive = archive.finish().expect("the archive ends").into_inner();
    let store = DataExportStore::new(
        &harness.database.database,
        RawObjectStore::new(&harness.raw_root),
    );
    let (ReceiptOutcome::Created(receipt) | ReceiptOutcome::Replayed(receipt)) = store
        .receive(harness.owner, &archive)
        .await
        .expect("the archive is received");
    store.import(&receipt).await.expect("the archive imports");
}

/// The oEmbed answer has no text, so it adds a holding to the imported post and takes nothing away.
#[tokio::test]
async fn a_sent_link_keeps_the_imported_text_and_ends_its_own_operation() {
    let harness = harness_of("sent_link", vec![FakeReply::Oembed]).await;
    let pool = harness.pool();
    import(&harness, "Imported words").await;

    assert_eq!(run_at(&harness, anchor()).await, (1, 1));

    let stored: Vec<Option<String>> =
        sqlx::query_scalar("select text_content from threads_archive.posts")
            .fetch_all(pool)
            .await
            .expect("reading the post row");
    assert_eq!(stored, [Some("Imported words".to_owned())]);
    let facts: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "select subject, payload -> 'payload' from threads_archive.outbox \
         where subject like 'evt.social.source.%' order by position",
    )
    .fetch_all(pool)
    .await
    .expect("reading facts");
    let [(_, of_import), (subject, of_link)]: [_; 2] = facts
        .try_into()
        .expect("one fact of the import and one of the link");
    assert_eq!(subject, "evt.social.source.updated.v1");
    assert_eq!(of_link["source"]["acquisition"], "sent_link");
    assert_eq!(of_link["source"]["text"], "Imported words");
    assert_eq!(of_link["source"]["completeness"], "complete");
    for fact in [&of_import, &of_link] {
        assert_eq!(
            fact.get("operation_id"),
            None,
            "Knowledge ends no operation"
        );
    }

    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1, "exactly one terminal report");
    assert_eq!(terminal[0]["payload"]["status"], "succeeded");
    assert_eq!(terminal[0]["payload"]["stage"], "capture_preserved");
    harness.database.cleanup().await.expect("cleanup");
}

/// Nobody but this service ends the operation of a link without a text.
#[tokio::test]
async fn a_sent_link_without_any_text_gives_a_partial_fact_and_ends_its_operation() {
    let harness = harness_of("sent_link", vec![FakeReply::Oembed]).await;
    let pool = harness.pool();

    assert_eq!(run_at(&harness, anchor()).await, (1, 1));

    let fact: serde_json::Value = sqlx::query_scalar(
        "select payload -> 'payload' from threads_archive.outbox \
         where subject = 'evt.social.source.captured.v1'",
    )
    .fetch_one(pool)
    .await
    .expect("one captured fact");
    assert_eq!(fact["source"]["acquisition"], "sent_link");
    assert_eq!(fact["source"]["completeness"], "partial");
    assert_eq!(fact["source"].get("text"), None);
    assert_eq!(fact.get("operation_id"), None);
    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1, "exactly one terminal report");
    assert_eq!(terminal[0]["payload"]["status"], "succeeded");
    assert_eq!(terminal[0]["payload"]["stage"], "capture_preserved");
    harness.database.cleanup().await.expect("cleanup");
}

/// The ID and subject of the newest source fact, and the millisecond in that ID.
#[expect(clippy::expect_used, reason = "test helper: an unanswered query fails")]
async fn newest_fact(pool: &PgPool) -> (Uuid, String, u128) {
    let (id, subject, in_envelope): (Uuid, String, String) = sqlx::query_as(
        "select message_id, subject, payload ->> 'event_id' from threads_archive.outbox \
         where subject like 'evt.social.source.%' order by position desc limit 1",
    )
    .fetch_one(pool)
    .await
    .expect("reading the newest fact");
    assert_eq!(in_envelope, id.to_string());
    assert_eq!(
        id.get_version_num(),
        7,
        "Knowledge reads a time from the ID"
    );
    (id, subject, id.as_u128() >> 80)
}

#[expect(clippy::expect_used, reason = "test helper: an unanswered query fails")]
async fn database_millis(pool: &PgPool) -> u128 {
    let now: DateTime<Utc> = sqlx::query_scalar("select clock_timestamp()")
        .fetch_one(pool)
        .await
        .expect("reading the clock");
    u128::try_from(now.timestamp_millis()).expect("a time after 1970")
}

/// Knowledge orders a removal against a capture by the time in the event ID, because the clock of a
/// browser can be wrong. The commands here come from clocks that are years off in both directions.
#[tokio::test]
async fn each_fact_has_a_new_id_with_the_time_of_its_recording() {
    let harness = harness(vec![FakeReply::Oembed, FakeReply::Oembed]).await;
    let pool = harness.pool();
    sqlx::query("update threads_archive.captures set captured_at = '2090-01-01T00:00:00Z'")
        .execute(pool)
        .await
        .expect("the first browser is ahead");
    let started = database_millis(pool).await;
    assert_eq!(run_at(&harness, anchor()).await, (1, 1));
    let (first, subject, captured) = newest_fact(pool).await;
    assert_eq!(subject, "evt.social.source.captured.v1");

    DeletionStore::new(&harness.database.database)
        .apply(DeletionRequest {
            operation_id: Uuid::now_v7(),
            user_ref: harness.owner,
            target: DeletionTarget::Capture(harness.capture_id),
        })
        .await
        .expect("the deletion succeeds");
    let (removal, subject, removed) = newest_fact(pool).await;
    assert_eq!(subject, "evt.social.source.removed.v1");

    let mut again = threads_command(Uuid::now_v7());
    again.tenant_id = Some(TenantRef::of_user(UserId(harness.owner)));
    again
        .payload
        .insert("captured_at".to_owned(), "2001-01-01T00:00:00Z".into());
    let again = BrowserCaptureCommand::parse(&again).expect("the second command is accepted");
    accepted(&harness.database, &again).await;
    assert_eq!(run_at(&harness, anchor()).await, (1, 1));
    let (second, subject, recaptured) = newest_fact(pool).await;
    let ended = database_millis(pool).await;

    assert_eq!(subject, "evt.social.source.captured.v1");
    assert!(
        first < removal && removal < second,
        "each ID is new and later"
    );
    assert!(
        started <= captured && captured <= removed && removed <= recaptured && recaptured <= ended,
        "{started} {captured} {removed} {recaptured} {ended}"
    );
    harness.database.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn a_deleted_post_is_tombstoned_and_reported_as_deleted() {
    let harness = harness(vec![FakeReply::Status(404)]).await;
    let pool = harness.pool();

    assert_eq!(run_at(&harness, anchor()).await, (1, 1));

    let (status, _attempts, _due) = capture_state(pool, harness.capture_id).await;
    assert_eq!(status, "unavailable");
    assert_eq!(
        scalar_count(
            pool,
            "select count(*) from threads_archive.tombstones where availability = 'deleted'"
        )
        .await,
        1
    );
    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1);
    let payload = &terminal[0]["payload"];
    assert_eq!(payload["status"], "failed");
    assert_eq!(payload["error"]["code"], "social.source.deleted");
    assert_eq!(payload["error"]["retryable"], false);
    assert_eq!(
        scalar_count(
            pool,
            "select count(*) from threads_archive.outbox \
             where subject = 'evt.social.source.captured.v1'"
        )
        .await,
        0,
        "nothing was preserved, so no fact"
    );
    assert_eq!(
        run_at(&harness, anchor() + Duration::hours(2)).await,
        (0, 0)
    );
    harness.database.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn a_forbidden_post_is_reported_as_permanently_unavailable() {
    let harness = harness(vec![FakeReply::Status(403)]).await;
    let pool = harness.pool();

    assert_eq!(run_at(&harness, anchor()).await, (1, 1));

    let (status, _attempts, _due) = capture_state(pool, harness.capture_id).await;
    assert_eq!(status, "unavailable");
    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1);
    let payload = &terminal[0]["payload"];
    assert_eq!(payload["status"], "failed");
    assert_eq!(payload["stage"], "capture_unavailable");
    assert_eq!(payload["error"]["code"], "social.source.unavailable");
    assert_eq!(payload["error"]["retryable"], false);
    harness.database.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn transient_failures_back_off_on_the_bounded_schedule_then_succeed() {
    let mut replies = vec![FakeReply::Status(503); 4];
    replies.push(FakeReply::Oembed);
    let harness = harness(replies).await;
    let pool = harness.pool();

    let mut now = anchor();
    for (attempt, wait_seconds) in [(1, 30), (2, 120), (3, 480), (4, 1_800)] {
        assert_eq!(
            run_at(&harness, now).await,
            (1, 0),
            "attempt {attempt} is retried"
        );
        let (status, attempts, due) = capture_state(pool, harness.capture_id).await;
        assert_eq!((status.as_str(), attempts), ("accepted", attempt));
        let due = due.expect("a retry is scheduled");
        assert_eq!(
            due,
            now + Duration::seconds(wait_seconds),
            "attempt {attempt}"
        );
        assert_eq!(
            run_at(&harness, due - Duration::seconds(1)).await,
            (0, 0),
            "nothing runs before the retry is due"
        );
        now = due;
    }
    assert!(
        terminal_reports(pool).await.is_empty(),
        "no report while retrying"
    );

    assert_eq!(run_at(&harness, now).await, (1, 1));
    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0]["payload"]["status"], "succeeded");
    assert_eq!(harness.fake.requests(), 5);
    harness.database.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn exhausted_transient_failures_end_in_one_retryable_failure() {
    let harness = harness(vec![FakeReply::Status(503)]).await;
    let pool = harness.pool();

    let mut now = anchor();
    for attempt in 1..MAX_ATTEMPTS {
        assert_eq!(run_at(&harness, now).await, (1, 0), "attempt {attempt}");
        let (_status, _attempts, due) = capture_state(pool, harness.capture_id).await;
        now = due.expect("a retry is scheduled");
    }
    assert_eq!(
        run_at(&harness, now).await,
        (1, 1),
        "the last attempt reports"
    );

    let (status, attempts, _due) = capture_state(pool, harness.capture_id).await;
    assert_eq!(
        status, "accepted",
        "an exhausted retry is not deletion evidence"
    );
    assert_eq!(attempts, 5);
    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1);
    let payload = &terminal[0]["payload"];
    assert_eq!(payload["status"], "failed");
    assert_eq!(payload["error"]["code"], "social.source.unavailable");
    assert_eq!(payload["error"]["retryable"], true);
    assert_eq!(
        scalar_count(
            pool,
            "select count(*) from threads_archive.capture_resolutions \
             where outcome = 'resolver_failed'"
        )
        .await,
        5,
        "every failed attempt is stored as evidence"
    );
    assert_eq!(
        scalar_count(pool, "select count(*) from threads_archive.tombstones").await,
        0
    );
    assert_eq!(run_at(&harness, now + Duration::hours(2)).await, (0, 0));
    assert_eq!(harness.fake.requests(), 5);
    harness.database.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn a_crash_between_recording_and_reporting_only_reports() {
    let harness = harness(vec![FakeReply::Oembed]).await;
    let pool = harness.pool();

    // The first run got as far as recording the observation, then died before the report.
    let client = ApprovedOembedClient::for_loopback_test(&harness.fake.endpoint())
        .expect("a loopback endpoint");
    let raw_root = std::env::temp_dir().join(format!("ratatoskr-threads-raw-{}", Uuid::now_v7()));
    let store =
        PublicResolutionStore::new(&harness.database.database, RawObjectStore::new(raw_root));
    let canonical = CanonicalizedUrl::try_from(PERMALINK).expect("a supported permalink");
    client
        .resolve_and_record(&store, harness.capture_id, canonical.permalink())
        .await
        .expect("the observation is recorded");
    let (status, _attempts, _due) = capture_state(pool, harness.capture_id).await;
    assert_eq!(status, "resolved");
    assert!(
        terminal_reports(pool).await.is_empty(),
        "the crash left no report"
    );

    assert_eq!(run_at(&harness, anchor()).await, (1, 1));

    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0]["payload"]["status"], "succeeded");
    assert_eq!(
        harness.fake.requests(),
        1,
        "the recorded capture is not fetched again"
    );
    harness.database.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn a_resolved_capture_whose_source_is_gone_is_reported_instead_of_stopping_the_resolver() {
    let harness = harness(vec![FakeReply::Oembed]).await;
    let pool = harness.pool();

    // The capture says it was resolved, but the post it points at no longer exists (for example
    // after an owner deletion). Reporting it must not depend on a source that cannot be read.
    sqlx::query(
        "update threads_archive.captures set status = 'resolved', post_id = null \
         where capture_id = $1",
    )
    .bind(harness.capture_id)
    .execute(pool)
    .await
    .expect("orphaning the resolved capture");

    assert_eq!(run_at(&harness, anchor()).await, (1, 1));

    let terminal = terminal_reports(pool).await;
    assert_eq!(terminal.len(), 1, "the operation is not left waiting");
    let payload = &terminal[0]["payload"];
    assert_eq!(payload["status"], "failed");
    assert_eq!(payload["error"]["code"], "social.source.unavailable");
    assert_eq!(payload["error"]["retryable"], false);
    assert_eq!(
        run_at(&harness, anchor() + Duration::hours(2)).await,
        (0, 0),
        "the poison capture does not come back"
    );
    assert_eq!(harness.fake.requests(), 0, "nothing is fetched for it");
    harness.database.cleanup().await.expect("cleanup");
}
