//! The text that the browser of the user showed comes with the capture, and nobody asks Meta.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "the disposable database is the integration contract"
)]

mod common;

use ratatoskr_event_envelope::{CommandEnvelope, EventEnvelope};
use ratatoskr_identifiers::{TenantRef, UserId, WireTimestamp};
use ratatoskr_service_runtime::{Disposition, Incoming, Processor as _};
use ratatoskr_social_contracts::{SocialSourceCaptured, SocialSourceUpdated};
use ratatoskr_threads_archive::browser_capture_inbox::BrowserCaptureHandler;
use ratatoskr_threads_archive::nats;
use ratatoskr_threads_archive::privacy_deletion::{DeletionRequest, DeletionStore, DeletionTarget};
use ratatoskr_threads_archive::test_support::TestDatabase;
use serde_json::{Value, json};
use uuid::Uuid;

use common::threads_command;

const CAPTURED: &str = "evt.social.source.captured.v1";
const UPDATED: &str = "evt.social.source.updated.v1";
const REMOVED: &str = "evt.social.source.removed.v1";
const REPORTED: &str = "evt.platform.operation.reported.v1";

/// The second of 2026-08-17 at which a test capture happens.
fn at(second: u8) -> String {
    format!("2026-08-17T06:30:{second:02}Z")
}

/// The same second one day later, as a browser says whose clock runs ahead.
fn ahead(second: u8) -> String {
    format!("2026-08-18T06:30:{second:02}Z")
}

struct Archive {
    test: TestDatabase,
    owner: Uuid,
}

impl Archive {
    async fn new() -> Self {
        Self {
            test: TestDatabase::create().await.expect("a test database"),
            owner: Uuid::now_v7(),
        }
    }

    /// A command that Platform issued at `second`, from a browser with the right clock.
    fn command(&self, second: u8, text: Option<&str>) -> CommandEnvelope {
        self.command_by(second, &at(second), text)
    }

    /// A command that Platform issued at `second`, from a browser whose clock says `clock`.
    fn command_by(&self, second: u8, clock: &str, text: Option<&str>) -> CommandEnvelope {
        let mut command = threads_command(Uuid::now_v7());
        command.tenant_id = Some(TenantRef::of_user(UserId(self.owner)));
        command.issued_at = WireTimestamp::parse(&at(second)).expect("a wire time");
        command
            .payload
            .insert("captured_at".to_owned(), clock.into());
        if let Some(text) = text {
            command.payload.insert("text".to_owned(), text.into());
        }
        command
    }

    async fn deliver(&self, command: &CommandEnvelope) -> Uuid {
        let disposition = nats::processor(
            &self.test.database,
            nats::CONSUMER_NAME,
            BrowserCaptureHandler,
        )
        .expect("the consumer builds")
        .process(&Incoming::new(
            nats::COMMAND_SUBJECT,
            command.to_canonical_json().expect("the command serializes"),
        ))
        .await;
        assert_eq!(disposition, Disposition::Done);
        operation(command)
    }

    /// Captures the post in the browser at `second`, and returns the operation.
    async fn capture(&self, second: u8, text: Option<&str>) -> Uuid {
        self.deliver(&self.command(second, text)).await
    }

    /// The link of the post without a text, as the bot sends it.
    async fn send_link(&self, second: u8) -> Uuid {
        let mut command = self.command(second, None);
        command
            .payload
            .insert("acquisition".to_owned(), "sent_link".into());
        self.deliver(&command).await
    }

    async fn queued(&self, subject: &str) -> Vec<Value> {
        sqlx::query_scalar(
            "select payload from threads_archive.outbox where subject = $1 order by position",
        )
        .bind(subject)
        .fetch_all(self.test.database.pool())
        .await
        .expect("the outbox reads")
    }

    /// The subject and the payload of every fact, oldest first.
    async fn facts(&self) -> Vec<(String, Value)> {
        sqlx::query_as(
            "select subject, payload -> 'payload' from threads_archive.outbox \
             where subject in ($1, $2) order by position",
        )
        .bind(CAPTURED)
        .bind(UPDATED)
        .fetch_all(self.test.database.pool())
        .await
        .expect("the outbox reads")
    }

