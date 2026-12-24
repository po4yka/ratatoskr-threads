//! The read routes that Edge proxies under `/v1/threads`.
//!
//! The examples in `docs/examples/read-routes/` are compared with what the real handlers answer.
//! Set `THREADS_ARCHIVE_UPDATE_EXAMPLES=1` to write them again after a deliberate change.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "the disposable database and the in-process router are the integration contract"
)]

use std::collections::BTreeSet;
use std::io::{Cursor, Write as _};
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use http_body_util::BodyExt as _;
use ratatoskr_error_contracts::ErrorEnvelope;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

use ratatoskr_threads_archive::Database;
use ratatoskr_threads_archive::browser_capture_command::{BrowserCaptureCommand, Intake};
use ratatoskr_threads_archive::browser_capture_inbox::accept;
use ratatoskr_threads_archive::capture::{CaptureStore, UnavailabilityObservation};
use ratatoskr_threads_archive::data_export::{DataExportStore, ExportReceipt, ReceiptOutcome};
use ratatoskr_threads_archive::permalink::CanonicalizedUrl;
use ratatoskr_threads_archive::privacy_deletion::{DeletionRequest, DeletionStore, DeletionTarget};
use ratatoskr_threads_archive::public_resolution::{
    PublicResolutionStore, RawObjectStore, parse_observation,
};
use ratatoskr_threads_archive::test_support::TestDatabase;
use ratatoskr_threads_archive_service::product_router;

const OWNER: Uuid = Uuid::from_u128(0x018f_1a2b_3c4d_7e6f_8a9b_0c1d_2e3f_4a5b);
const OTHER: Uuid = Uuid::from_u128(0x018f_1a2b_3c4d_7e6f_8a9b_0c1d_2e3f_4a6c);
/// 2026-08-17T06:30:00Z.
const CAPTURED_AT: i64 = 1_786_948_200;
const EXAMPLE_RUN_ID: &str = "01991000-0000-7000-8000-0000000000e1";

fn at(offset_seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(CAPTURED_AT + offset_seconds, 0).expect("a valid instant")
}

fn link(code: &str) -> String {
    format!("https://www.threads.net/@author/post/{code}")
}

/// One archive with its own database and raw store.
struct Archive {
    test: TestDatabase,
    raw_root: PathBuf,
}

impl Archive {
    async fn new() -> Self {
        Self {
            test: TestDatabase::create().await.expect("a fresh test database"),
            raw_root: std::env::temp_dir().join(format!("threads-read-routes-{}", Uuid::now_v7())),
        }
    }

    fn database(&self) -> &Database {
        &self.test.database
    }

    fn raw(&self) -> RawObjectStore {
        RawObjectStore::new(&self.raw_root)
    }

    /// Delivers the command that Platform sends for a browser capture.
    async fn capture(&self, owner: Uuid, code: &str, offset_seconds: i64) -> Uuid {
        let operation = Uuid::now_v7();
        let command = json!({
            "command_id": Uuid::now_v7(),
            "command_type": "social.capture.requested.v1",
            "issued_at": "2026-08-17T06:30:00Z",
            "producer": "ratatoskr-platform",
            "aggregate_id": format!("operation:{operation}"),
            "correlation_id": format!("operation:{operation}"),
            "tenant_id": format!("user:{owner}"),
            "schema_version": 1,
            "payload": {
                "operation_id": operation,
                "idempotency_key": {
                    "algorithm": "sha256", "hex": operation.simple().to_string().repeat(2)},
                "original_permalink": link(code),
                "captured_at": at(offset_seconds).to_rfc3339_opts(SecondsFormat::Secs, true),
                "provider": "threads",
                "acquisition": "browser_extension",
                "saved_authority": "explicit_user_capture",
            },
        });
        let command = match BrowserCaptureCommand::intake(command.to_string().as_bytes()) {
            Intake::Accepted(command) => command,
            other => panic!("the synthetic command is refused: {other:?}"),
        };
        let mut transaction = self
            .database()
            .pool()
            .begin()
            .await
            .expect("a transaction begins");
        let capture_id = accept(&mut transaction, &command)
            .await
            .expect("the capture is accepted");
        transaction.commit().await.expect("the capture commits");
        capture_id
    }

