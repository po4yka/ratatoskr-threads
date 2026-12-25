//! The receipt and the import of a synthetic Data Export, and the facts that come of it.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "the disposable database and directory are the integration contract"
)]

mod common;

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use ratatoskr_identifiers::{TenantRef, UserId, WireTimestamp};
use ratatoskr_operation_contracts::OperationReported;
use ratatoskr_service_runtime::{Disposition, Incoming, Processor as _};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use ratatoskr_threads_archive::account_sync::PORTION;
use ratatoskr_threads_archive::browser_capture_inbox::BrowserCaptureHandler;
use ratatoskr_threads_archive::data_export::saved_posts::Refusal;
use ratatoskr_threads_archive::data_export::{DataExports, Delivery, ImportEnd, ReceiveError};
use ratatoskr_threads_archive::nats;
use ratatoskr_threads_archive::privacy_deletion::{DeletionRequest, DeletionStore, DeletionTarget};
use ratatoskr_threads_archive::raw_objects::RawObjectStore;
use ratatoskr_threads_archive::test_support::TestDatabase;
use ratatoskr_threads_archive::test_support::export_fixture::{SAVED, export, saved_post, zip};

const REPORTED: &str = "evt.platform.operation.reported.v1";
/// 2026-08-17T06:30:00Z.
const SAVED_AT: i64 = 1_786_948_200;
/// The post that the shared capture command names.
const CAPTURED_CODE: &str = "AbCd1";

struct Archive {
    test: TestDatabase,
    root: PathBuf,
    owner: Uuid,
    exports: DataExports,
}

impl Archive {
    async fn new() -> Self {
        let test = TestDatabase::create().await.expect("a test database");
        let root = std::env::temp_dir().join(format!("threads-data-export-{}", Uuid::now_v7()));
        Self {
            exports: DataExports::new(test.database.clone(), RawObjectStore::new(&root)),
            test,
            root,
            owner: Uuid::now_v7(),
        }
    }

    async fn end(self) {
        self.test.cleanup().await.expect("cleanup must drop");
        let _ = std::fs::remove_dir_all(self.root);
    }

    async fn receive_for(
        &self,
        owner: Uuid,
        operation_id: Uuid,
        archive: &[u8],
    ) -> Result<Uuid, ReceiveError> {
        let delivery = Delivery {
            owner,
            operation_id,
            sha256: Sha256::digest(archive).into(),
            byte_size: archive.len() as u64,
        };
        self.exports.receive(&delivery, &mut &*archive).await
    }

    /// Delivers an archive, and returns its operation and its data export.
    async fn receive(&self, archive: &[u8]) -> (Uuid, Uuid) {
        let operation = Uuid::now_v7();
        let run = self
            .receive_for(self.owner, operation, archive)
            .await
            .expect("the archive is received");
        (operation, run)
    }

    async fn import(&self) -> Option<ImportEnd> {
        self.exports.import_next().await.expect("the import runs")
    }

    /// Delivers and imports an export with `posts`.
    async fn import_posts(&self, posts: &[Value]) -> (Uuid, Uuid) {
        let received = self.receive(&export(posts).expect("an export")).await;
        let end = self.import().await.expect("an import");
        assert!(!matches!(end, ImportEnd::Failed(_)), "{end:?}");
        received
    }

    /// Publishes everything that waits, as if the hours went by.
    async fn publish_all(&self) {
        loop {
            self.sql("update threads_archive.export_runs set next_portion_at = now()")
                .await;
            if self
                .exports
                .publish_next()
                .await
                .expect("a portion")
                .is_none()
            {
                return;
            }
        }
    }

    async fn sql(&self, statement: &'static str) {
        sqlx::raw_sql(statement)
            .execute(self.test.database.pool())
            .await
            .expect("the statement runs");
    }

    async fn count(&self, query: &'static str) -> i64 {
        sqlx::query_scalar(query)
            .fetch_one(self.test.database.pool())
            .await
            .expect("the query runs")
    }

    /// The payload of every fact about a post, oldest first.
    async fn facts(&self) -> Vec<Value> {
        sqlx::query_scalar(
            "select payload -> 'payload' -> 'source' from threads_archive.outbox \
             where subject in ('evt.social.source.captured.v1', 'evt.social.source.updated.v1') \
             order by position",
        )
        .fetch_all(self.test.database.pool())
        .await
        .expect("the outbox reads")
    }

