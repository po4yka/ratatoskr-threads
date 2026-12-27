//! `POST /internal/library/restatements`: a source whose content did not change goes to Knowledge
//! again, and the rules that keep a source away from it still hold.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "the disposable database and the in-process router are the integration contract"
)]

use std::net::SocketAddr;
use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request};
use http_body_util::BodyExt as _;
use ratatoskr_event_envelope::EventEnvelope;
use ratatoskr_social_contracts::{SocialSourceCaptured, SocialSourceUpdated};
use ratatoskr_threads_archive::account_sync::{OwnPosts, RunOutcome};
use ratatoskr_threads_archive::browser_capture_command::{BrowserCaptureCommand, Intake};
use ratatoskr_threads_archive::browser_capture_inbox::accept;
use ratatoskr_threads_archive::credential_cipher::CredentialCipher;
use ratatoskr_threads_archive::data_export::{DataExports, Delivery};
use ratatoskr_threads_archive::oauth::{self, AccountStore, App};
use ratatoskr_threads_archive::privacy_deletion::{DeletionRequest, DeletionStore, DeletionTarget};
use ratatoskr_threads_archive::raw_objects::RawObjectStore;
use ratatoskr_threads_archive::test_support::TestDatabase;
use ratatoskr_threads_archive::test_support::export_fixture::{export, saved_post};
use ratatoskr_threads_archive::test_support::threads_fake::{
    APP_ID, APP_SECRET, CODE, REDIRECT_URI, ThreadsFake, text_post,
};
use ratatoskr_threads_archive_service::product_router;
use secrecy::SecretString;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tower::ServiceExt as _;
use uuid::Uuid;

const ROUTE: &str = "/internal/library/restatements";
const LOOPBACK: &str = "127.0.0.1:40000";
const OWNER: Uuid = Uuid::from_u128(0x018f_1a2b_3c4d_7e6f_8a9b_0c1d_2e3f_4a5b);
const POST: &str = "AbCd1";

struct Archive {
    test: TestDatabase,
    router: Router,
    raw_root: PathBuf,
}

impl Archive {
    async fn new() -> Self {
        let test = TestDatabase::create().await.expect("a test database");
        let router = product_router(test.database.clone(), None);
        let raw_root = std::env::temp_dir().join(format!("threads-restated-{}", Uuid::now_v7()));
        Self {
            test,
            router,
            raw_root,
        }
    }

    /// Captures [`POST`] from a browser and returns the capture and its source.
    async fn capture(&self, text: Option<&str>) -> (Uuid, Uuid) {
        let operation = Uuid::now_v7();
        let mut command = json!({
            "command_id": Uuid::now_v7(),
            "command_type": "social.capture.requested.v1",
            "issued_at": "2026-08-17T06:30:00Z",
            "producer": "ratatoskr-platform",
            "aggregate_id": format!("operation:{operation}"),
            "correlation_id": format!("operation:{operation}"),
            "tenant_id": format!("user:{OWNER}"),
            "schema_version": 1,
            "payload": {
                "operation_id": operation,
                "idempotency_key": {
                    "algorithm": "sha256", "hex": operation.simple().to_string().repeat(2)},
                "original_permalink": format!("https://www.threads.net/@author/post/{POST}"),
                "captured_at": "2026-08-17T06:30:00Z",
                "provider": "threads",
                "acquisition": "browser_extension",
                "saved_authority": "explicit_user_capture",
            },
        });
        if let Some(text) = text {
            command["payload"]["text"] = text.into();
        }
        let Intake::Accepted(command) =
            BrowserCaptureCommand::intake(command.to_string().as_bytes())
        else {
            panic!("the synthetic command is refused");
        };
        let pool = self.test.database.pool();
        let mut transaction = pool.begin().await.expect("a transaction");
        let capture_id = accept(&mut transaction, &command).await.expect("a capture");
        transaction.commit().await.expect("the capture commits");
        (capture_id, self.source(POST).await)
    }

    /// Imports a data export with [`POST`] and returns the store.
    async fn import(&self) -> DataExports {
        let archive = export(&[saved_post(
            POST,
            "Caption",
            "An invented caption",
            1_786_948_200,
        )])
        .expect("the archive builds");
        let delivery = Delivery {
            owner: OWNER,
            operation_id: Uuid::now_v7(),
            sha256: Sha256::digest(&archive).into(),
            byte_size: archive.len() as u64,
        };
        let exports = DataExports::new(
            self.test.database.clone(),
            RawObjectStore::new(&self.raw_root),
        );
        exports
            .receive(&delivery, &mut archive.as_slice())
            .await
            .expect("a receipt");
        assert!(exports.import_next().await.expect("an import").is_some());
        exports
    }

