//! Process boot contract: the real binary starts against a disposable
//! database, serves the operator plane, validates configuration, and stops
//! cleanly on SIGTERM.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod ports;

use ports::free_port;
use ratatoskr_threads_archive::test_support::{TestDatabase, nats_url};

const BIN: &str = env!("CARGO_BIN_EXE_ratatoskr-threads-archive");
const READY_TIMEOUT: Duration = Duration::from_mins(1);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the service may take to notice a vanished broker.
const BUS_LOSS_TIMEOUT: Duration = Duration::from_secs(30);

/// One minimal HTTP/1.1 GET over raw TCP, closing after one response.
fn http_get(port: u16, path: &str) -> Option<(u16, String)> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let status_line = response.lines().next()?;
    let status = status_line.split_whitespace().nth(1)?.parse::<u16>().ok()?;
    Some((status, response))
}

async fn spawn_service(database_url: &str, admin_port: u16) -> Child {
    spawn_service_on(database_url, admin_port, free_port(), &nats_url()).await
}

async fn spawn_service_on(
    database_url: &str,
    admin_port: u16,
    api_port: u16,
    bus_url: &str,
) -> Child {
    spawn_service_with(database_url, admin_port, api_port, bus_url, None).await
}

#[expect(
    clippy::expect_used,
    reason = "boot-test helper: a failed step is a failed test"
)]
async fn spawn_service_with(
    database_url: &str,
    admin_port: u16,
    api_port: u16,
    bus_url: &str,
    raw_object_root: Option<&std::path::Path>,
) -> Child {
    ensure_edge_provisioning().await;
    let log = std::fs::File::create(log_path(admin_port)).expect("the log file opens");
    Command::new(BIN)
        .env("RATATOSKR__STORAGE__DATABASE_URL", database_url)
        .env(
            "RATATOSKR__ADMIN__LISTEN_ADDRESS",
            format!("127.0.0.1:{admin_port}"),
        )
        .env(
            "RATATOSKR__API__LISTEN_ADDRESS",
            format!("127.0.0.1:{api_port}"),
        )
        .env("RATATOSKR__BUS__URL", bus_url)
        .envs(raw_object_root.map(|root| ("RATATOSKR__STORAGE__RAW_OBJECT_ROOT", root)))
        .stdout(log.try_clone().expect("the log handle clones"))
        .stderr(log)
        .spawn()
        .expect("the service binary spawns")
}

/// Where the service with this operator port writes its output.
fn log_path(admin_port: u16) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("boot-{admin_port}.log"))
}

/// Fails with the output of the service when its process has ended.
#[expect(
    clippy::expect_used,
    reason = "boot-test helper: a failed step is a failed test"
)]
fn assert_running(child: &mut Child, admin_port: u16) {
    let exited = child.try_wait().expect("the child can be polled");
    assert!(
        exited.is_none(),
        "the service ended with {exited:?}: {}",
        std::fs::read_to_string(log_path(admin_port)).unwrap_or_default()
    );
}

#[expect(
    clippy::expect_used,
    reason = "test fixture: its broker/stream setup is required before service startup"
)]
async fn ensure_edge_provisioning() {
    let client = async_nats::connect(nats_url())
        .await
        .expect("the local NATS test broker is reachable");
    let context = async_nats::jetstream::new(client);
    let stream = context
        .get_or_create_stream(async_nats::jetstream::stream::Config {
            name: "ratatoskr_commands".to_owned(),
            subjects: vec!["cmd.>".to_owned()],
            ..async_nats::jetstream::stream::Config::default()
        })
        .await
        .expect("the command stream exists");
    let _consumer = stream
        .get_or_create_consumer(
            "threads_browser_capture",
            async_nats::jetstream::consumer::pull::Config {
                durable_name: Some("threads_browser_capture".to_owned()),
                filter_subject: "cmd.threads.capture.requested.v1".to_owned(),
                ..async_nats::jetstream::consumer::pull::Config::default()
            },
        )
        .await
        .expect("the Threads command consumer exists");
    let events = context
        .get_or_create_stream(async_nats::jetstream::stream::Config {
            name: "ratatoskr_events".to_owned(),
            subjects: vec!["evt.>".to_owned()],
            ..async_nats::jetstream::stream::Config::default()
        })
        .await
        .expect("the events stream exists");
    let _acknowledgements = events
        .get_or_create_consumer(
            "ratatoskr_threads_deletion_acks",
            async_nats::jetstream::consumer::pull::Config {
                durable_name: Some("ratatoskr_threads_deletion_acks".to_owned()),
                filter_subject: "evt.knowledge.deletion.acknowledged.v1".to_owned(),
                ack_policy: async_nats::jetstream::consumer::AckPolicy::Explicit,
                ack_wait: Duration::from_secs(30),
                ..async_nats::jetstream::consumer::pull::Config::default()
            },
        )
        .await
        .expect("the Threads acknowledgement consumer exists");
}