    async fn resolve(&self, capture_id: Uuid, code: &str) {
        let body = json!({
            "provider_name": "Threads",
            "url": link(code),
            "html": "<blockquote>Words of the embed</blockquote>",
        })
        .to_string();
        let requested =
            CanonicalizedUrl::try_from(link(code).as_str()).expect("a supported permalink");
        let post = parse_observation(requested.permalink(), &body).expect("a valid answer");
        PublicResolutionStore::new(self.database(), self.raw())
            .record(capture_id, &post, body.as_bytes())
            .await
            .expect("the capture resolves");
    }

    async fn gone(&self, capture_id: Uuid) {
        let deleted =
            UnavailabilityObservation::deleted("provider-gone".to_owned()).expect("valid");
        CaptureStore::new(self.database())
            .record_observation(capture_id, &deleted)
            .await
            .expect("the deletion is recorded");
    }

    async fn receive(&self, owner: Uuid, archive: &[u8]) -> ExportReceipt {
        match DataExportStore::new(self.database(), self.raw())
            .receive(owner, archive)
            .await
            .expect("the archive is received")
        {
            ReceiptOutcome::Created(receipt) => receipt,
            ReceiptOutcome::Replayed(_) => panic!("the archive is not new"),
        }
    }

    async fn import(&self, owner: Uuid, archive: &[u8]) -> Uuid {
        let receipt = self.receive(owner, archive).await;
        DataExportStore::new(self.database(), self.raw())
            .import(&receipt)
            .await
            .expect("the archive imports");
        receipt.run_id
    }

    async fn drop(self) {
        self.test.cleanup().await.expect("cleanup must drop");
        let _ = std::fs::remove_dir_all(&self.raw_root);
    }
}

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("an entry starts");
        writer.write_all(bytes).expect("an entry writes");
    }
    writer.finish().expect("the archive ends").into_inner()
}

/// A Data Export with one post for each `(code, text)`, and the given relations.
fn export(posts: &[(&str, Option<&str>)], relations: &Value) -> Vec<u8> {
    let posts = posts
        .iter()
        .map(|(code, text)| json!({"id": code, "permalink": link(code), "text": text}))
        .collect::<Vec<_>>();
    let manifest =
        json!({"version": "threads-export-v1", "posts": posts, "relations": relations}).to_string();
    zip(&[
        ("threads_export.json", manifest.as_bytes()),
        ("messages.json", b"{}"),
    ])
}

async fn send(database: &Database, request: Request<Body>) -> (StatusCode, Value) {
    let response = product_router(database.clone())
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .map(|value| value.to_str().expect("ascii").to_owned())
            .as_deref(),
        Some("no-store"),
        "every answer below the prefix is no-store"
    );
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("a readable body")
        .to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

async fn get_as(database: &Database, owner: Uuid, path: &str) -> (StatusCode, Value) {
    let request = Request::get(format!("/v1/threads{path}"))
        .header("x-ratatoskr-user-id", owner.to_string())
        .body(Body::empty())
        .expect("the request builds");
    send(database, request).await
}