    /// Connects an account with [`POST`], reads it once, and returns the account and the source.
    async fn connect(&self) -> (Uuid, Uuid) {
        let fake = ThreadsFake::start().await.expect("the fake starts");
        fake.set_posts(vec![text_post(POST, "2026-08-02T06:30:00", "Own words")]);
        let cipher = CredentialCipher::from_hex(&SecretString::from("5a".repeat(32)));
        let accounts = AccountStore::new(self.test.database.clone(), cipher.expect("a key"));
        let app = App {
            id: APP_ID,
            redirect_uri: REDIRECT_URI,
        };
        let secret = SecretString::from(APP_SECRET);
        let code = SecretString::from(CODE);
        let client = fake.client().expect("a client");
        oauth::connect(&client, &accounts, app, &secret, OWNER, &code)
            .await
            .expect("a connection");
        let reader = OwnPosts::new(
            self.test.database.clone(),
            accounts,
            client,
            RawObjectStore::new(&self.raw_root),
        );
        let run = reader.run_due().await.expect("a run");
        assert!(matches!(run, Some(RunOutcome::Completed { published: 1 })));
        let account = self
            .id("select account_id from threads_archive.accounts")
            .await;
        (account, self.source(POST).await)
    }

    async fn delete(&self, target: DeletionTarget) {
        let request = DeletionRequest {
            operation_id: Uuid::now_v7(),
            user_ref: OWNER,
            target,
        };
        let store = DeletionStore::new(&self.test.database);
        store.apply(request).await.expect("the deletion is applied");
    }

    async fn id(&self, query: &'static str) -> Uuid {
        sqlx::query_scalar(query)
            .fetch_one(self.test.database.pool())
            .await
            .expect("the row is stored")
    }

    async fn source(&self, code: &str) -> Uuid {
        sqlx::query_scalar(
            "select source_id from threads_archive.library_posts where provider_post_id = $1",
        )
        .bind(code)
        .fetch_one(self.test.database.pool())
        .await
        .expect("the post is listed")
    }

    async fn send(&self, method: Method, uri: &str, peer: Option<&str>, body: &str) -> Answer {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .expect("the request builds");
        if let Some(peer) = peer {
            let peer: SocketAddr = peer.parse().expect("a literal address");
            request.extensions_mut().insert(ConnectInfo(peer));
        }
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers");
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.expect("a body");
        (
            status,
            serde_json::from_slice(&body.to_bytes()).unwrap_or(Value::Null),
        )
    }

    async fn restate(&self, owner: Uuid, source_id: Uuid) -> Answer {
        let body = body(owner, "social", source_id);
        self.send(Method::POST, ROUTE, Some(LOOPBACK), &body).await
    }

    /// The facts about `source_id` that carry a snapshot, oldest first.
    async fn facts(&self, source_id: Uuid) -> Vec<EventEnvelope> {
        let rows: Vec<Value> = sqlx::query_scalar(
            "select payload from threads_archive.outbox \
             where payload ->> 'aggregate_id' = $1 \
               and subject <> 'evt.social.source.removed.v1' order by position",
        )
        .bind(format!("social_source:{source_id}"))
        .fetch_all(self.test.database.pool())
        .await
        .expect("the outbox reads");
        rows.iter()
            .map(|row| EventEnvelope::from_json(row.to_string().as_bytes()).expect("an envelope"))
            .collect()
    }

    /// Every row that a restatement leaves as it is.
    async fn stored(&self) -> Vec<String> {
        sqlx::query_scalar(
            "select to_jsonb(c)::text from threads_archive.captures c \
             union all select to_jsonb(p)::text from threads_archive.library_posts p \
             union all select to_jsonb(s)::text from threads_archive.social_sources s \
             union all select to_jsonb(r)::text from threads_archive.social_source_revisions r \
             union all select to_jsonb(o)::text from threads_archive.post_revisions o \
             order by 1",
        )
        .fetch_all(self.test.database.pool())
        .await
        .expect("the archive reads")
    }

    /// States `source_id` twice and compares each fact with the ordinary one.
    async fn assert_stated_each_time(&self, source_id: Uuid) {
        let before = self.stored().await;
        for _ in 0..2 {
            assert_eq!(self.restate(OWNER, source_id).await, state("stated"));
        }
        let facts = self.facts(source_id).await;
        assert_eq!(facts.len(), 3);
        let ordinary: SocialSourceCaptured = facts[0].payload_as().expect("the ordinary fact");
        for pair in facts.windows(2) {
            assert!(pair[0].event_id < pair[1].event_id, "each event id is new");
            assert_eq!(pair[0].tenant_id, pair[1].tenant_id);
            let again: SocialSourceUpdated = pair[1].payload_as().expect("the restated fact");
            assert_eq!(again.source, ordinary.source);
            assert_eq!(again.operation_id, None, "no operation waits for it");
        }
        assert_eq!(self.stored().await, before);
    }

    async fn done(self) {
        self.test.cleanup().await.expect("cleanup");
        let _ = std::fs::remove_dir_all(self.raw_root);
    }
}

/// The status, and the body or null when it is not JSON.
type Answer = (u16, Value);