    async fn last_fact(&self) -> Value {
        self.facts().await.pop().expect("a fact").1
    }

    /// The text that the read routes show for the one post of the owner.
    async fn listed_text(&self) -> Option<String> {
        let page = self.test.database.posts_page(self.owner, None, 10).await;
        let [post] = &page.expect("the library reads").items[..] else {
            panic!("one post");
        };
        post.excerpt.clone()
    }

    /// The status, the stage and the number of results of the reports of `operation`.
    async fn reports(&self, operation: Uuid) -> Vec<(String, String, usize)> {
        self.queued(REPORTED)
            .await
            .iter()
            .map(|report| &report["payload"])
            .filter(|report| report["operation_id"] == operation.to_string())
            .map(|report| {
                (
                    report["status"].as_str().expect("a status").to_owned(),
                    report["stage"].as_str().expect("a stage").to_owned(),
                    report["results"].as_array().map_or(0, Vec::len),
                )
            })
            .collect()
    }

    /// Asserts that Knowledge got `operation` with `text`, and that Platform knows it.
    async fn assert_handed_over(&self, operation: Uuid, text: &str) {
        let waiting = self
            .facts()
            .await
            .into_iter()
            .map(|(_, fact)| fact)
            .filter(|fact| fact["operation_id"] == operation.to_string())
            .collect::<Vec<_>>();
        assert_eq!(waiting.len(), 1, "one fact carries the operation");
        assert_eq!(waiting[0]["source"]["text"], text);
        assert_eq!(
            self.reports(operation).await,
            [
                ("queued".to_owned(), "capture_queued".to_owned(), 0),
                ("running".to_owned(), "analysis".to_owned(), 1),
            ]
        );
    }

    /// Asserts that this service ended `operation` itself.
    async fn assert_preserved(&self, operation: Uuid) {
        assert_eq!(
            self.reports(operation).await,
            [
                ("queued".to_owned(), "capture_queued".to_owned(), 0),
                ("succeeded".to_owned(), "capture_preserved".to_owned(), 1),
            ]
        );
        let waiting = self
            .facts()
            .await
            .iter()
            .any(|(_, fact)| fact.get("operation_id").is_some());
        assert!(!waiting, "nobody ends an operation twice");
    }

    async fn erase(&self, second: u8) {
        let capture: Uuid = sqlx::query_scalar(
            "select capture_id from threads_archive.captures \
             where user_ref = $1 and captured_at = $2::text::timestamptz",
        )
        .bind(self.owner)
        .bind(at(second))
        .fetch_one(self.test.database.pool())
        .await
        .expect("the capture is stored");
        DeletionStore::new(&self.test.database)
            .apply(DeletionRequest {
                operation_id: Uuid::now_v7(),
                user_ref: self.owner,
                target: DeletionTarget::Capture(capture),
            })
            .await
            .expect("the capture is erased");
    }

    /// Every row of the schema as text, so that no table can hide a word.
    async fn everything(&self) -> String {
        let tables: Vec<String> = sqlx::query_scalar(
            "select table_name::text from information_schema.tables \
             where table_schema = 'threads_archive'",
        )
        .fetch_all(self.test.database.pool())
        .await
        .expect("the tables read");
        let mut all = String::new();
        for table in tables {
            let rows: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "select string_agg(line::text, ' ') from threads_archive.{table} line"
            )))
            .fetch_one(self.test.database.pool())
            .await
            .expect("the rows read");
            all.push_str(&rows.unwrap_or_default());
        }
        all
    }

    async fn drop(self) {
        self.test.cleanup().await.expect("cleanup");
    }
}