#[cfg(unix)]
#[expect(
    clippy::expect_used,
    reason = "boot-test helper: a failed step is a failed test"
)]
fn send_sigterm(child: &Child) {
    Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .output()
        .expect("SIGTERM is deliverable");
}

/// The connection URL of a disposable database by its generated name.
fn test_url(name: &str) -> String {
    let base = ratatoskr_threads_archive::test_support::admin_url();
    let (prefix, _) = base.rsplit_once('/').unwrap_or((base.as_str(), ""));
    format!("{prefix}/{name}")
}

fn wait_with_timeout(child: &mut Child, limit: Duration) -> std::io::Result<Option<i32>> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code());
        }
        if Instant::now() > deadline {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tokio::test]
async fn ready_reaches_200_after_startup() {
    let test = TestDatabase::create().await.expect("a prepared database");
    let url = test_url(test.name());
    let port = free_port();

    let mut child = spawn_service(&url, port).await;

    // Readiness arrives only after connect + schema apply + bind.
    wait_for_readiness(&mut child, port, 200, READY_TIMEOUT).await;

    let _ = child.kill();
    let _ = child.wait();
    test.cleanup().await.expect("cleanup drops");
}

#[cfg(unix)]
#[tokio::test]
async fn live_metrics_version_answer_200_and_unknown_path_404_while_serving() {
    let test = TestDatabase::create().await.expect("a prepared database");
    let url = test_url(test.name());
    let port = free_port();

    let mut child = spawn_service(&url, port).await;

    // Wait for readiness before probing the rest of the plane.
    wait_for_readiness(&mut child, port, 200, READY_TIMEOUT).await;

    let (live_status, live_body) =
        http_get(port, "/health/live").expect("live answers while serving");
    assert_eq!(live_status, 200);
    assert!(live_body.contains("live"), "{live_body}");

    let (_, metrics_body) = http_get(port, "/metrics").expect("metrics answers");
    assert!(
        metrics_body.contains("threads_build_info"),
        "build info must be exported: {metrics_body}"
    );

    let (_, version_body) = http_get(port, "/version").expect("version answers");
    assert!(version_body.contains("ratatoskr-threads"), "{version_body}");

    let (unknown_status, _) = http_get(port, "/definitely/not/here").expect("the 404 answers");
    assert_eq!(unknown_status, 404);

    let _ = child.kill();
    let _ = child.wait();
    test.cleanup().await.expect("cleanup drops");
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_exits_0_within_shutdown_bound() {
    let test = TestDatabase::create().await.expect("a prepared database");
    let url = test_url(test.name());
    let port = free_port();

    let mut child = spawn_service(&url, port).await;

    wait_for_readiness(&mut child, port, 200, READY_TIMEOUT).await;

    send_sigterm(&child);
    let exited = wait_with_timeout(&mut child, SHUTDOWN_TIMEOUT).expect("no spawn error");
    assert_eq!(
        exited,
        Some(0),
        "SIGTERM must produce a clean exit within the shutdown bound"
    );

    test.cleanup().await.expect("cleanup drops");
}

#[tokio::test]
async fn check_config_exits_0_binding_no_port() {
    let test = TestDatabase::create().await.expect("a prepared database");
    let output = Command::new(BIN)
        .arg("check-config")
        .env("RATATOSKR__STORAGE__DATABASE_URL", test_url(test.name()))
        .env("RATATOSKR__BUS__URL", nats_url())
        .output()
        .expect("check-config runs");

    assert_eq!(output.status.code(), Some(0), "valid configuration passes");
    let rendered = String::from_utf8_lossy(&output.stderr);
    assert!(rendered.contains("configuration is valid"), "{rendered}");

    // No listener may have been opened by validation.
    let probe = std::net::TcpStream::connect(("127.0.0.1", 9084));
    assert!(probe.is_err(), "check-config must not bind the admin port");

    test.cleanup().await.expect("cleanup drops");
}

#[tokio::test]
async fn invalid_configuration_exits_78_with_value_free_report() {
    let output = Command::new(BIN)
        .arg("check-config")
        .env("RATATOSKR__ADMIN__LISTEN_ADDRESS", "10.9.8.7:9084")
        .env("RATATOSKR__LIMITS__SHUTDOWN_TIMEOUT_MS", "0")
        .output()
        .expect("check-config runs");

    assert_eq!(
        output.status.code(),
        Some(78),
        "invalid configuration is EX_CONFIG"
    );
    let rendered = String::from_utf8_lossy(&output.stderr);
    assert!(rendered.contains("RATATOSKR__ADMIN__LISTEN_ADDRESS"));
    assert!(rendered.contains("RATATOSKR__LIMITS__SHUTDOWN_TIMEOUT_MS"));
    assert!(!rendered.contains("10.9.8.7"), "values never render");
}

/// The receipt of Data Exports needs a place for their archives. The task that imports them first
/// removes what an earlier process left unfinished.
#[cfg(unix)]
#[tokio::test]
async fn a_place_for_archives_turns_the_import_of_data_exports_on() {
    let test = TestDatabase::create().await.expect("a fresh test database");
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test.name());
    std::fs::create_dir_all(root.join("tmp")).expect("a directory");
    let (abandoned, recent) = (root.join("tmp/abandoned"), root.join("tmp/recent"));
    std::fs::write(&recent, b"a part").expect("a file");
    let two_days_ago = std::fs::metadata(&recent)
        .and_then(|file| file.modified())
        .expect("a time")
        - Duration::from_hours(48);
    std::fs::File::create(&abandoned)
        .and_then(|file| file.set_modified(two_days_ago))
        .expect("an old file");

    let (admin, api) = (free_port(), free_port());
    let url = test_url(test.name());
    let mut child = spawn_service_with(&url, admin, api, &nats_url(), Some(&root)).await;
    let ready = wait_for_readiness(&mut child, admin, 200, READY_TIMEOUT).await;
    assert!(ready.contains("data_exports"), "{ready}");
    assert!(!abandoned.exists());
    assert!(recent.exists());
    let (status, body) = http_get(api, "/v1/capabilities").expect("the listener answers");
    assert_eq!(status, 200);
    assert!(body.contains("social_export.receipt"), "{body}");

    send_sigterm(&child);
    let exited = wait_with_timeout(&mut child, SHUTDOWN_TIMEOUT).expect("no spawn error");
    assert_eq!(exited, Some(0));
    std::fs::remove_dir_all(&root).expect("the directory is removed");
    test.cleanup().await.expect("cleanup drops");
}