fn body(owner: Uuid, family: &str, source_id: Uuid) -> String {
    json!({"owner": owner, "family": family, "source_id": source_id}).to_string()
}

fn state(name: &str) -> Answer {
    (200, json!({"state": name}))
}

fn assert_refused((status, body): &Answer, expected: u16, code: &str) {
    assert_eq!(*status, expected, "{body}");
    assert_eq!(body["code"], code, "{body}");
}

#[tokio::test]
async fn an_unchanged_capture_is_stated_again_each_time() {
    for text in [Some("A synthetic text"), None] {
        let archive = Archive::new().await;
        let (_, source) = archive.capture(text).await;
        archive.assert_stated_each_time(source).await;
        archive.done().await;
    }
}

#[tokio::test]
async fn an_export_post_is_stated_again_after_its_portion_and_not_before() {
    let archive = Archive::new().await;
    let exports = archive.import().await;
    let source = archive.source(POST).await;
    assert_eq!(archive.restate(OWNER, source).await, state("unavailable"));
    assert_eq!(archive.facts(source).await.len(), 0);

    sqlx::query("update threads_archive.export_runs set next_portion_at = now()")
        .execute(archive.test.database.pool())
        .await
        .expect("the portion is due");
    assert_eq!(exports.publish_next().await.expect("a portion"), Some(1));
    archive.assert_stated_each_time(source).await;
    archive.done().await;
}

#[tokio::test]
async fn an_own_post_goes_out_until_its_account_is_disconnected() {
    let archive = Archive::new().await;
    let (_, source) = archive.connect().await;
    archive.assert_stated_each_time(source).await;

    let ended = oauth::disconnect(&archive.test.database, OWNER).await;
    assert!(ended.expect("a disconnection").is_some());
    assert_eq!(archive.restate(OWNER, source).await, state("unavailable"));
    assert_eq!(archive.facts(source).await.len(), 3);

    // A capture of the owner holds the post without the account.
    archive.capture(None).await;
    let facts = archive.facts(source).await.len();
    assert_eq!(archive.restate(OWNER, source).await, state("stated"));
    assert_eq!(archive.facts(source).await.len(), facts + 1);
    archive.done().await;
}

#[tokio::test]
async fn unknown_foreign_and_deleted_sources_look_the_same() {
    let archive = Archive::new().await;
    let (capture_id, source) = archive.capture(Some("A synthetic text")).await;
    let unknown = archive.restate(OWNER, Uuid::now_v7()).await;
    assert_refused(&unknown, 404, "threads.library.source_not_found");
    assert_eq!(archive.restate(Uuid::now_v7(), source).await, unknown);

    archive.delete(DeletionTarget::Capture(capture_id)).await;
    let before = archive.facts(source).await.len();
    assert_eq!(archive.restate(OWNER, source).await, unknown);
    assert_eq!(archive.facts(source).await.len(), before);

    let (account, own) = archive.connect().await;
    archive.delete(DeletionTarget::Connection(account)).await;
    assert_eq!(archive.restate(OWNER, own).await, unknown);
    archive.done().await;
}

#[tokio::test]
async fn a_wrong_body_is_refused_and_other_peers_see_no_route() {
    let archive = Archive::new().await;
    let (_, source) = archive.capture(None).await;
    let good = body(OWNER, "social", source);
    let mut extra: Value = serde_json::from_str(&good).expect("the body is JSON");
    extra["note"] = json!("x");
    for wrong in [
        String::new(),
        "{".to_owned(),
        json!({"owner": OWNER, "family": "social"}).to_string(),
        body(OWNER, "note", source),
        json!({"owner": OWNER, "family": "social", "source_id": POST}).to_string(),
        extra.to_string(),
    ] {
        let answer = archive
            .send(Method::POST, ROUTE, Some(LOOPBACK), &wrong)
            .await;
        assert_refused(&answer, 400, "threads.library.invalid_request");
    }

    let unknown = archive
        .send(Method::POST, "/internal/nothing", Some(LOOPBACK), &good)
        .await;
    assert_eq!(unknown.0, 404);
    for peer in [Some("192.0.2.7:40000"), Some("[2001:db8::7]:40000"), None] {
        for method in [Method::POST, Method::GET] {
            assert_eq!(archive.send(method, ROUTE, peer, &good).await, unknown);
        }
    }
    assert_eq!(archive.facts(source).await.len(), 1);

    let mapped = Some("[::ffff:127.0.0.1]:1");
    let answer = archive.send(Method::POST, ROUTE, mapped, &good).await;
    assert_eq!(answer, state("stated"));
    archive.done().await;
}

#[tokio::test]
async fn a_failed_database_asks_for_another_try() {
    let archive = Archive::new().await;
    archive.test.database.pool().close().await;
    let refused = archive.restate(OWNER, Uuid::now_v7()).await;
    assert_refused(&refused, 503, "threads.archive.unavailable");
    assert_eq!(refused.1["retryable"], true);
    archive.done().await;
}