    async fn last_fact(&self) -> Value {
        self.facts().await.pop().expect("a fact")
    }

    /// The envelopes of the reports of an operation.
    async fn reports(&self, operation: Uuid) -> Vec<Value> {
        sqlx::query_scalar(
            "select payload from threads_archive.outbox \
             where subject = $1 and payload -> 'payload' ->> 'operation_id' = $2 order by position",
        )
        .bind(REPORTED)
        .bind(operation.to_string())
        .fetch_all(self.test.database.pool())
        .await
        .expect("the outbox reads")
    }

    /// The one report of an operation, checked against its contract.
    async fn report(&self, operation: Uuid) -> Value {
        let reports = self.reports(operation).await;
        let [report] = &reports[..] else {
            panic!("one report, not {reports:?}");
        };
        serde_json::from_value::<OperationReported>(report["payload"].clone())
            .expect("a report")
            .validate()
            .expect("a valid report");
        report.clone()
    }

    /// Delivers a capture of the post [`CAPTURED_CODE`] at a second after [`SAVED_AT`].
    async fn capture(&self, second: i64, text: Option<&str>) {
        self.capture_by(second, second, text).await;
    }

    /// The same, when the clock of the browser says `clock`.
    async fn capture_by(&self, second: i64, clock: i64, text: Option<&str>) {
        let mut command = common::threads_command(Uuid::now_v7());
        command.tenant_id = Some(TenantRef::of_user(UserId(self.owner)));
        command.issued_at = WireTimestamp::parse(&at(second)).expect("a wire time");
        command
            .payload
            .insert("captured_at".to_owned(), at(clock).into());
        if let Some(text) = text {
            command.payload.insert("text".to_owned(), text.into());
        }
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
    }

    /// The text that the read routes show for the one post of the owner.
    async fn shown_text(&self) -> Option<String> {
        let page = self
            .test
            .database
            .posts_page(self.owner, None, 10)
            .await
            .expect("the library reads");
        assert_eq!(page.items.len(), 1);
        page.items[0].excerpt.clone()
    }
}

