//! The operator commands `connect` and `disconnect`, against a local fake of the official API.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the disposable database and the local fake are the integration contract"
)]

use std::io::{BufReader, Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt as _;
use serde_json::Value;
use tower::ServiceExt as _;
use uuid::Uuid;

use ratatoskr_threads_archive::ThreadsAppConfig;
use ratatoskr_threads_archive::account_sync::OwnPosts;
use ratatoskr_threads_archive::oauth::AccountStore;
use ratatoskr_threads_archive::raw_objects::RawObjectStore;
use ratatoskr_threads_archive::test_support::TestDatabase;
use ratatoskr_threads_archive::test_support::threads_fake::{
    APP_ID, APP_SECRET, CODE, REDIRECT_URI, ThreadsFake, text_post,
};
use ratatoskr_threads_archive_service::connection::{
    CommandError, connect, disconnect, token_cipher,
};
use ratatoskr_threads_archive_service::product_router;

/// A terminal whose operator follows the instruction: the answer has the state that was printed.
#[derive(Clone, Default)]
struct Operator {
    printed: Arc<Mutex<Vec<u8>>>,
    query: &'static str,
}

impl Operator {
    fn printed(&self) -> String {
        String::from_utf8(self.printed.lock().expect("the text").clone()).expect("text")
    }
}

impl Write for Operator {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.printed.lock().expect("the text").write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Operator {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let printed = self.printed();
        let state = printed
            .split_once("&state=")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .expect("the address was printed first");
        let answer = format!("{REDIRECT_URI}?{}&state={state}#_\n", self.query);
        answer.as_bytes().read(buffer)
    }
}

struct Files(PathBuf);

impl Files {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("threads-connection-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&root).expect("a directory");
        std::fs::write(root.join("secret"), format!("{APP_SECRET}\n")).expect("a secret");
        std::fs::write(root.join("key"), format!("{}\n", "5a".repeat(32))).expect("a key");
        Self(root)
    }

    fn app(&self) -> ThreadsAppConfig {
        ThreadsAppConfig {
            app_id: Some(APP_ID.to_owned()),
            app_secret_path: Some(self.0.join("secret")),
            redirect_uri: Some(REDIRECT_URI.to_owned()),
            token_key_path: Some(self.0.join("key")),
        }
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn accounts(test: &TestDatabase) -> String {
    sqlx::query_scalar::<_, Option<String>>(
        "select string_agg(username || ' ' || connection_status, ',') \
         from threads_archive.accounts",
    )
    .fetch_one(test.database.pool())
    .await
    .expect("the accounts read")
    .unwrap_or_default()
}

async fn the_service_reads_and_shows_the_post(
    test: &TestDatabase,
    fake: &ThreadsFake,
    files: &Files,
    user: Uuid,
) {
    fake.set_posts(vec![text_post("Own1", "2026-08-01T06:30:00", "Own words")]);
    let accounts = AccountStore::new(
        test.database.clone(),
        token_cipher(&files.app()).expect("the key"),
    );
    let raw = RawObjectStore::new(files.0.join("raw"));
    let api = fake.client().expect("a client");
    OwnPosts::new(test.database.clone(), accounts, api, raw)
        .run_due()
        .await
        .expect("the run")
        .expect("a run is due after the connection");

    let request = Request::get("/v1/threads/posts")
        .header("x-ratatoskr-user-id", user.to_string())
        .body(Body::empty())
        .expect("a request");
    let answer = product_router(test.database.clone(), None)
        .oneshot(request)
        .await
        .expect("an answer");
    let body = answer.into_body().collect().await.expect("a body");
    let list: Value = serde_json::from_slice(&body.to_bytes()).expect("JSON");
    let post = &list["items"][0];
    assert_eq!(post["excerpt"], "Own words");
    assert_eq!(post["author"], "author");
    assert_eq!(post["acquisition"]["method"], "official_api");
    assert_eq!(
        post["acquisition"]["saved_authority"],
        "authoritative_platform_state"
    );
    assert_eq!(post["availability"]["state"], "available");
}

#[tokio::test]
async fn the_operator_connects_and_disconnects() {
    let test = TestDatabase::create().await.expect("a test database");
    let fake = ThreadsFake::start().await.expect("the fake starts");
    let api = fake.client().expect("a client");
    let files = Files::new();
    let user = Uuid::now_v7();
    let operator = Operator {
        query: "code=FAKE-CODE",
        ..Operator::default()
    };
    connect(
        &test.database,
        &files.app(),
        &api,
        user,
        BufReader::new(operator.clone()),
        operator.clone(),
    )
    .await
    .expect("the account is connected");
    let printed = operator.printed();
    assert!(printed.ends_with("Connected @author.\n"), "{printed}");
    for secret in [APP_SECRET, CODE, "TOKEN"] {
        assert!(!printed.contains(secret), "{printed}");
    }
    assert_eq!(accounts(&test).await, "author connected");
    the_service_reads_and_shows_the_post(&test, &fake, &files, user).await;

    let mut output = Vec::new();
    disconnect(&test.database, user, &mut output)
        .await
        .expect("the account is disconnected");
    let printed = String::from_utf8(output).expect("text");
    assert!(printed.starts_with("Disconnected @author"), "{printed}");
    assert_eq!(accounts(&test).await, "author disconnected");
    test.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn a_denied_permission_and_an_ended_input_store_nothing() {
    let test = TestDatabase::create().await.expect("a test database");
    let fake = ThreadsFake::start().await.expect("the fake starts");
    let api = fake.client().expect("a client");
    let files = Files::new();
    let operator = Operator {
        query: "error=access_denied",
        ..Operator::default()
    };
    let user = Uuid::now_v7();
    let input = BufReader::new(operator.clone());
    let denied = connect(&test.database, &files.app(), &api, user, input, operator).await;
    assert!(matches!(denied, Err(CommandError::Authorization(_))));
    let ended = connect(
        &test.database,
        &files.app(),
        &api,
        user,
        std::io::empty(),
        std::io::sink(),
    )
    .await;
    assert!(matches!(ended, Err(CommandError::Terminal(_))));
    assert!(fake.requests("/oauth/access_token").is_empty());
    assert_eq!(accounts(&test).await, "");
    test.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn a_wrong_configuration_is_found_before_the_address_is_printed() {
    let test = TestDatabase::create().await.expect("a test database");
    let fake = ThreadsFake::start().await.expect("the fake starts");
    let api = fake.client().expect("a client");
    let files = Files::new();
    std::fs::write(files.0.join("short"), "5a5a").expect("a file");
    let mut without_secret = files.app();
    without_secret.app_secret_path = Some(files.0.join("missing"));
    let mut wrong_key = files.app();
    wrong_key.token_key_path = Some(files.0.join("short"));
    for app in [ThreadsAppConfig::default(), without_secret, wrong_key] {
        let mut output = Vec::new();
        let input = std::io::empty();
        connect(
            &test.database,
            &app,
            &api,
            Uuid::now_v7(),
            input,
            &mut output,
        )
        .await
        .expect_err("the command stops");
        assert_eq!(output, [] as [u8; 0]);
    }
    test.cleanup().await.expect("cleanup");
}

#[test]
fn a_command_without_a_user_shows_its_usage() {
    for command in ["connect", "disconnect"] {
        let output = Command::new(env!("CARGO_BIN_EXE_ratatoskr-threads-archive"))
            .arg(command)
            .output()
            .expect("the program runs");
        assert_eq!(output.status.code(), Some(2));
        let shown = String::from_utf8_lossy(&output.stderr);
        assert!(shown.contains(&format!("{command} <user-uuid>")), "{shown}");
    }
}