/// The one listed post whose permalink ends with `code`, read from both routes.
async fn post_of(database: &Database, owner: Uuid, code: &str) -> (Value, Value) {
    let (status, page) = get_as(database, owner, "/posts?limit=100").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let listed = page["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|item| item["permalink"] == link(code))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(listed.len(), 1, "{code} is one item: {page}");
    let source_id = listed[0]["source_id"].as_str().expect("an id").to_owned();
    let (status, post) = get_as(database, owner, &format!("/posts/{source_id}")).await;
    assert_eq!(status, StatusCode::OK, "{post}");
    (listed[0].clone(), post)
}

/// Asserts a contract error envelope and returns its code.
fn code_of(body: &Value) -> String {
    let envelope: ErrorEnvelope =
        serde_json::from_value(body.clone()).expect("the refusal is a contract envelope");
    assert!(
        envelope.extensions.is_empty(),
        "no uncontracted member: {body}"
    );
    envelope.code.to_string()
}

async fn walk(database: &Database, list: &str, key: &str, limit: usize) -> Vec<String> {
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let suffix = cursor.map_or_else(String::new, |cursor| format!("&cursor={cursor}"));
        let (status, page) =
            get_as(database, OWNER, &format!("/{list}?limit={limit}{suffix}")).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let items = page.get("items").and_then(Value::as_array).expect("items");
        assert!(items.len() <= limit);
        seen.extend(
            items
                .iter()
                .map(|item| item[key].as_str().expect("an id").to_owned()),
        );
        match page.get("next_cursor").and_then(Value::as_str) {
            Some(next) => cursor = Some(next.to_owned()),
            None => return seen,
        }
    }
}

/// The newest published snapshot of each source of `owner`.
async fn published(database: &Database, owner: Uuid) -> Vec<Value> {
    sqlx::query_scalar(
        "select distinct on (aggregate) source from ( \
           select payload ->> 'aggregate_id' as aggregate, payload #> '{payload,source}' as source, \
                  position from threads_archive.outbox \
           where subject like 'evt.social.source.%' and payload ->> 'tenant_id' = $1) fact \
         where source is not null order by aggregate, position desc",
    )
    .bind(format!("user:{owner}"))
    .fetch_all(database.pool())
    .await
    .expect("the outbox reads")
}

#[tokio::test]
async fn posts_come_newest_first_with_their_own_provenance() {
    let archive = Archive::new().await;
    let database = archive.database();
    let resolved = archive.capture(OWNER, "Resolved1", 100).await;
    archive.resolve(resolved, "Resolved1").await;
    let gone = archive.capture(OWNER, "Gone1", 300).await;
    archive.gone(gone).await;
    archive.capture(OWNER, "Pending1", 400).await;
    let run_id = archive
        .import(
            OWNER,
            &export(&[("Imported1", Some("My <b>own</b> words"))], &json!([])),
        )
        .await;

    let (status, page) = get_as(database, OWNER, "/posts").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["next_cursor"], Value::Null);
    let items = page["items"].as_array().expect("items");
    let links = items
        .iter()
        .map(|item| item["permalink"].as_str().expect("a permalink"))
        .collect::<Vec<_>>();
    let order = items
        .iter()
        .map(|item| item["collected_at"].as_str().expect("a time"))
        .collect::<Vec<_>>();
    assert!(order.is_sorted_by(|left, right| left >= right), "{order:?}");
    assert_eq!(
        links.iter().copied().collect::<BTreeSet<_>>(),
        ["Resolved1", "Gone1", "Pending1", "Imported1"]
            .map(link)
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
    );

    let (pending, _) = post_of(database, OWNER, "Pending1").await;
    assert_eq!(
        pending["availability"],
        json!({"state": "unknown", "observed_at": null})
    );
    let (gone, _) = post_of(database, OWNER, "Gone1").await;
    assert_eq!(gone["availability"]["state"], "deleted");
    let (resolved, post) = post_of(database, OWNER, "Resolved1").await;
    assert_eq!(resolved["availability"]["state"], "available");
    assert_eq!(resolved["author"], "author");
    assert_eq!(resolved["collected_at"], "2026-08-17T06:31:40Z");
    assert_eq!(
        resolved["acquisition"],
        json!({"method": "browser_extension", "saved_authority": "explicit_user_capture",
               "data_export_id": null})
    );
    assert_eq!(resolved["excerpt"], Value::Null);
    assert_eq!(post["text"], Value::Null, "the embed HTML is no text");
    assert_eq!(post["relations"], json!([]));
    assert_eq!(post["media"], json!([]));
    let (imported, post) = post_of(database, OWNER, "Imported1").await;
    assert_eq!(imported["excerpt"], "My <b>own</b> words");
    assert_eq!(post["text"], "My <b>own</b> words");
    assert_eq!(imported["availability"]["state"], "unknown");
    assert_eq!(
        imported["acquisition"],
        json!({"method": "data_export", "saved_authority": "export_observation",
               "data_export_id": run_id})
    );
    for forbidden in ["Words of the embed", "blob", "sha256", "provider-gone"] {
        assert!(!page.to_string().contains(forbidden), "{forbidden}: {page}");
    }
    archive.drop().await;
}