/// Edge reaches the product listener, so it must carry no operator route, and the operator plane
/// must carry no private read.
#[tokio::test]
async fn each_listener_serves_only_its_own_routes() {
    let test = TestDatabase::create().await.expect("a fresh test database");
    let (admin, api) = (free_port(), free_port());
    let mut child = spawn_service_on(&test_url(test.name()), admin, api, &nats_url()).await;
    wait_for_readiness(&mut child, admin, 200, READY_TIMEOUT).await;

    let (status, body) = http_get(api, "/v1/threads/posts").expect("the product listener answers");
    assert_eq!(status, 401, "{body}");
    assert!(body.contains("threads.request.unauthenticated"), "{body}");
    // The refusal of another method, not the unknown route that a peer beyond this host gets.
    let (status, body) =
        http_get(api, "/internal/library/restatements").expect("the product listener answers");
    assert_eq!(status, 405, "{body}");
    for path in ["/metrics", "/health/ready", "/version"] {
        let (status, _) = http_get(api, path).expect("the product listener answers");
        assert_eq!(status, 404, "{path}");
    }
    let (status, _) = http_get(admin, "/v1/threads/posts").expect("the operator plane answers");
    assert_eq!(status, 404);

    send_sigterm(&child);
    let exited = wait_with_timeout(&mut child, READY_TIMEOUT).expect("no wait error");
    assert_eq!(exited, Some(0), "both listeners drain on SIGTERM");
    test.cleanup().await.expect("cleanup drops");
}