/// An instant some seconds after [`SAVED_AT`].
fn at(second: i64) -> String {
    DateTime::<Utc>::from_timestamp(SAVED_AT + second, 0)
        .expect("an instant")
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

fn post(code: &str, text: &str, second: i64) -> Value {
    saved_post(code, "Caption", text, SAVED_AT + second)
}

#[tokio::test]
async fn an_import_stores_the_posts_and_ends_the_operation() {
    let archive = Archive::new().await;
    let (operation, run) = archive
        .receive(&export(&[post("Cx1", "One", 0), post("Cx2", "", 1)]).expect("an export"))
        .await;
    assert_eq!(archive.reports(operation).await, [] as [Value; 0]);

    assert_eq!(archive.import().await, Some(ImportEnd::Completed));
    assert_eq!(archive.import().await, None);

    let report = archive.report(operation).await;
    assert_eq!(report["producer"], "ratatoskr-threads");
    assert_eq!(report["tenant_id"], format!("user:{}", archive.owner));
    assert_eq!(report["correlation_id"], format!("operation:{operation}"));
    assert_eq!(report["aggregate_id"], format!("data_export:{run}"));
    assert_eq!(report.get("causation_id"), None);
    let payload = &report["payload"];
    assert_eq!(payload["status"], "succeeded");
    assert_eq!(payload["results"][0]["result_kind"], "social_export.import");
    assert_eq!(
        payload["results"][0]["target"],
        format!("data_export:{run}")
    );

    let page = archive
        .test
        .database
        .posts_page(archive.owner, None, 10)
        .await
        .expect("the library reads");
    let mut listed: Vec<_> = page
        .items
        .iter()
        .map(|post| {
            assert_eq!(post.facts.acquisition.method, "data_export");
            assert_eq!(post.facts.acquisition.saved_authority, "export_observation");
            assert_eq!(post.facts.acquisition.data_export_id, Some(run));
            (post.facts.permalink.as_str(), post.excerpt.as_deref())
        })
        .collect();
    listed.sort_unstable();
    assert_eq!(
        listed,
        [
            ("https://www.threads.net/t/Cx1", Some("One")),
            ("https://www.threads.net/t/Cx2", None),
        ]
    );
    let shown = archive
        .test
        .database
        .data_export(archive.owner, run)
        .await
        .expect("the export reads")
        .expect("the export is there");
    assert_eq!(shown.state, "completed");
    assert_eq!(shown.records.expect("the records").posts, 2);
    assert_eq!(
        archive
            .count("select count(*) from threads_archive.export_records where payload::text like '%One%'")
            .await,
        0,
        "the text is only in the library of its owner"
    );
    archive.end().await;
}

#[tokio::test]
async fn an_archive_that_differs_from_its_declaration_leaves_nothing() {
    let archive = Archive::new().await;
    let bytes = export(&[]).expect("an export");
    let declared = Delivery {
        owner: archive.owner,
        operation_id: Uuid::now_v7(),
        sha256: Sha256::digest(&bytes).into(),
        byte_size: bytes.len() as u64,
    };
    let longer = [&bytes[..], b"x"].concat();
    let mut changed = bytes.clone();
    changed[40] ^= 1;
    for sent in [&longer[..], &bytes[1..], &changed[..], b""] {
        let error = archive
            .exports
            .receive(&declared, &mut &*sent)
            .await
            .expect_err("the archive is refused");
        assert!(matches!(error, ReceiveError::Mismatch), "{error:?}");
    }
    assert_eq!(archive.import().await, None);
    let files: Vec<_> = ["tmp", "sha256"]
        .iter()
        .filter_map(|folder| std::fs::read_dir(archive.root.join(folder)).ok())
        .flatten()
        .collect();
    assert!(files.is_empty(), "{files:?}");
    archive.end().await;
}

#[tokio::test]
async fn every_operation_that_brings_an_archive_gets_one_end() {
    let archive = Archive::new().await;
    let bytes = export(&[post("Cx1", "One", 0)]).expect("an export");
    let (first, run) = archive.receive(&bytes).await;
    let (second, same) = archive.receive(&bytes).await;
    assert_eq!(run, same);
    // Edge repeats a delivery whose answer it did not get.
    let repeated = archive.receive_for(archive.owner, first, &bytes).await;
    assert_eq!(repeated.expect("a repetition"), run);

    assert_eq!(archive.import().await, Some(ImportEnd::Completed));
    let (third, same) = archive.receive(&bytes).await;
    assert_eq!(run, same);
    let repeated = archive.receive_for(archive.owner, first, &bytes).await;
    assert_eq!(repeated.expect("a repetition"), run);
    assert_eq!(archive.import().await, None, "the archive is read once");
    for operation in [first, second, third] {
        let report = archive.report(operation).await;
        assert_eq!(report["payload"]["status"], "succeeded");
        assert_eq!(
            report["payload"]["results"][0]["target"],
            format!("data_export:{run}")
        );
    }
    archive.end().await;
}

#[tokio::test]
async fn an_operation_brings_one_archive_of_one_owner() {
    let archive = Archive::new().await;
    let bytes = export(&[]).expect("an export");
    let (operation, run) = archive.receive(&bytes).await;
    let other = export(&[post("Cx1", "One", 0)]).expect("an export");
    for (owner, sent) in [(archive.owner, &other), (Uuid::now_v7(), &bytes)] {
        let error = archive
            .receive_for(owner, operation, sent)
            .await
            .expect_err("the operation is taken");
        assert!(matches!(error, ReceiveError::OperationTaken), "{error:?}");
    }
    let of_another_owner = archive
        .receive_for(Uuid::now_v7(), Uuid::now_v7(), &bytes)
        .await
        .expect("the same bytes of another owner");
    assert_ne!(of_another_owner, run);
    archive.end().await;
}

#[tokio::test]
async fn an_export_with_gaps_ends_with_a_warning() {
    let archive = Archive::new().await;
    let mut nameless = post("Cx9", "Lost", 0);
    nameless["label_values"][0] = json!({"label": "URL", "value": ""});
    let (operation, run) = archive
        .receive(
            &export(&[
                saved_post("Cx1", "Beschriftung", "Eins", SAVED_AT),
                nameless,
            ])
            .expect("an export"),
        )
        .await;
    assert_eq!(
        archive.import().await,
        Some(ImportEnd::CompletedWithWarnings)
    );
    let report = archive.report(operation).await;
    let payload = &report["payload"];
    assert_eq!(payload["status"], "partially_succeeded");
    let codes: Vec<_> = payload["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .map(|warning| warning["code"].as_str().expect("a code"))
        .collect();
    assert_eq!(
        codes,
        [
            "threads.data_export.post_not_identified",
            "threads.data_export.text_not_found"
        ]
    );
    assert_eq!(
        payload["results"][0]["target"],
        format!("data_export:{run}")
    );
    let shown = archive
        .test
        .database
        .data_export(archive.owner, run)
        .await
        .expect("the export reads")
        .expect("the export is there");
    assert_eq!(shown.state, "completed_with_warnings");
    assert_eq!(
        shown.completeness.expect("a report").warnings,
        ["post_not_identified", "text_not_found"]
    );
    let kinds: Vec<String> = sqlx::query_scalar(
        "select record_kind from threads_archive.export_records order by record_kind",
    )
    .fetch_all(archive.test.database.pool())
    .await
    .expect("the records read");
    assert_eq!(kinds, ["normalized", "unknown_record", "warning"]);
    archive.end().await;
}

#[tokio::test]
async fn an_export_that_gives_nothing_tells_the_user_what_to_do() {
    let archive = Archive::new().await;
    let html = zip(&[("threads/saved_threads.html", b"<html>")]).expect("an archive");
    let part = zip(&[("media/a.jpg", b"x")]).expect("an archive");
    let broken = zip(&[(SAVED, b"{")]).expect("an archive");
    for (bytes, refusal, code, advice) in [
        (html, Refusal::HtmlFormat, "html_format", "JSON"),
        (part, Refusal::NoSavedPosts, "no_saved_posts", "Saved"),
        (broken, Refusal::UnknownForm, "unknown_form", "update"),
        (
            b"no archive".to_vec(),
            Refusal::DamagedArchive,
            "damaged_archive",
            "again",
        ),
    ] {
        let (operation, run) = archive.receive(&bytes).await;
        assert_eq!(archive.import().await, Some(ImportEnd::Failed(refusal)));
        let (again, _) = archive.receive(&bytes).await;
        assert_eq!(archive.import().await, None, "the same bytes end the same");
        for operation in [operation, again] {
            let report = archive.report(operation).await;
            let payload = &report["payload"];
            assert_eq!(payload["status"], "failed");
            assert_eq!(
                payload["error"]["code"],
                format!("threads.data_export.{code}")
            );
            assert_eq!(payload["error"]["retryable"], false);
            let message = payload["error"]["message"].as_str().expect("a message");
            assert!(message.contains(advice), "{message}");
        }
        let shown = archive
            .test
            .database
            .data_export(archive.owner, run)
            .await
            .expect("the export reads")
            .expect("the export is there");
        assert_eq!(
            (shown.state.as_str(), shown.failure),
            ("failed", Some(code.to_owned()))
        );
    }
    assert_eq!(
        archive
            .count("select count(*) from threads_archive.library_posts")
            .await,
        0
    );
    archive.end().await;
}

#[tokio::test]
async fn a_lost_archive_ends_the_import_and_the_same_file_starts_it_again() {
    let archive = Archive::new().await;
    let bytes = export(&[post("Cx1", "One", 0)]).expect("an export");
    let (lost, run) = archive.receive(&bytes).await;
    let stored = std::fs::read_dir(archive.root.join("sha256"))
        .expect("the directory")
        .next()
        .expect("the archive")
        .expect("the archive")
        .path();
    std::fs::write(&stored, b"other bytes").expect("the archive is damaged");
    let failed = Some(ImportEnd::Failed(Refusal::ArchiveLost));
    assert_eq!(archive.import().await, failed);
    assert_eq!(archive.report(lost).await["payload"]["status"], "failed");

    let (operation, same) = archive.receive(&bytes).await;
    assert_eq!(run, same);
    std::fs::remove_file(&stored).expect("the archive is removed");
    assert_eq!(archive.import().await, failed);
    assert_eq!(
        archive.report(operation).await["payload"]["status"],
        "failed"
    );

    let (operation, _) = archive.receive(&bytes).await;
    assert_eq!(archive.import().await, Some(ImportEnd::Completed));
    assert_eq!(
        archive.report(operation).await["payload"]["status"],
        "succeeded"
    );
    archive.end().await;
}

#[tokio::test]
async fn an_archive_that_an_older_parser_read_is_read_again() {
    let archive = Archive::new().await;
    let bytes = export(&[post("Cx1", "One", 0)]).expect("an export");
    let (_, run) = archive.receive(&bytes).await;
    archive.import().await;
    archive
        .sql("update threads_archive.export_runs set parser_version = 'older'")
        .await;
    let (operation, same) = archive.receive(&bytes).await;
    assert_eq!(run, same);
    assert_eq!(archive.reports(operation).await, [] as [Value; 0]);
    assert_eq!(archive.import().await, Some(ImportEnd::Completed));
    archive.report(operation).await;
    assert_eq!(
        archive
            .count("select count(*) from threads_archive.export_records")
            .await,
        1
    );
    archive.end().await;
}

#[tokio::test]
async fn the_facts_go_in_portions_with_the_last_saved_first() {
    let archive = Archive::new().await;
    let posts: Vec<Value> = (0..25)
        .map(|n| post(&format!("Cx{n}"), &format!("Text {n}"), n))
        .collect();
    archive.import_posts(&posts).await;
    assert_eq!(archive.facts().await, [] as [Value; 0]);

    let portion = usize::from(PORTION);
    let next = async || archive.exports.publish_next().await.expect("a portion");
    assert_eq!(next().await, Some(portion));
    assert_eq!(next().await, None, "the next portion waits for an hour");
    // A second export of the same owner waits for the same hour.
    archive.import_posts(&[post("New1", "New", 100)]).await;
    assert_eq!(next().await, None);

    let facts = archive.facts().await;
    assert_eq!(facts.len(), portion);
    assert_eq!(facts[0]["text"], "Text 24");
    assert_eq!(facts[0]["external_post_id"], "Cx24");
    assert_eq!(facts[0]["permalink"], "https://www.threads.net/t/Cx24");
    assert_eq!(facts[0]["acquisition"], "data_export");
    assert_eq!(facts[0]["saved_authority"], "export_observation");
    assert_eq!(facts[0]["upstream_availability"], "available");
    assert_eq!(facts[0]["raw_blob"]["media_type"], "application/zip");
    assert_eq!(
        facts[0]["captured_at"],
        at(24),
        "the time of the last save is the time of the export"
    );

    archive.publish_all().await;
    let facts = archive.facts().await;
    assert_eq!(facts.len(), 26);
    assert_eq!(facts[portion]["text"], "New");
    // Another export that says nothing new costs nothing.
    let mut same = posts.clone();
    same.pop();
    archive.import_posts(&same).await;
    archive
        .sql("update threads_archive.export_runs set next_portion_at = now()")
        .await;
    assert_eq!(next().await, None);
    archive.end().await;
}

#[tokio::test]
async fn the_newer_of_two_texts_wins() {
    let archive = Archive::new().await;
    archive.capture(10, Some("Shown at 10")).await;

    archive
        .import_posts(&[post(CAPTURED_CODE, "Exported at 5", 5)])
        .await;
    archive.publish_all().await;
    assert_eq!(archive.shown_text().await.as_deref(), Some("Shown at 10"));
    assert_eq!(archive.last_fact().await["text"], "Shown at 10");

    archive
        .import_posts(&[post(CAPTURED_CODE, "Exported at 20", 20)])
        .await;
    archive.publish_all().await;
    assert_eq!(
        archive.shown_text().await.as_deref(),
        Some("Exported at 20")
    );
    let fact = archive.last_fact().await;
    assert_eq!(fact["text"], "Exported at 20");
    assert_eq!(fact["captured_at"], at(20));

    // An older export that comes later changes nothing.
    archive
        .import_posts(&[post(CAPTURED_CODE, "Exported at 15", 15)])
        .await;
    archive.publish_all().await;
    assert_eq!(archive.last_fact().await["text"], "Exported at 20");

    // A newer one without the text does not remove it either.
    archive.import_posts(&[post(CAPTURED_CODE, "", 30)]).await;
    archive.publish_all().await;
    assert_eq!(archive.last_fact().await["text"], "Exported at 20");

    archive.capture(40, Some("Shown at 40")).await;
    assert_eq!(archive.shown_text().await.as_deref(), Some("Shown at 40"));
    let fact = archive.last_fact().await;
    assert_eq!(fact["text"], "Shown at 40");
    assert_eq!(fact["acquisition"], "browser_extension");
    archive.end().await;
}

#[tokio::test]
async fn a_browser_clock_that_runs_ahead_does_not_hide_a_newer_export() {
    let archive = Archive::new().await;
    archive
        .capture_by(10, 10 + 86_400, Some("Shown at 10"))
        .await;
    archive
        .import_posts(&[post(CAPTURED_CODE, "Exported at 20", 20)])
        .await;
    archive.publish_all().await;
    let fact = archive.last_fact().await;
    assert_eq!(fact["text"], "Exported at 20");
    assert_eq!(fact["captured_at"], at(20));
    assert_eq!(
        archive.shown_text().await.as_deref(),
        Some("Exported at 20")
    );
    archive.end().await;
}

/// Knowledge orders the facts by their identifiers, so the time only says when the text was seen.
#[tokio::test]
async fn a_fact_has_the_time_of_the_evidence_that_it_shows() {
    let archive = Archive::new().await;
    archive.capture(50, None).await;
    assert_eq!(archive.last_fact().await["captured_at"], at(50));
    archive
        .import_posts(&[post(CAPTURED_CODE, "Exported at 5", 5)])
        .await;
    archive.publish_all().await;
    let fact = archive.last_fact().await;
    assert_eq!(fact["text"], "Exported at 5");
    assert_eq!(fact["captured_at"], at(5));
    assert_eq!(fact["permalink"], common::PERMALINK);
    archive.end().await;
}

#[tokio::test]
async fn a_text_of_the_official_api_stays() {
    let archive = Archive::new().await;
    archive.import_posts(&[post("Own1", "Exported", 5)]).await;
    archive
        .sql(
            "insert into threads_archive.accounts (account_id, user_ref, provider_account_id, \
             username, connection_status, scopes, connected_at) \
             select gen_random_uuid(), user_ref, '1', 'author', 'connected', '', now() \
             from threads_archive.library_posts; \
             update threads_archive.library_posts set official_text = 'Official', \
             official_at = '2026-01-01Z', account_id = (select account_id from threads_archive.accounts)",
        )
        .await;
    archive.publish_all().await;
    assert_eq!(archive.shown_text().await.as_deref(), Some("Official"));
    assert_eq!(archive.last_fact().await["text"], "Official");

    // The end of the connection leaves the post of the export, also one that still waits.
    archive.import_posts(&[post("Own1", "Newer", 9)]).await;
    let account: Uuid = sqlx::query_scalar("select account_id from threads_archive.accounts")
        .fetch_one(archive.test.database.pool())
        .await
        .expect("the account");
    DeletionStore::new(&archive.test.database)
        .apply(DeletionRequest {
            operation_id: Uuid::now_v7(),
            user_ref: archive.owner,
            target: DeletionTarget::Connection(account),
        })
        .await
        .expect("the connection ends");
    assert_eq!(archive.shown_text().await.as_deref(), Some("Newer"));
    assert_eq!(
        archive
            .count("select count(*) from threads_archive.library_posts where publish_due")
            .await,
        1
    );
    archive.end().await;
}

#[tokio::test]
async fn a_link_without_a_text_proves_no_availability() {
    let archive = Archive::new().await;
    archive.import_posts(&[post("Cx1", "", 0)]).await;
    archive.publish_all().await;
    let fact = archive.last_fact().await;
    assert_eq!(fact.get("text"), None);
    assert_eq!(fact["upstream_availability"], "unavailable");
    assert_eq!(fact["acquisition"], "data_export");
    archive.end().await;
}

#[tokio::test]
async fn an_export_is_never_newer_than_its_receipt() {
    let archive = Archive::new().await;
    let received = async || {
        sqlx::query_scalar::<_, DateTime<Utc>>(
            "select max(started_at) from threads_archive.export_runs",
        )
        .fetch_one(archive.test.database.pool())
        .await
        .expect("the receipt")
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
    };
    // The year 2100, and a record without a time.
    for (code, saved_at) in [("Cx1", 4_102_444_800), ("Cx2", 0)] {
        archive
            .import_posts(&[saved_post(code, "Caption", "Words", saved_at)])
            .await;
        archive.publish_all().await;
        assert_eq!(archive.last_fact().await["captured_at"], received().await);
    }
    archive.end().await;
}