/// A post is one source for its owner, whichever way it came in and in whichever order.
#[tokio::test]
async fn a_captured_and_imported_post_is_one_item_with_the_id_of_its_facts() {
    let archive = Archive::new().await;
    let database = archive.database();
    let first = archive.capture(OWNER, "Both1", 0).await;
    archive.resolve(first, "Both1").await;
    let run_id = archive
        .import(
            OWNER,
            &export(
                &[("Both1", Some("one")), ("Both2", Some("two"))],
                &json!([{"from": "Both1", "kind": "reply", "to": "Parent1"}]),
            ),
        )
        .await;
    let second = archive.capture(OWNER, "Both2", 50).await;
    archive.resolve(second, "Both2").await;

    let facts = published(database, OWNER).await;
    assert_eq!(facts.len(), 2);
    for (code, text) in [("Both1", "one"), ("Both2", "two")] {
        let (listed, post) = post_of(database, OWNER, code).await;
        assert_eq!(post["text"], text);
        assert_eq!(listed["availability"]["state"], "available");
        assert_eq!(
            listed["acquisition"],
            json!({"method": "browser_extension", "saved_authority": "explicit_user_capture",
                   "data_export_id": run_id})
        );
        let fact = facts
            .iter()
            .find(|fact| fact["social_source_id"] == listed["source_id"])
            .expect("the listed id is the published one");
        assert_eq!(fact["text"], text, "a later capture keeps the export text");
        assert_eq!(fact["completeness"], "complete");
        let relations = fact.get("relations").cloned().unwrap_or_else(|| json!([]));
        assert_eq!(post["relations"], relations);
    }
    let (_, post) = post_of(database, OWNER, "Both1").await;
    assert_eq!(
        post["relations"],
        json!([{"relation_kind": "reply", "target_post_id": "Parent1"}])
    );
    archive.drop().await;
}

/// The posts table is shared. What one owner's export says must not reach another owner.
#[tokio::test]
async fn an_export_of_another_user_adds_nothing_to_a_capture() {
    let archive = Archive::new().await;
    let database = archive.database();
    archive
        .import(
            OTHER,
            &export(
                &[("Shared1", Some("words from the export of another user"))],
                &json!([{"from": "Shared1", "kind": "reply", "to": "Parent1"}]),
            ),
        )
        .await;
    let capture = archive.capture(OWNER, "Shared1", 0).await;
    archive.gone(capture).await;
    archive.resolve(capture, "Shared1").await;
    archive
        .import(
            OTHER,
            &export(&[("Shared1", Some("newer words"))], &json!([])),
        )
        .await;
    archive.gone(capture).await;

    let (_, post) = post_of(database, OWNER, "Shared1").await;
    assert_eq!(post["text"], Value::Null);
    assert_eq!(post["relations"], json!([]));
    assert_eq!(post["acquisition"]["data_export_id"], Value::Null);
    let facts = published(database, OWNER).await;
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].get("text"), None);
    assert_eq!(facts[0].get("relations"), None);
    assert_eq!(
        facts[0]["raw_blob"]["media_type"], "application/json",
        "the evidence of a capture is never the archive of another user"
    );
    let (_, theirs) = post_of(database, OTHER, "Shared1").await;
    assert_eq!(theirs["text"], "newer words");
    assert_eq!(theirs["availability"]["state"], "unknown");
    archive.drop().await;
}