#[tokio::test]
async fn missing_database_url_refuses_startup() {
    let port = free_port();
    let mut child = Command::new(BIN)
        .env(
            "RATATOSKR__ADMIN__LISTEN_ADDRESS",
            format!("127.0.0.1:{port}"),
        )
        .env_remove("RATATOSKR__STORAGE__DATABASE_URL")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the service binary spawns");

    let exited = wait_with_timeout(&mut child, READY_TIMEOUT).expect("no spawn error");
    assert_ne!(
        exited,
        Some(0),
        "a process without its database must refuse to start"
    );
    let _ = child.kill();
    let _ = child.wait();
}

/// A TCP forwarder in front of the test broker that can be torn down, standing in for a broker
/// that dies while the service is up.
struct BrokerProxy {
    address: std::net::SocketAddr,
    tasks: tokio::task::JoinSet<()>,
}

/// Relays one client connection to the upstream broker until either side closes.
async fn forward(mut inbound: tokio::net::TcpStream, upstream: String) {
    if let Ok(mut outbound) = tokio::net::TcpStream::connect(&upstream).await {
        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
    }
}

impl BrokerProxy {
    #[expect(
        clippy::expect_used,
        reason = "boot-test helper: a failed step is a failed test"
    )]
    async fn start(upstream_url: &str, port: u16) -> Self {
        let upstream = upstream_url.trim_start_matches("nats://").to_owned();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("the loopback port is free");
        let address = listener.local_addr().expect("a bound address");
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((inbound, _peer)) = listener.accept().await {
                let upstream = upstream.clone();
                connections.spawn(forward(inbound, upstream));
            }
        });
        Self { address, tasks }
    }

    fn url(&self) -> String {
        format!("nats://{}", self.address)
    }

    /// Closes the listener and every forwarded connection.
    async fn kill(mut self) {
        self.tasks.shutdown().await;
    }
}

/// Polls readiness until it answers `status`, and returns the last body.
async fn wait_for_readiness(child: &mut Child, port: u16, status: u16, limit: Duration) -> String {
    wait_for_check(child, port, status, "", limit).await
}