fn operation(command: &CommandEnvelope) -> Uuid {
    command.payload["operation_id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("an operation")
}

#[tokio::test]
async fn a_text_is_published_and_knowledge_ends_the_operation() {
    let archive = Archive::new().await;
    let operation = archive.capture(1, Some("First line\nsecond line")).await;

    archive
        .assert_handed_over(operation, "First line\nsecond line")
        .await;
    let facts = archive.queued(CAPTURED).await;
    assert_eq!(facts.len(), 1);
    let envelope = EventEnvelope::from_json(facts[0].to_string().as_bytes()).expect("an envelope");
    let source = envelope
        .payload_as::<SocialSourceCaptured>()
        .expect("a contract fact")
        .source;
    let wire = serde_json::to_value(&source).expect("the source renders");
    assert_eq!(wire["acquisition"], "browser_extension");
    assert_eq!(wire["saved_authority"], "explicit_user_capture");
    assert_eq!(wire["captured_at"], at(1));
    assert_eq!(wire["completeness"], "complete");
    assert_eq!(wire["upstream_availability"], "available");
    assert_eq!(wire.get("warnings"), None);
    assert_eq!(
        wire.get("raw_blob"),
        None,
        "no provider answer is behind it"
    );
    archive.drop().await;
}

/// Knowledge ends the second operation with the analysis that exists.
#[tokio::test]
async fn the_same_text_again_carries_the_operation_that_waits() {
    let archive = Archive::new().await;
    archive.capture(1, Some("The words")).await;
    let second = archive.capture(2, Some("The words")).await;

    archive.assert_handed_over(second, "The words").await;
    let facts = archive.facts().await;
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[1].0, UPDATED);
    assert_eq!(
        facts[0].1["source"]["content_digest"], facts[1].1["source"]["content_digest"],
        "an equal digest is what saves the second model call"
    );
    let envelope =
        EventEnvelope::from_json(archive.queued(UPDATED).await[0].to_string().as_bytes())
            .expect("an envelope");
    // Knowledge orders a removal against a fact by the time in its identifier, which must not be
    // the time of the capture.
    let first = EventEnvelope::from_json(archive.queued(CAPTURED).await[0].to_string().as_bytes())
        .expect("an envelope");
    assert_ne!(first.event_id, envelope.event_id);
    for id in [first.event_id, envelope.event_id] {
        let (born, _) = id.0.get_timestamp().expect("a UUIDv7").to_unix();
        let now = Uuid::now_v7()
            .get_timestamp()
            .expect("a UUIDv7")
            .to_unix()
            .0;
        assert!(
            now - born < 60,
            "the identifier has the time of its recording"
        );
    }
    envelope
        .payload_as::<SocialSourceUpdated>()
        .expect("a contract fact");
    archive.drop().await;
}

#[tokio::test]
async fn another_text_is_a_new_revision_and_an_earlier_text_can_come_back() {
    let archive = Archive::new().await;
    for (second, text) in [(1, "One"), (2, "Two"), (3, "One")] {
        let operation = archive.capture(second, Some(text)).await;
        archive.assert_handed_over(operation, text).await;
    }
    let digests = archive
        .facts()
        .await
        .iter()
        .map(|(_, fact)| fact["source"]["content_digest"].clone())
        .collect::<Vec<_>>();
    assert_ne!(digests[0], digests[1]);
    assert_eq!(digests[0], digests[2]);
    archive.drop().await;
}

/// A phone that was offline delivers late. Its operation ends with what the archive shows now.
#[tokio::test]
async fn an_older_text_is_history() {
    let archive = Archive::new().await;
    archive.capture(5, Some("Newer")).await;
    let late = archive.capture(1, Some("Older")).await;

    archive.assert_handed_over(late, "Newer").await;
    assert_eq!(archive.last_fact().await["source"]["captured_at"], at(5));
    let kept: i64 = sqlx::query_scalar(
        "select count(*) from threads_archive.captures where post_text = 'Older'",
    )
    .fetch_one(archive.test.database.pool())
    .await
    .expect("the captures read");
    assert_eq!(kept, 1);
    archive.drop().await;
}