#[tokio::test]
async fn a_long_text_is_cut_in_the_list_and_whole_in_the_post() {
    let archive = Archive::new().await;
    let text = "ж".repeat(1_000);
    archive
        .import(OWNER, &export(&[("Long1", Some(&text))], &json!([])))
        .await;
    let (listed, post) = post_of(archive.database(), OWNER, "Long1").await;
    let excerpt = listed["excerpt"].as_str().expect("an excerpt");
    assert_eq!(excerpt.chars().count(), 280);
    assert!(listed.get("text").is_none());
    assert_eq!(post["text"], text);
    assert!(post.get("excerpt").is_none());
    archive.drop().await;
}

#[tokio::test]
async fn an_empty_export_text_is_absent() {
    let archive = Archive::new().await;
    archive
        .import(
            OWNER,
            &export(&[("Empty1", Some("")), ("None1", None)], &json!([])),
        )
        .await;
    for code in ["Empty1", "None1"] {
        let (listed, post) = post_of(archive.database(), OWNER, code).await;
        assert_eq!(listed["excerpt"], Value::Null);
        assert_eq!(post["text"], Value::Null);
    }
    archive.drop().await;
}

#[tokio::test]
async fn a_walk_visits_each_post_once_while_an_import_writes() {
    let archive = Archive::new().await;
    let database = archive.database();
    // One import gives its posts one instant, so only the second half of the key separates them.
    let codes = |prefix: &str, count: usize| {
        (0..count)
            .map(|index| format!("{prefix}{index}"))
            .collect::<Vec<_>>()
    };
    let posts = |codes: &[String]| {
        let posts = codes
            .iter()
            .map(|code| (code.as_str(), None))
            .collect::<Vec<_>>();
        export(&posts, &json!([]))
    };
    let mut known = codes("First", 7);
    archive.import(OWNER, &posts(&known)).await;
    let before = walk(database, "posts", "source_id", 100).await;
    assert_eq!(before.len(), 7);

    let (_, first) = get_as(database, OWNER, "/posts?limit=3").await;
    let mut cursor = first["next_cursor"].as_str().map(str::to_owned);
    let mut seen = first["items"].as_array().expect("items").clone();
    // The second import repeats every known post and adds new ones.
    known.extend(codes("Second", 5));
    archive.import(OWNER, &posts(&known)).await;
    while let Some(next) = cursor {
        let (_, page) = get_as(database, OWNER, &format!("/posts?limit=3&cursor={next}")).await;
        seen.extend(page["items"].as_array().expect("items").clone());
        cursor = page["next_cursor"].as_str().map(str::to_owned);
    }
    let seen = seen
        .iter()
        .map(|item| item["source_id"].as_str().expect("an id").to_owned())
        .collect::<Vec<_>>();
    let unique = seen.iter().cloned().collect::<BTreeSet<_>>();
    assert_eq!(seen.len(), unique.len(), "no post comes twice");
    assert!(before.iter().all(|id| unique.contains(id)), "none is lost");
    assert_eq!(walk(database, "posts", "source_id", 5).await.len(), 12);
    archive.drop().await;
}

#[tokio::test]
async fn a_full_page_without_a_next_row_ends_the_walk() {
    let archive = Archive::new().await;
    let database = archive.database();
    for index in 0..4 {
        archive.capture(OWNER, &format!("Even{index}"), index).await;
    }
    let (_, first) = get_as(database, OWNER, "/posts?limit=2").await;
    assert_eq!(first["items"][0]["permalink"], link("Even3"));
    let cursor = first["next_cursor"].as_str().expect("a second page");
    let (_, last) = get_as(database, OWNER, &format!("/posts?limit=2&cursor={cursor}")).await;
    assert_eq!(last["items"].as_array().map(Vec::len), Some(2));
    assert_eq!(last["next_cursor"], Value::Null);
    archive.drop().await;
}

