//! Process contract for explicit parser-version reprocessing modes.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "process assertions and disposable fixture setup"
)]

use ratatoskr_threads_archive::data_export_reprocessing::{
    SUPPORTED_REPROCESSING_EXPORT, SUPPORTED_REPROCESSING_PARSER,
};
use ratatoskr_threads_archive::test_support::{TestDatabase, admin_url, nats_url, raw_object_root};
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use uuid::Uuid;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_ratatoskr-threads-archive")
}

fn database_url(name: &str) -> String {
    let admin = admin_url();
    let (prefix, _) = admin.rsplit_once('/').expect("admin URL has database path");
    format!("{prefix}/{name}")
}

fn run(arguments: &[String], database_url: Option<&str>) -> Output {
    let mut command = Command::new(binary());
    command.args(arguments).env_clear();
    if let Some(database_url) = database_url {
        command
            .env("RATATOSKR__STORAGE__DATABASE_URL", database_url)
            .env("RATATOSKR__BUS__URL", nats_url())
            .env(
                "RATATOSKR__PUBLIC_RESOLUTION__RAW_OBJECT_ROOT",
                raw_object_root(),
            );
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().expect("service process runs");
    for _ in 0..400 {
        if child.try_wait().expect("process status reads").is_some() {
            return child
                .wait_with_output()
                .expect("service process output reads");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().expect("hung process is stopped");
    child
        .wait_with_output()
        .expect("stopped process output reads")
}

#[tokio::test]
async fn process_contract_separates_json_stdout_diagnostics_and_exit_codes() {
    let test = TestDatabase::create().await.expect("a fresh test database");
    let owner = Uuid::now_v7();
    let export_run_id = Uuid::now_v7();
    sqlx::query(
        "insert into threads_archive.export_runs \
         (run_id, user_ref, archive_hash, archive_blob_ref, archive_byte_size, detected_version, \
          parser_version, outcome, records_processed, finished_at) \
         values ($1, $2, $3, 'threads-archive/raw/sha256/process-fixture', 7, $4, $5, \
          'completed', 0, now())",
    )
    .bind(export_run_id)
    .bind(owner)
    .bind(vec![0x72_u8; 32])
    .bind(SUPPORTED_REPROCESSING_EXPORT)
    .bind(SUPPORTED_REPROCESSING_PARSER)
    .execute(test.database.pool())
    .await
    .expect("process fixture receipt stores");
    let database_url = database_url(test.name());
    let base = vec![
        "reprocess-export".to_owned(),
        "dry-run".to_owned(),
        "--owner".to_owned(),
        owner.to_string(),
        "--run-id".to_owned(),
        export_run_id.to_string(),
        "--parser".to_owned(),
        SUPPORTED_REPROCESSING_PARSER.to_owned(),
    ];

    let dry_run = run(&base, Some(&database_url));
    assert!(
        dry_run.status.success(),
        "dry-run stderr: {}",
        String::from_utf8_lossy(&dry_run.stderr)
    );
    assert_eq!(dry_run.stderr, [] as [u8; 0]);
    assert!(
        dry_run.stdout.ends_with(b"\n")
            && !dry_run.stdout[..dry_run.stdout.len() - 1].contains(&b'\n')
    );
    let dry_json: serde_json::Value =
        serde_json::from_slice(&dry_run.stdout).expect("one JSON document");
    assert_eq!(dry_json["mode"], "dry-run");

    let mut apply = base.clone();
    apply[1] = "apply".to_owned();
    apply.extend(["--operation-id".to_owned(), Uuid::now_v7().to_string()]);
    let apply = run(&apply, Some(&database_url));
    assert!(
        apply.status.success(),
        "apply stderr: {}",
        String::from_utf8_lossy(&apply.stderr)
    );
    assert_eq!(apply.stderr, [] as [u8; 0]);
    let apply_json: serde_json::Value =
        serde_json::from_slice(&apply.stdout).expect("one JSON document");
    assert_eq!(apply_json["mode"], "apply");

    let invalid = run(&["reprocess-export".to_owned(), "guess".to_owned()], None);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty() && !invalid.stderr.is_empty());

    let bad_configuration = run(&base, None);
    assert_eq!(bad_configuration.status.code(), Some(78));
    assert!(bad_configuration.stdout.is_empty() && !bad_configuration.stderr.is_empty());

    let operational = run(
        &base,
        Some("postgres://threads:threads@127.0.0.1:1/threads"),
    );
    assert_eq!(operational.status.code(), Some(1));
    assert!(operational.stdout.is_empty() && !operational.stderr.is_empty());

    let mut broken_pipe = Command::new(binary())
        .args(&base)
        .env_clear()
        .env("RATATOSKR__STORAGE__DATABASE_URL", &database_url)
        .env("RATATOSKR__BUS__URL", nats_url())
        .env(
            "RATATOSKR__PUBLIC_RESOLUTION__RAW_OBJECT_ROOT",
            raw_object_root(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("broken-pipe process starts");
    drop(broken_pipe.stdout.take());
    let broken_pipe = broken_pipe
        .wait_with_output()
        .expect("broken-pipe process exits");
    assert_eq!(broken_pipe.status.code(), Some(1));
    assert_ne!(broken_pipe.stderr, [] as [u8; 0]);

    test.cleanup().await.expect("cleanup must drop");
}