#[tokio::test]
async fn a_browser_clock_that_runs_ahead_hides_no_later_text() {
    let archive = Archive::new().await;
    archive
        .deliver(&archive.command_by(1, &ahead(1), Some("First")))
        .await;
    assert_eq!(archive.last_fact().await["source"]["captured_at"], ahead(1));
    let edited = archive.capture(2, Some("Edited")).await;

    archive.assert_handed_over(edited, "Edited").await;
    assert_eq!(archive.last_fact().await["source"]["captured_at"], at(2));
    assert_eq!(archive.listed_text().await.as_deref(), Some("Edited"));
    archive.drop().await;
}

/// The bus can deliver a command after a later one. The order in which Platform accepted them counts.
#[tokio::test]
async fn a_command_that_waited_in_the_bus_takes_no_text_back() {
    let archive = Archive::new().await;
    archive.capture(5, Some("Newer")).await;
    let late = archive.command_by(1, &ahead(1), Some("Older"));
    let late = archive.deliver(&late).await;

    archive.assert_handed_over(late, "Newer").await;
    assert_eq!(archive.last_fact().await["source"]["captured_at"], at(5));
    assert_eq!(archive.listed_text().await.as_deref(), Some("Newer"));
    archive.drop().await;
}

#[tokio::test]
async fn a_capture_without_a_text_keeps_the_known_one_and_gets_its_analysis() {
    let archive = Archive::new().await;
    let digest = {
        archive.capture(1, Some("Known")).await;
        archive.last_fact().await["source"]["content_digest"].clone()
    };
    let link = archive.send_link(2).await;
    let save = archive.capture(3, None).await;

    for operation in [link, save] {
        archive.assert_handed_over(operation, "Known").await;
    }
    let source = &archive.last_fact().await["source"];
    assert_eq!(source["content_digest"], digest);
    // The time belongs to the text, not to the link that came later.
    assert_eq!(source["captured_at"], at(1));
    let between = archive.capture(2, Some("Between")).await;
    archive.assert_handed_over(between, "Between").await;
    archive.drop().await;
}

#[tokio::test]
async fn a_capture_without_any_text_ends_at_once() {
    let archive = Archive::new().await;
    let link = archive.send_link(1).await;
    archive.assert_preserved(link).await;
    let source = archive.last_fact().await["source"].clone();
    assert_eq!(source["acquisition"], "sent_link");
    assert_eq!(source["completeness"], "partial");
    assert_eq!(
        source["warnings"][0]["code"],
        "social.source.text_not_available"
    );
    assert_eq!(
        source["upstream_availability"], "unavailable",
        "nobody saw the post"
    );

    // The same link again says nothing new.
    let again = archive.send_link(2).await;
    archive.assert_preserved(again).await;
    assert_eq!(archive.facts().await.len(), 1);

    // The extension found no text, for example in a post with only a picture. That proves no more.
    let seen = archive.capture(3, None).await;
    archive.assert_preserved(seen).await;
    let source = archive.last_fact().await["source"].clone();
    assert_eq!(source["acquisition"], "browser_extension");
    assert_eq!(source["upstream_availability"], "unavailable");

    // Its text can come later.
    let text = archive.capture(4, Some("At last")).await;
    archive.assert_handed_over(text, "At last").await;
    archive.drop().await;
}

#[tokio::test]
async fn white_space_is_no_text() {
    let archive = Archive::new().await;
    let blank = archive.capture(1, Some(" \n\t\u{a0}")).await;
    archive.assert_preserved(blank).await;
    archive.capture(2, Some("Words")).await;
    let blank = archive.capture(3, Some("  ")).await;
    archive.assert_handed_over(blank, "Words").await;
    archive.drop().await;
}

#[tokio::test]
async fn only_the_extension_may_carry_a_text() {
    let archive = Archive::new().await;
    let mut command = archive.command(1, Some("SMUGGLED"));
    command
        .payload
        .insert("acquisition".to_owned(), "sent_link".into());
    let operation = archive.deliver(&command).await;
    archive.assert_preserved(operation).await;
    assert!(!archive.everything().await.contains("SMUGGLED"));
    archive.drop().await;
}