#[tokio::test]
async fn data_exports_show_their_counts_and_their_completeness() {
    let archive = Archive::new().await;
    let database = archive.database();
    for code in ["Shared1", "OnlyHere1"] {
        let capture = archive.capture(OWNER, code, 0).await;
        archive.resolve(capture, code).await;
    }
    archive.capture(OWNER, "Pending1", 0).await;
    let done = archive
        .import(
            OWNER,
            &export(&[("Shared1", None), ("OnlyThere1", None)], &json!([])),
        )
        .await;
    let waiting = archive.receive(OWNER, &[1, 2, 3]).await;

    assert_eq!(
        walk(database, "data-exports", "data_export_id", 1).await,
        [waiting.run_id.to_string(), done.to_string()]
    );
    let (status, export) = get_as(database, OWNER, &format!("/data-exports/{done}")).await;
    assert_eq!(status, StatusCode::OK, "{export}");
    assert_eq!(export["state"], "completed_with_warnings");
    assert_eq!(export["failure"], Value::Null);
    assert_eq!(export["records"], json!({"posts": 2, "processed": 3}));
    let completeness = &export["completeness"];
    assert_eq!(completeness["matched"], 1);
    assert_eq!(completeness["export_only"], 1);
    assert_eq!(completeness["capture_only"], 1);
    assert_eq!(completeness["not_comparable"], 1);
    assert_eq!(
        completeness["warnings"],
        json!(["unknown_export_sections_preserved"])
    );
    assert!(
        completeness["disclaimer"]
            .as_str()
            .is_some_and(|text| text.contains("does not prove"))
    );

    let path = format!("/data-exports/{}", waiting.run_id);
    let (_, export) = get_as(database, OWNER, &path).await;
    assert_eq!(export["state"], "running");
    assert_eq!(export["size_bytes"], 3);
    assert_eq!(export["records"], Value::Null);
    assert_eq!(export["completeness"], Value::Null);

    DataExportStore::new(database, archive.raw())
        .import(&waiting)
        .await
        .expect_err("three bytes are no archive");
    let (_, export) = get_as(database, OWNER, &path).await;
    assert_eq!(export["state"], "failed");
    assert_eq!(export["failure"], "invalid_zip");
    assert_eq!(export["completeness"], Value::Null);
    archive.drop().await;
}