/// Polls readiness until it answers `status` with `check` in its body. The checks change one after
/// the other, so the first answer with that status can still be without it.
async fn wait_for_check(
    child: &mut Child,
    port: u16,
    status: u16,
    check: &str,
    limit: Duration,
) -> String {
    let deadline = Instant::now() + limit;
    loop {
        assert_running(child, port);
        let answer = http_get(port, "/health/ready");
        if let Some((_, body)) = answer
            .as_ref()
            .filter(|(seen, body)| *seen == status && body.contains(check))
        {
            return body.clone();
        }
        assert!(
            Instant::now() < deadline,
            "readiness did not become {status} with {check:?}: {answer:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_lost_bus_withdraws_readiness_and_the_process_recovers_when_it_returns() {
    let test = TestDatabase::create().await.expect("a prepared database");
    let url = test_url(test.name());
    let (admin, api) = (free_port(), free_port());
    let proxy = BrokerProxy::start(&nats_url(), 0).await;
    let (bus_url, bus_port) = (proxy.url(), proxy.address.port());
    let mut child = spawn_service_on(&url, admin, api, &bus_url).await;
    wait_for_readiness(&mut child, admin, 200, READY_TIMEOUT).await;

    proxy.kill().await;
    // The stopped consumer names itself.
    let stopped = r#"{"name":"threads_browser_capture","state":"fail","reason":"restarting"}"#;
    wait_for_check(&mut child, admin, 503, stopped, BUS_LOSS_TIMEOUT).await;
    let (status, _) = http_get(api, "/v1/threads/posts").expect("the read routes still answer");
    assert_eq!(status, 401, "a lost bus does not end the product listener");

    let _proxy = BrokerProxy::start(&nats_url(), bus_port).await;
    wait_for_readiness(&mut child, admin, 200, READY_TIMEOUT).await;
    assert!(
        child.try_wait().expect("the child can be polled").is_none(),
        "the same process recovered"
    );
    send_sigterm(&child);
    let exited = wait_with_timeout(&mut child, SHUTDOWN_TIMEOUT).expect("no wait error");
    assert_eq!(exited, Some(0));
    test.cleanup().await.expect("cleanup drops");
}

#[cfg(unix)]
#[tokio::test]
async fn a_service_that_starts_before_the_bus_serves_reads_and_stops_cleanly() {
    let test = TestDatabase::create().await.expect("a prepared database");
    let (admin, api, bus) = (free_port(), free_port(), free_port());
    let bus_url = format!("nats://127.0.0.1:{bus}");
    let mut child = spawn_service_on(&test_url(test.name()), admin, api, &bus_url).await;

    let deadline = Instant::now() + READY_TIMEOUT;
    let mut body = String::new();
    while Instant::now() < deadline && !body.contains("disconnected") {
        assert_running(&mut child, admin);
        body = http_get(admin, "/health/ready").map_or_else(String::new, |(status, body)| {
            assert_eq!(status, 503, "{body}");
            body
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        body.contains("{\"name\":\"bus\",\"state\":\"fail\",\"reason\":\"disconnected\"}"),
        "{body}"
    );
    let (status, _) = http_get(api, "/v1/threads/posts").expect("the read routes answer");
    assert_eq!(status, 401);

    send_sigterm(&child);
    let exited = wait_with_timeout(&mut child, SHUTDOWN_TIMEOUT).expect("no wait error");
    assert_eq!(
        exited,
        Some(0),
        "a stop before the first connection is clean"
    );
    test.cleanup().await.expect("cleanup drops");
}

/// The key/value pairs of a systemd `EnvironmentFile`: one `KEY=value` per line, `#` comments and
/// blank lines skipped, no quoting.
fn environment_file_entries(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

#[test]
fn the_shipped_example_loads() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../deploy/systemd/threads.conf.example");
    let text = std::fs::read_to_string(&path).expect("deploy/systemd/threads.conf.example ships");
    let entries = environment_file_entries(&text);
    let shipped = |key: &str| {
        entries
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value.as_str())
    };

    // The values the loader would only see as "absolute", read from the shipped text itself.
    assert_eq!(
        shipped("RATATOSKR__BUS__NKEY_SEED_PATH"),
        Some("/etc/ratatoskr/threads.nkey"),
        "the seed lives at the path every service's table row names"
    );
    assert_eq!(
        shipped("RATATOSKR__API__LISTEN_ADDRESS"),
        Some("127.0.0.1:8101"),
        "Edge proxies /v1/threads to this port"
    );
    assert_eq!(
        shipped("RATATOSKR__STORAGE__DATABASE_URL"),
        Some("postgres://ratatoskr_threads:CHANGE-ME@127.0.0.1:5432/ratatoskr"),
        "the service connects as its own role to the one shared database, and the secret is a placeholder"
    );
    let role_file = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/postgres/role.sql"),
    )
    .expect("deploy/postgres/role.sql ships");
    assert!(
        role_file.contains("create role ratatoskr_threads login;"),
        "the role file creates the role the example names"
    );
    assert!(
        role_file.contains("grant connect, create on database ratatoskr to ratatoskr_threads;"),
        "the role may connect to and create its schema in the shared database"
    );

    // Substitute temporary locations for the paths a build machine does not have.
    let scratch = std::env::temp_dir().join(format!(
        "ratatoskr-threads-example-{}",
        uuid::Uuid::now_v7()
    ));
    let seed = scratch.join("threads.nkey");
    std::fs::create_dir_all(&scratch).expect("a scratch directory");
    std::fs::write(&seed, "SUA-placeholder-not-a-real-seed\n").expect("a scratch seed file");
    let substituted: Vec<(String, String)> = entries
        .iter()
        .map(|(key, value)| {
            let value = match key.as_str() {
                "RATATOSKR__BUS__NKEY_SEED_PATH" => seed.display().to_string(),
                _ => value.clone(),
            };
            (key.clone(), value)
        })
        .collect();

    let loaded = ratatoskr_threads_archive::Config::from_environment(substituted);
    std::fs::remove_dir_all(&scratch).expect("the scratch directory is removed");
    let config = loaded.expect("the shipped example is a valid configuration");

    assert_eq!(config.admin.listen_address.to_string(), "127.0.0.1:9084");
    assert!(
        config.bus.url.starts_with("nats://"),
        "the bus is configured"
    );
    assert_eq!(config.bus.nkey_seed_path.as_deref(), Some(seed.as_path()));
    assert!(
        config.storage.database_url.is_some(),
        "the database is configured"
    );
}