/// Platform can send a key again when it no longer knows it. The stored capture answers.
#[tokio::test]
async fn a_second_command_with_the_same_key_gets_an_end_too() {
    let archive = Archive::new().await;
    for (second, text) in [(1, None), (2, Some("Stored"))] {
        let first = archive.command(second, text);
        archive.deliver(&first).await;
        let mut repeat = archive.command(9, Some("Not stored"));
        repeat.payload.insert(
            "idempotency_key".to_owned(),
            first.payload["idempotency_key"].clone(),
        );
        let operation = archive.deliver(&repeat).await;
        match text {
            Some(text) => archive.assert_handed_over(operation, text).await,
            None => archive.assert_preserved(operation).await,
        }
    }
    let captures: i64 = sqlx::query_scalar("select count(*) from threads_archive.captures")
        .fetch_one(archive.test.database.pool())
        .await
        .expect("the captures count");
    assert_eq!(captures, 2);
    assert!(!archive.everything().await.contains("Not stored"));
    archive.drop().await;
}

#[tokio::test]
async fn the_text_of_one_owner_never_reaches_another() {
    let mut archive = Archive::new().await;
    archive.capture(1, Some("PRIVATE WORDS")).await;
    let shared: String =
        sqlx::query_scalar("select string_agg(post::text, ' ') from threads_archive.posts post")
            .fetch_one(archive.test.database.pool())
            .await
            .expect("the shared posts read");
    assert!(!shared.contains("PRIVATE WORDS"));

    archive.owner = Uuid::now_v7();
    let operation = archive.send_link(2).await;
    let theirs = archive.last_fact().await;
    assert_eq!(theirs["source"].get("text"), None);
    assert_eq!(theirs.get("operation_id"), None);
    assert_eq!(archive.reports(operation).await[1].1, "capture_preserved");
    archive.drop().await;
}

#[tokio::test]
async fn the_deletion_of_the_last_capture_removes_the_text() {
    let archive = Archive::new().await;
    archive.capture(1, Some("SECRET WORDS")).await;
    archive.erase(1).await;
    assert!(!archive.everything().await.contains("SECRET WORDS"));
    assert_eq!(archive.queued(REMOVED).await.len(), 1);
    archive.drop().await;
}

/// The post stays, so Knowledge must forget the source and learn it again without that text.
#[tokio::test]
async fn the_deletion_of_one_capture_removes_only_its_text() {
    let archive = Archive::new().await;
    archive.capture(1, Some("Older words")).await;
    archive.capture(2, Some("SECRET WORDS")).await;
    archive.erase(2).await;

    assert!(!archive.everything().await.contains("SECRET WORDS"));
    let removals = archive.queued(REMOVED).await;
    assert_eq!(removals.len(), 1);
    let facts = archive.queued(CAPTURED).await;
    assert_eq!(facts.len(), 1, "the source starts again");
    assert_eq!(facts[0]["payload"]["source"]["text"], "Older words");
    let born = |event: &Value| {
        event["event_id"]
            .as_str()
            .and_then(|id| id.parse::<Uuid>().ok())
            .and_then(|id| id.get_timestamp())
            .map(|time| {
                let (seconds, nanos) = time.to_unix();
                seconds * 1_000 + u64::from(nanos) / 1_000_000
            })
            .expect("a UUIDv7")
    };
    let removed_at = removals[0]["payload"]["removed_at"]
        .as_str()
        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
        .expect("a time")
        .timestamp_millis();
    assert!(
        i64::try_from(born(&facts[0])).expect("a time") > removed_at,
        "Knowledge takes a fact of the same millisecond as removed"
    );

    // The post is still held, so a late command is accepted.
    let late = archive.capture(3, None).await;
    archive.assert_handed_over(late, "Older words").await;
    archive.drop().await;
}