#[tokio::test]
async fn an_object_of_another_user_answers_like_a_missing_one() {
    let archive = Archive::new().await;
    let database = archive.database();
    archive.capture(OWNER, "Mine1", 0).await;
    let run_id = archive.receive(OWNER, &[1]).await.run_id.to_string();
    let source_id = walk(database, "posts", "source_id", 25).await.remove(0);

    for (path, id, code) in [
        ("posts", source_id, "threads.post.not_found"),
        ("data-exports", run_id, "threads.data_export.not_found"),
    ] {
        let foreign = get_as(database, OTHER, &format!("/{path}/{id}")).await;
        let missing = get_as(database, OTHER, &format!("/{path}/{}", Uuid::now_v7())).await;
        assert_eq!(foreign, missing);
        assert_eq!(foreign.0, StatusCode::NOT_FOUND);
        assert_eq!(code_of(&foreign.1), code);
        let (status, page) = get_as(database, OTHER, &format!("/{path}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page, json!({"items": [], "next_cursor": null}));
    }
    archive.drop().await;
}

#[tokio::test]
async fn a_deleted_capture_leaves_the_list_unless_something_else_holds_the_post() {
    let archive = Archive::new().await;
    let database = archive.database();
    let only = archive.capture(OWNER, "Only1", 0).await;
    archive.resolve(only, "Only1").await;
    let pending = archive.capture(OWNER, "Pending1", 0).await;
    let twice = archive.capture(OWNER, "Twice1", 0).await;
    archive.capture(OWNER, "Twice1", 10).await;
    let exported = archive.capture(OWNER, "Exported1", 0).await;
    archive.resolve(exported, "Exported1").await;
    archive
        .import(OWNER, &export(&[("Exported1", Some("kept"))], &json!([])))
        .await;
    for capture_id in [only, pending, twice, exported] {
        let request = DeletionRequest {
            operation_id: Uuid::now_v7(),
            user_ref: OWNER,
            target: DeletionTarget::Capture(capture_id),
        };
        let store = DeletionStore::new(database);
        let plan = store.preview(request).await.expect("a plan");
        let listed = plan
            .effects
            .iter()
            .find(|effect| effect.class.key() == "table:library_posts")
            .expect("the list is classified");
        assert_eq!(listed.affected_count, 1);
        let applied = store.apply(request).await.expect("the capture is deleted");
        assert_eq!(applied.effects, plan.effects);
    }

    assert_eq!(walk(database, "posts", "source_id", 25).await.len(), 2);
    post_of(database, OWNER, "Twice1").await;
    let (listed, post) = post_of(database, OWNER, "Exported1").await;
    assert_eq!(post["text"], "kept");
    assert_eq!(listed["acquisition"]["method"], "data_export");
    let removed: Vec<String> = sqlx::query_scalar(
        "select payload #>> '{payload,social_source_id}' from threads_archive.outbox \
         where subject = 'evt.social.source.removed.v1'",
    )
    .fetch_all(database.pool())
    .await
    .expect("the outbox reads");
    assert_eq!(
        removed.len(),
        1,
        "a data export still holds the other source"
    );
    assert_ne!(listed["source_id"], removed[0]);
    archive.drop().await;
}

#[tokio::test]
async fn a_request_outside_the_rules_is_refused() {
    let archive = Archive::new().await;
    let database = archive.database();
    for index in 0..2 {
        archive.capture(OWNER, &format!("Rule{index}"), index).await;
    }
    let (_, page) = get_as(database, OWNER, "/posts?limit=1").await;
    let posts_cursor = page["next_cursor"].as_str().expect("a cursor").to_owned();
    let id = Uuid::now_v7();
    for path in [
        "/posts?limit=0".to_owned(),
        "/posts?limit=101".to_owned(),
        "/posts?limit=".to_owned(),
        "/posts?limit=%2B5".to_owned(),
        "/posts?limit=1&limit=2".to_owned(),
        "/posts?offset=1".to_owned(),
        "/posts?cursor=".to_owned(),
        "/posts?cursor=not-a-cursor".to_owned(),
        format!("/posts?cursor={posts_cursor}A"),
        "/data-exports?limit=101".to_owned(),
        format!("/data-exports?cursor={posts_cursor}"),
        format!("/posts/{id}?expand=1"),
        format!("/data-exports/{id}?expand=1"),
        "/posts/not-an-id".to_owned(),
        "/data-exports/not-an-id".to_owned(),
    ] {
        let (status, body) = get_as(database, OWNER, &path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(code_of(&body), "threads.request.invalid", "{path}");
    }
    let id = OWNER.to_string();
    for values in [vec![], vec!["someone"], vec![id.as_str(), id.as_str()]] {
        let mut request = Request::get("/v1/threads/posts");
        for value in values {
            request = request.header("x-ratatoskr-user-id", value);
        }
        let request = request.body(Body::empty()).expect("the request builds");
        let (status, body) = send(database, request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(code_of(&body), "threads.request.unauthenticated");
    }
    archive.drop().await;
}

/// Edge forwards everything below the prefix unchanged, so nothing else may answer there.
#[tokio::test]
async fn only_the_read_routes_answer() {
    let archive = Archive::new().await;
    let database = archive.database();
    for path in [
        "/v1/threads",
        "/v1/threads/",
        "/v1/threads/captures",
        "/v1/threads/posts/",
        "/v1/threads/../captures",
        "/v1/captures",
        "/metrics",
        "/",
    ] {
        for method in ["GET", "POST"] {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("x-ratatoskr-user-id", OWNER.to_string())
                .body(Body::empty())
                .expect("the request builds");
            let (status, body) = send(database, request).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
            assert_eq!(code_of(&body), "threads.route.not_found");
        }
    }
    for path in ["/posts", "/data-exports"] {
        for method in ["POST", "DELETE"] {
            let request = Request::builder()
                .method(method)
                .uri(format!("/v1/threads{path}"))
                .header("x-ratatoskr-user-id", OWNER.to_string())
                .body(Body::empty())
                .expect("the request builds");
            let (status, body) = send(database, request).await;
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(code_of(&body), "threads.request.method_not_allowed");
        }
    }
    archive.drop().await;
}

#[tokio::test]
async fn a_database_failure_answers_without_its_text() {
    let archive = Archive::new().await;
    let database = archive.database();
    sqlx::query("alter table threads_archive.export_runs rename column outcome to lost")
        .execute(database.pool())
        .await
        .expect("the column is renamed");
    let (status, body) = get_as(database, OWNER, "/data-exports").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code_of(&body), "threads.archive.unavailable");
    assert_eq!(body["retryable"], true);
    assert!(!body.to_string().contains("outcome"));
    archive.drop().await;
}

#[expect(
    clippy::disallowed_methods,
    reason = "a developer switch of this test, not process configuration"
)]
fn check_example(name: &str, answer: &Value, run_id: Uuid) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/examples/read-routes")
        .join(name);
    let mut rendered = serde_json::to_string_pretty(answer).expect("the answer renders");
    rendered.push('\n');
    let rendered = rendered.replace(&run_id.to_string(), EXAMPLE_RUN_ID);
    if std::env::var("THREADS_ARCHIVE_UPDATE_EXAMPLES").is_ok() {
        std::fs::create_dir_all(path.parent().expect("a directory")).expect("a directory");
        std::fs::write(&path, &rendered).expect("the example is written");
    }
    let stored = std::fs::read_to_string(&path).expect("the example exists");
    assert_eq!(stored, rendered, "{name} is not what the handler answers");
}

