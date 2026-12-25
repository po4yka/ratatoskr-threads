//! The receipt on which Edge delivers a Data Export, over a real connection.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the disposable database and the loopback listener are the integration contract"
)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ratatoskr_error_contracts::ErrorEnvelope;
use ratatoskr_social_contracts::data_export_receipt::{
    MAX_ARCHIVE_BYTES, is_receipt_capability_document,
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use uuid::Uuid;

use ratatoskr_threads_archive::data_export::{DataExports, ImportEnd};
use ratatoskr_threads_archive::raw_objects::RawObjectStore;
use ratatoskr_threads_archive::test_support::TestDatabase;
use ratatoskr_threads_archive::test_support::export_fixture::{export, saved_post};
use ratatoskr_threads_archive_service::product_router;

const PATH: &str = "/v1/data-exports";

struct Service {
    test: TestDatabase,
    root: PathBuf,
    exports: DataExports,
    address: std::net::SocketAddr,
    server: tokio::task::JoinHandle<()>,
}

type Headers = Vec<(&'static str, String)>;

impl Service {
    async fn start(enabled: bool) -> Self {
        let test = TestDatabase::create().await.expect("a test database");
        let root = std::env::temp_dir().join(format!("threads-receipt-{}", Uuid::now_v7()));
        let exports = DataExports::new(test.database.clone(), RawObjectStore::new(&root));
        let router = product_router(test.database.clone(), enabled.then(|| exports.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free port");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .await
                .expect("the server runs");
        });
        Self {
            test,
            root,
            exports,
            address,
            server,
        }
    }

    async fn end(self) {
        self.server.abort();
        self.test.cleanup().await.expect("cleanup must drop");
        let _ = std::fs::remove_dir_all(self.root);
    }

    async fn open(&self, method: &str, path: &str, headers: &Headers) -> TcpStream {
        let mut head =
            format!("{method} {path} HTTP/1.1\r\nhost: threads\r\nconnection: close\r\n");
        for (name, value) in headers {
            head.extend([name, ": ", value, "\r\n"]);
        }
        head.push_str("\r\n");
        let mut stream = TcpStream::connect(self.address)
            .await
            .expect("a connection");
        stream
            .write_all(head.as_bytes())
            .await
            .expect("the head is sent");
        stream
    }

    /// Sends the whole body before it reads the answer, as Edge does.
    async fn deliver(&self, headers: &Headers, body: &[u8]) -> (u16, Value) {
        let mut stream = self.open("POST", PATH, headers).await;
        stream.write_all(body).await.expect("the body is taken");
        answer(&mut stream).await
    }

    async fn runs(&self) -> i64 {
        sqlx::query_scalar("select count(*) from threads_archive.export_runs")
            .fetch_one(self.test.database.pool())
            .await
            .expect("the runs read")
    }
}

/// The status and the body of the answer.
async fn answer(stream: &mut TcpStream) -> (u16, Value) {
    let mut bytes = Vec::new();
    stream
        .read_to_end(&mut bytes)
        .await
        .expect("the answer arrives");
    let text = String::from_utf8(bytes).expect("a text");
    let (head, body) = text.split_once("\r\n\r\n").expect("a head");
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok());
    (
        status.expect("a status"),
        serde_json::from_str(body).unwrap_or(Value::Null),
    )
}

fn claims(body: &[u8]) -> Headers {
    let digest = Sha256::digest(body)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .filter_map(|nibble| char::from_digit(nibble.into(), 16))
        .collect();
    vec![
        ("content-type", "application/zip".to_owned()),
        ("content-length", body.len().to_string()),
        ("x-ratatoskr-user-id", Uuid::now_v7().to_string()),
        ("x-ratatoskr-operation-id", Uuid::now_v7().to_string()),
        ("x-ratatoskr-archive-sha256", digest),
        ("x-ratatoskr-archive-byte-size", body.len().to_string()),
        ("x-correlation-id", "correlation".to_owned()),
        ("x-ratatoskr-session-kind", "web".to_owned()),
    ]
}

/// The claims with one header changed, or without it.
fn with(claims: &Headers, name: &'static str, value: Option<&str>) -> Headers {
    let mut changed = claims.clone();
    changed.retain(|(known, _)| *known != name);
    changed.extend(value.map(|value| (name, value.to_owned())));
    changed
}

fn code(body: &Value) -> String {
    let envelope: ErrorEnvelope =
        serde_json::from_value(body.clone()).expect("a refusal is a contract envelope");
    envelope.code.to_string()
}

#[tokio::test]
async fn an_archive_is_received_and_its_import_waits() {
    let service = Service::start(true).await;
    let body = export(&[saved_post("Cx1", "Caption", "One", 1_786_948_200)]).expect("an export");
    let claims = claims(&body);
    assert_eq!(service.deliver(&claims, &body).await, (202, Value::Null));
    assert_eq!(service.deliver(&claims, &body).await, (202, Value::Null));
    assert_eq!(service.runs().await, 1);
    let end = service
        .exports
        .import_next()
        .await
        .expect("the import runs");
    assert_eq!(end, Some(ImportEnd::Completed));

    let other = export(&[]).expect("an export");
    let mut taken = self::claims(&other);
    taken = with(&taken, "x-ratatoskr-operation-id", Some(&claims[3].1));
    let (status, answer) = service.deliver(&taken, &other).await;
    assert_eq!(status, 409);
    assert_eq!(code(&answer), "threads.data_export.operation_taken");
    service.end().await;
}

#[tokio::test]
async fn a_delivery_outside_the_rules_is_refused_after_its_body() {
    let service = Service::start(true).await;
    // More than the buffers of a connection hold, so an answer without a reader would be lost.
    let body = vec![7_u8; 24 * 1024 * 1024];
    let claims = claims(&body);
    let invalid = "threads.request.invalid";
    let unauthenticated = "threads.request.unauthenticated";
    let too_large = (MAX_ARCHIVE_BYTES + 1).to_string();
    let other_digest = "0".repeat(64);
    let upper_case = claims[4].1.to_uppercase();
    for (name, value, status, expected) in [
        ("authorization", Some("Bearer x"), 401, unauthenticated),
        ("x-ratatoskr-user-id", None, 401, unauthenticated),
        ("x-ratatoskr-user-id", Some("someone"), 401, unauthenticated),
        ("content-type", Some("application/zip; a=b"), 400, invalid),
        ("content-type", Some("text/html"), 400, invalid),
        ("x-ratatoskr-operation-id", None, 400, invalid),
        (
            "x-ratatoskr-archive-sha256",
            Some(&upper_case),
            400,
            invalid,
        ),
        ("x-ratatoskr-archive-byte-size", Some("0"), 400, invalid),
        ("x-ratatoskr-archive-byte-size", Some("+7"), 400, invalid),
        ("x-ratatoskr-archive-byte-size", Some("7"), 400, invalid),
        ("x-correlation-id", None, 400, invalid),
        (
            "x-ratatoskr-archive-byte-size",
            Some(&too_large),
            413,
            "threads.data_export.too_large",
        ),
        (
            "x-ratatoskr-archive-sha256",
            Some(&other_digest),
            400,
            "threads.data_export.differs",
        ),
    ] {
        let (found, answer) = service.deliver(&with(&claims, name, value), &body).await;
        assert_eq!(found, status, "{name}: {value:?}: {answer}");
        assert_eq!(code(&answer), expected, "{name}: {value:?}");
        assert_eq!(answer["retryable"], false);
    }
    assert_eq!(service.runs().await, 0);
    service.end().await;
}

/// A client that asks first sends no body after a refusal, so nothing may wait for one.
#[tokio::test]
async fn a_client_that_asks_first_gets_a_refusal_without_a_body() {
    let service = Service::start(true).await;
    let body = export(&[]).expect("an export");
    let mut claims = claims(&body);
    claims.push(("expect", "100-continue".to_owned()));

    let began = Instant::now(); // wall-clock: the limit of a wait, not a value under test
    let refused = with(&claims, "x-ratatoskr-user-id", None);
    let mut stream = service.open("POST", PATH, &refused).await;
    let (status, answer) = answer(&mut stream).await;
    assert_eq!(status, 401);
    assert_eq!(code(&answer), "threads.request.unauthenticated");
    assert!(began.elapsed() < Duration::from_secs(10));

    let mut stream = service.open("POST", PATH, &claims).await;
    let mut interim = [0; 25];
    stream
        .read_exact(&mut interim)
        .await
        .expect("the service asks for the body");
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(&body).await.expect("the body is taken");
    assert_eq!(self::answer(&mut stream).await.0, 202);
    service.end().await;
}

#[tokio::test]
async fn a_storage_failure_can_be_tried_again() {
    let service = Service::start(true).await;
    std::fs::write(&service.root, b"a file, not a directory").expect("the file is written");
    let body = export(&[]).expect("an export");
    let (status, answer) = service.deliver(&claims(&body), &body).await;
    assert_eq!(status, 503);
    assert_eq!(code(&answer), "threads.archive.unavailable");
    assert_eq!(answer["retryable"], true);
    std::fs::remove_file(&service.root).expect("the file is removed");
    service.end().await;
}

#[tokio::test]
async fn the_capability_is_there_only_while_the_route_is() {
    for enabled in [true, false] {
        let service = Service::start(enabled).await;
        let mut stream = service.open("GET", "/v1/capabilities", &Vec::new()).await;
        let (status, document) = answer(&mut stream).await;
        assert_eq!(status, if enabled { 200 } else { 404 });
        assert_eq!(
            is_receipt_capability_document(&document, "threads"),
            enabled
        );

        let mut stream = service.open("GET", PATH, &Vec::new()).await;
        let (status, refusal) = answer(&mut stream).await;
        assert_eq!(status, if enabled { 405 } else { 404 });
        code(&refusal);
        service.end().await;
    }
}