/// While the bus is down, a deletion can meet a fact that still waits with an operation.
#[tokio::test]
async fn a_deletion_ends_the_operation_of_a_fact_that_was_not_sent() {
    let archive = Archive::new().await;
    let waiting = archive.capture(1, Some("Words")).await;
    archive.erase(1).await;
    let reports = archive.reports(waiting).await;
    let last = reports.last().expect("a report");
    assert_eq!(last.0, "failed");
    assert_eq!(
        reports.iter().filter(|report| report.0 == "failed").count(),
        1
    );

    // A fact that was sent is with Knowledge, which ends its operation.
    let mut later = archive.command(2, Some("Words"));
    later.issued_at = WireTimestamp::now(); // wall-clock: a command from after the removal above
    let sent = archive.deliver(&later).await;
    sqlx::query("update threads_archive.outbox set published_at = now()")
        .execute(archive.test.database.pool())
        .await
        .expect("the relay sent everything");
    archive.erase(2).await;
    assert!(
        archive
            .reports(sent)
            .await
            .iter()
            .all(|report| report.0 != "failed")
    );
    archive.drop().await;
}

#[test]
fn a_command_shows_no_text_in_its_debug_form() {
    use ratatoskr_threads_archive::browser_capture_command::BrowserCaptureCommand;
    let mut command = threads_command(Uuid::now_v7());
    command.payload.insert("text".to_owned(), json!("SECRET"));
    let parsed = BrowserCaptureCommand::parse(&command).expect("a command");
    assert_eq!(parsed.text(), Some("SECRET"));
    assert!(!format!("{parsed:?}").contains("SECRET"));
}

/// The library identity, the permalink and the author of the one post of the owner.
async fn listed(archive: &Archive) -> (Uuid, String, Option<String>) {
    let page = archive
        .test
        .database
        .posts_page(archive.owner, None, 10)
        .await
        .expect("the library reads");
    let [post] = &page.items[..] else {
        panic!("one post, not {}", page.items.len());
    };
    (
        post.facts.source_id,
        post.facts.permalink.clone(),
        post.facts.author.clone(),
    )
}

#[tokio::test]
async fn both_forms_of_an_address_are_one_post_and_the_full_one_stays() {
    const SHORT: &str = "https://www.threads.net/t/AbCd1";
    let archive = Archive::new().await;
    let link = |second, address: &str| {
        let mut command = archive.command(second, Some("Words"));
        command
            .payload
            .insert("original_permalink".to_owned(), address.into());
        command
    };

    archive
        .deliver(&link(1, "https://www.threads.com/t/AbCd1?xmt=a"))
        .await;
    let (source, permalink, author) = listed(&archive).await;
    assert_eq!((permalink.as_str(), author), (SHORT, None));
    assert_eq!(archive.last_fact().await["source"]["permalink"], SHORT);

    archive.deliver(&link(2, common::PERMALINK)).await;
    let named = (
        source,
        common::PERMALINK.to_owned(),
        Some("author".to_owned()),
    );
    assert_eq!(listed(&archive).await, named);
    let fact = archive.last_fact().await;
    assert_eq!(fact["source"]["permalink"], common::PERMALINK);
    assert_eq!(fact["source"]["social_source_id"], source.to_string());

    archive.deliver(&link(3, SHORT)).await;
    assert_eq!(listed(&archive).await, named);
    assert_eq!(
        archive.last_fact().await["source"]["permalink"],
        common::PERMALINK
    );
    archive.test.cleanup().await.expect("cleanup must drop");
}

#[tokio::test]
async fn an_address_that_another_owner_gave_does_not_reach_this_one() {
    let archive = Archive::new().await;
    let mut other = archive.command(1, None);
    other.tenant_id = Some(TenantRef::of_user(UserId(Uuid::now_v7())));
    archive.deliver(&other).await;

    let mut command = archive.command(2, None);
    command.payload.insert(
        "original_permalink".to_owned(),
        "https://www.threads.net/t/AbCd1".into(),
    );
    archive.deliver(&command).await;
    assert_eq!(
        archive.last_fact().await["source"]["permalink"],
        "https://www.threads.net/t/AbCd1"
    );
    archive.test.cleanup().await.expect("cleanup must drop");
}