#[tokio::test]
async fn the_examples_are_what_the_handlers_answer() {
    let archive = Archive::new().await;
    let database = archive.database();
    let receipt = archive
        .receive(
            OWNER,
            &export(
                &[("Example2", Some("A short reply about composition"))],
                &json!([{"from": "Example2", "kind": "reply", "to": "Example0"}]),
            ),
        )
        .await;
    let run_id = receipt.run_id;
    // The times that the clock gave are fixed, so that the examples are too.
    sqlx::query("update threads_archive.export_runs set started_at = $1")
        .bind(at(0) - Duration::hours(1))
        .execute(database.pool())
        .await
        .expect("the receipt time is fixed");
    let captured = archive.capture(OWNER, "Example1", 0).await;
    archive.resolve(captured, "Example1").await;
    sqlx::query("update threads_archive.capture_resolutions set observed_at = $1")
        .bind(at(60))
        .execute(database.pool())
        .await
        .expect("the observation time is fixed");
    DataExportStore::new(database, archive.raw())
        .import(&receipt)
        .await
        .expect("the archive imports");

    let (_, posts) = get_as(database, OWNER, "/posts").await;
    check_example("posts.json", &posts, run_id);
    let source_id = posts["items"][1]["source_id"].as_str().expect("an id");
    let (_, post) = get_as(database, OWNER, &format!("/posts/{source_id}")).await;
    check_example("post.json", &post, run_id);
    let (_, exports) = get_as(database, OWNER, "/data-exports").await;
    check_example("data-exports.json", &exports, run_id);
    let (_, export) = get_as(database, OWNER, &format!("/data-exports/{run_id}")).await;
    check_example("data-export.json", &export, run_id);
    archive.drop().await;
}
