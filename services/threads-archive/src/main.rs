#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Ratatoskr Threads Archive service process.
//!
//! Sequence, in this order and no other: load configuration, install
//! telemetry, refuse to start without a database, connect, apply the schema,
//! bind the operator and the product listener — then serve until SIGTERM or SIGINT and drain within
//! the configured bound. The supervised tasks run beside the listeners: a task that stops withdraws
//! readiness and starts again, and the tasks of the bus start with the first connection to it.
//!
//! Exit codes: `0` clean run; `1` runtime startup failure; `78`
//! (`EX_CONFIG`) configuration unreadable or invalid.

use std::future::IntoFuture as _;
use std::io::Write as _;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use ratatoskr_service_runtime::{BoxError, Component, Readiness, Supervisor, connect_when_up};
use secrecy::ExposeSecret as _;

use ratatoskr_threads_archive::account_sync::OwnPosts;
use ratatoskr_threads_archive::data_export::DataExports;
use ratatoskr_threads_archive::data_export_reprocessing::{
    ReprocessClassification, ReprocessInput, ReprocessReport, ReprocessingStore,
    SUPPORTED_REPROCESSING_PARSER,
};
use ratatoskr_threads_archive::nats;
use ratatoskr_threads_archive::oauth::AccountStore;
use ratatoskr_threads_archive::raw_objects::RawObjectStore;
use ratatoskr_threads_archive::telemetry::SERVICE_NAME;
use ratatoskr_threads_archive::threads_api::ThreadsApi;
use ratatoskr_threads_archive::{BusConfig, Config, Database};
use ratatoskr_threads_archive_service::{RuntimeState, connection};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// How often the prober copies the database answer into the readiness facts.
///
/// Long enough that the probe is not itself load; short enough that a
/// readiness state is never more than one scrape interval stale.
const DATABASE_PROBE_INTERVAL: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if arguments
        .first()
        .is_some_and(|argument| argument == "reprocess-export")
    {
        return reprocess_export(&arguments);
    }
    if std::env::args().nth(1).as_deref() == Some("check-config") {
        return check_config();
    }
    if let Some(command @ ("connect" | "disconnect")) = arguments.first().map(String::as_str) {
        return change_connection(command, &arguments);
    }
    match tokio_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(exit) => exit,
    }
}

/// `<binary> connect <user-uuid>` and `<binary> disconnect <user-uuid>`.
fn change_connection(command: &str, arguments: &[String]) -> ExitCode {
    let [_, user] = arguments else {
        eprintln!("usage: ratatoskr-threads-archive {command} <user-uuid>");
        return ExitCode::from(2);
    };
    let Ok(user) = user.parse::<Uuid>() else {
        eprintln!("{SERVICE_NAME}: the user must be a UUID");
        return ExitCode::from(2);
    };
    let config = match Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{SERVICE_NAME}: {error}");
            return ExitCode::from(78);
        }
    };
    match run_connection_command(command == "connect", &config, user) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{SERVICE_NAME}: {command} failed: {error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn run_connection_command(
    connect: bool,
    config: &Config,
    user: Uuid,
) -> Result<(), BoxError> {
    let url = config
        .storage
        .database_url
        .as_ref()
        .ok_or("RATATOSKR__STORAGE__DATABASE_URL is required")?;
    let database = Database::connect(url.expose_secret(), 2, Duration::from_secs(5)).await?;
    database.apply_schema().await?;
    let output = std::io::stdout();
    if connect {
        let api = ThreadsApi::official()?;
        let input = std::io::stdin().lock();
        connection::connect(&database, &config.threads_app, &api, user, input, output).await?;
    } else {
        connection::disconnect(&database, user, output).await?;
    }
    database.close().await;
    Ok(())
}

/// The reader of the own posts, or `None` when no app is configured.
fn own_posts(config: &Config, database: &Database) -> Result<Option<OwnPosts>, BoxError> {
    let Some(root) = &config.storage.raw_object_root else {
        return Ok(None);
    };
    if config.threads_app.token_key_path.is_none() {
        return Ok(None);
    }
    let accounts = AccountStore::new(
        database.clone(),
        connection::token_cipher(&config.threads_app)?,
    );
    Ok(Some(OwnPosts::new(
        database.clone(),
        accounts,
        ThreadsApi::official()?,
        RawObjectStore::new(root),
    )))
}

/// The Data Exports, or `None` when there is no place for their archives.
fn data_exports(config: &Config, database: &Database) -> Option<DataExports> {
    let root = config.storage.raw_object_root.as_ref()?;
    Some(DataExports::new(
        database.clone(),
        RawObjectStore::new(root),
    ))
}

/// Starts the tasks that need the raw evidence, and returns the Data Exports for their receipt.
fn spawn_archive_tasks(
    tasks: &mut Supervisor,
    own_posts: Option<OwnPosts>,
    exports: Option<DataExports>,
) -> Option<DataExports> {
    spawn_own_posts(tasks, own_posts);
    let task = Arc::new(exports.clone()?);
    tasks.spawn("data_exports", move |attempt| {
        let task = Arc::clone(&task);
        async move { task.keep_importing(attempt).await }
    });
    exports
}

fn spawn_own_posts(tasks: &mut Supervisor, own_posts: Option<OwnPosts>) {
    let Some(own_posts) = own_posts.map(Arc::new) else {
        return;
    };
    tasks.spawn("own_posts", move |attempt| {
        let own_posts = Arc::clone(&own_posts);
        async move { own_posts.keep_reading(attempt).await }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReprocessMode {
    DryRun,
    Apply,
}

#[derive(Debug, Clone, Copy)]
struct ReprocessCommand {
    mode: ReprocessMode,
    owner: Uuid,
    export_run_id: Uuid,
    operation_id: Option<Uuid>,
}

fn reprocess_export(arguments: &[String]) -> ExitCode {
    let command = match parse_reprocess_command(arguments) {
        Ok(command) => command,
        Err(message) => {
            eprintln!(
                "{SERVICE_NAME}: {message}\nusage: ratatoskr-threads-archive reprocess-export dry-run --owner UUID --run-id UUID --parser TOKEN\n       ratatoskr-threads-archive reprocess-export apply --owner UUID --run-id UUID --parser TOKEN --operation-id UUID"
            );
            return ExitCode::from(2);
        }
    };
    let config = match Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{SERVICE_NAME}: {error}");
            return ExitCode::from(78);
        }
    };
    let Some(database_url) = config.storage.database_url.as_ref() else {
        eprintln!("{SERVICE_NAME}: reprocess-export requires RATATOSKR__STORAGE__DATABASE_URL");
        return ExitCode::from(78);
    };
    run_reprocess_export(command, database_url.expose_secret())
}

fn parse_reprocess_command(arguments: &[String]) -> Result<ReprocessCommand, &'static str> {
    if arguments.first().map(String::as_str) != Some("reprocess-export") {
        return Err("invalid reprocess-export command");
    }
    let mode = match arguments.get(1).map(String::as_str) {
        Some("dry-run") => ReprocessMode::DryRun,
        Some("apply") => ReprocessMode::Apply,
        _ => return Err("mode must be dry-run or apply"),
    };
    let mut owner = None;
    let mut export_run_id = None;
    let mut parser = None;
    let mut operation_id = None;
    let mut index = 2;
    while index < arguments.len() {
        let flag = arguments
            .get(index)
            .map(String::as_str)
            .ok_or("invalid reprocess-export flag")?;
        let value = arguments
            .get(index + 1)
            .ok_or("every flag requires one value")?;
        match flag {
            "--owner" if owner.is_none() => {
                owner = Some(value.parse().map_err(|_| "--owner must be a UUID")?);
            }
            "--run-id" if export_run_id.is_none() => {
                export_run_id = Some(value.parse().map_err(|_| "--run-id must be a UUID")?);
            }
            "--parser" if parser.is_none() => parser = Some(value.as_str()),
            "--operation-id" if operation_id.is_none() => {
                operation_id = Some(value.parse().map_err(|_| "--operation-id must be a UUID")?);
            }
            _ => return Err("unknown or duplicate reprocess-export flag"),
        }
        index += 2;
    }
    if parser != Some(SUPPORTED_REPROCESSING_PARSER) {
        return Err("--parser is not registered");
    }
    if mode == ReprocessMode::DryRun && operation_id.is_some() {
        return Err("dry-run does not accept --operation-id");
    }
    if mode == ReprocessMode::Apply && operation_id.is_none() {
        return Err("apply requires --operation-id");
    }
    Ok(ReprocessCommand {
        mode,
        owner: owner.ok_or("--owner is required")?,
        export_run_id: export_run_id.ok_or("--run-id is required")?,
        operation_id,
    })
}

#[tokio::main]
async fn run_reprocess_export(command: ReprocessCommand, database_url: &str) -> ExitCode {
    let database = match Database::connect(database_url, 2, Duration::from_secs(5)).await {
        Ok(database) => database,
        Err(error) => {
            eprintln!("{SERVICE_NAME}: reprocess-export database connection failed: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = database.apply_schema().await {
        eprintln!("{SERVICE_NAME}: reprocess-export schema check failed: {error}");
        return ExitCode::FAILURE;
    }
    let (inputs, state_fingerprint) = match load_reprocessing_inputs(&database, command).await {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!("{SERVICE_NAME}: reprocess-export receipt load failed: {error}");
            database.close().await;
            return ExitCode::FAILURE;
        }
    };
    let store = ReprocessingStore::new(&database);
    let rendered = match command.mode {
        ReprocessMode::DryRun => match store
            .dry_run(
                command.owner,
                command.export_run_id,
                &inputs,
                &state_fingerprint,
            )
            .await
        {
            Ok(report) => render_cli_report("dry-run", command, &report, None),
            Err(error) => {
                eprintln!("{SERVICE_NAME}: reprocess-export dry-run failed: {error}");
                database.close().await;
                return ExitCode::FAILURE;
            }
        },
        ReprocessMode::Apply => match store
            .apply_chunk(
                command.owner,
                command.export_run_id,
                command.operation_id.unwrap_or(Uuid::nil()),
                &inputs,
                &state_fingerprint,
                usize::MAX,
            )
            .await
        {
            Ok(outcome) => render_cli_report(
                "apply",
                command,
                &outcome.report,
                Some((outcome.reprocessing_run_id, outcome.completed)),
            ),
            Err(error) => {
                eprintln!("{SERVICE_NAME}: reprocess-export apply failed: {error}");
                database.close().await;
                return ExitCode::FAILURE;
            }
        },
    };
    database.close().await;
    match write_json_stdout(&rendered) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{SERVICE_NAME}: reprocess-export stdout failed: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn load_reprocessing_inputs(
    database: &Database,
    command: ReprocessCommand,
) -> Result<(Vec<ReprocessInput>, String), sqlx::Error> {
    let archive_hash: Vec<u8> = sqlx::query_scalar(
        "select archive_hash from threads_archive.export_runs \
         where run_id = $1 and user_ref = $2 and detected_version is not null",
    )
    .bind(command.export_run_id)
    .bind(command.owner)
    .fetch_one(database.pool())
    .await?;
    let records: Vec<(Uuid, String)> = sqlx::query_as(
        "select record_id, record_kind from threads_archive.export_records \
         where run_id = $1 order by record_id",
    )
    .bind(command.export_run_id)
    .fetch_all(database.pool())
    .await?;
    let inputs = records
        .into_iter()
        .map(|(record_id, record_kind)| {
            Ok(ReprocessInput {
                item_key: record_id.to_string(),
                classification: classification(&record_kind)?,
                prospective_digest: None,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    let state_fingerprint = archive_hash.iter().fold(String::new(), |mut output, byte| {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
        output
    });
    if state_fingerprint.len() != 64 {
        return Err(sqlx::Error::Protocol(
            "archive hash is not a SHA-256 digest".to_owned(),
        ));
    }
    Ok((inputs, state_fingerprint))
}

fn classification(value: &str) -> Result<ReprocessClassification, sqlx::Error> {
    let classification = match value {
        "normalized" => ReprocessClassification::Normalized,
        "unknown_record" => ReprocessClassification::UnknownRecord,
        "unknown_section" => ReprocessClassification::UnknownSection,
        "conflict" => ReprocessClassification::Conflict,
        "warning" => ReprocessClassification::Warning,
        _ => {
            return Err(sqlx::Error::Protocol(
                "unregistered retained export record kind".to_owned(),
            ));
        }
    };
    Ok(classification)
}

fn render_cli_report(
    mode: &str,
    command: ReprocessCommand,
    report: &ReprocessReport,
    applied: Option<(Uuid, bool)>,
) -> serde_json::Value {
    let items = report
        .items
        .iter()
        .map(|item| {
            serde_json::json!({
                "item_key": item.item_key,
                "classification": item.classification.wire_name(),
                "digest": item.digest,
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "mode": mode,
        "owner": command.owner,
        "export_run_id": command.export_run_id,
        "parser_version": SUPPORTED_REPROCESSING_PARSER,
        "operation_id": command.operation_id,
        "reprocessing_run_id": applied.map(|value| value.0),
        "completed": applied.map(|value| value.1),
        "report": {
            "items": items,
            "counts": report.counts,
            "warnings": report.warnings,
            "conflicts": report.conflicts,
            "plan_fingerprint": report.plan_fingerprint,
            "state_fingerprint": report.state_fingerprint,
        }
    })
}

fn write_json_stdout(value: &serde_json::Value) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, value).map_err(std::io::Error::other)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

/// `<binary> check-config`: load and validate without binding anything.
///
/// Both outputs go to stderr: no subscriber exists yet, and a stray line on
/// stdout could be mistaken for a log record. The effective configuration is
/// safe to render because every secret member is redacted by type.
fn check_config() -> ExitCode {
    match Config::load() {
        Ok(config) => {
            eprintln!("{SERVICE_NAME}: configuration is valid.\n{config:#?}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{SERVICE_NAME}: {error}");
            ExitCode::from(78)
        }
    }
}

#[tokio::main]
async fn tokio_main() -> Result<(), ExitCode> {
    let config = match Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{SERVICE_NAME}: {error}");
            return Err(ExitCode::from(78));
        }
    };

    let guard = match ratatoskr_threads_archive::init_telemetry(&config.telemetry) {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("{SERVICE_NAME}: refusing to start; telemetry failed: {error}");
            return Err(ExitCode::FAILURE);
        }
    };
    tracing::info!(
        service_name = SERVICE_NAME,
        version = ratatoskr_threads_archive::telemetry::VERSION,
        git_sha = ratatoskr_threads_archive::telemetry::GIT_SHA,
        config = ?config,
        "startup"
    );

    // Refusing to start without a database is deliberate: every capability
    // this binary will ever offer reads the archive database, and a process
    // that started anyway would report itself ready and fail everything.
    let Some(database_url) = config.storage.database_url.as_ref() else {
        eprintln!("{SERVICE_NAME}: refusing to start without RATATOSKR__STORAGE__DATABASE_URL");
        return Err(ExitCode::FAILURE);
    };

    let database = Database::connect(
        database_url.expose_secret(),
        config.limits.database_connections,
        Duration::from_millis(config.limits.database_acquire_timeout_ms),
    )
    .await
    .map_err(|error| {
        tracing::error!(%error, "the database could not be reached");
        ExitCode::FAILURE
    })?;
    database.apply_schema().await.map_err(|error| {
        tracing::error!(%error, "the schema could not be applied");
        ExitCode::FAILURE
    })?;

    let own_posts = own_posts(&config, &database).map_err(|error| {
        tracing::error!(%error, "the own posts cannot be read with this configuration");
        ExitCode::from(78)
    })?;

    let readiness = Readiness::new();
    let bus = readiness.component("bus");
    let runtime = Arc::new(RuntimeState::new(readiness.clone()));
    let listener = bind(config.admin.listen_address, "operator").await?;
    let product_listener = bind(config.api.listen_address, "product").await?;

    // The first probe happens before readiness flips, so the process never
    // reports itself ready over an unverified dependency.
    let prober = spawn_database_prober(database.clone(), Arc::clone(&runtime));
    let stop = CancellationToken::new();
    let mut tasks = Supervisor::new(readiness, stop.clone());
    nats::spawn_outbox_upkeep(&mut tasks, &database, config.tombstone.resend_policy());
    let exports = spawn_archive_tasks(&mut tasks, own_posts, data_exports(&config, &database));
    runtime.mark_startup_complete();
    tracing::info!(
        admin = %config.admin.listen_address,
        api = %config.api.listen_address,
        "startup complete"
    );

    let metrics_handle = guard.metrics_handle();
    let server = serve(
        listener,
        product_listener,
        Arc::clone(&runtime),
        ratatoskr_threads_archive_service::product_router(database.clone(), exports),
        move || metrics_handle.render(),
        stop.clone(),
    );
    let window = Duration::from_millis(config.limits.shutdown_timeout_ms);
    let bus_tasks = run_bus_tasks(&mut tasks, &config.bus, &database, &bus, &stop);
    tokio::pin!(server);
    let stopped = tokio::select! {
        result = &mut server => result.and(Err("a listener stopped before the shutdown".into())),
        result = shutdown_signal() => result.map_err(Into::into),
        Err(error) = bus_tasks => Err(error),
    };
    // Readiness fails immediately. The listeners finish the requests they have, and each task its
    // unit of work, within one window.
    runtime.begin_draining();
    stop.cancel();
    let result = if stopped.is_ok() {
        let (listeners, drained) =
            tokio::join!(tokio::time::timeout(window, server), tasks.drain(window));
        listeners
            .map_err(|_elapsed| "a listener did not stop within the shutdown bound".into())
            .flatten()
            .and(drained.map_err(BoxError::from))
    } else {
        stopped.and(tasks.drain(window).await.map_err(Into::into))
    };
    prober.abort();
    database.close().await;

    match result {
        Ok(()) => {
            guard.shutdown();
            Ok(())
        }
        Err(error) => {
            tracing::error!(%error, "the service stopped abnormally");
            Err(ExitCode::FAILURE)
        }
    }
}

/// Connects to the bus when it is up and starts the relay and both consumers, then waits for the
/// shutdown. Until then the read routes are served and `component` reports `disconnected`.
async fn run_bus_tasks(
    tasks: &mut Supervisor,
    config: &BusConfig,
    database: &Database,
    component: &Component,
    stop: &CancellationToken,
) -> Result<(), BoxError> {
    let connected = connect_when_up(component, stop, || {
        Box::pin(nats::connect(&config.url, config.nkey_seed_path.as_deref()))
    })
    .await;
    if let Some(client) = connected {
        nats::spawn_bus_tasks(tasks, &client, database)?;
    }
    stop.cancelled().await;
    Ok(())
}

async fn bind(
    address: std::net::SocketAddr,
    plane: &'static str,
) -> Result<tokio::net::TcpListener, ExitCode> {
    tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| {
            tracing::error!(bind = %address, %plane, %error, "a listener could not bind");
            ExitCode::FAILURE
        })
}

/// Serves the operator plane and the product routes until `stop`, then finishes the open requests.
async fn serve(
    listener: tokio::net::TcpListener,
    product_listener: tokio::net::TcpListener,
    runtime: Arc<RuntimeState>,
    product: axum::Router,
    render_metrics: impl Fn() -> String + Send + Sync + 'static,
    stop: CancellationToken,
) -> Result<(), BoxError> {
    let serve_one = |listener, router: axum::Router| {
        // A route of the product listener answers only callers on this host, so it needs the peer.
        let service = router.into_make_service_with_connect_info::<std::net::SocketAddr>();
        axum::serve(listener, service)
            .with_graceful_shutdown(stop.clone().cancelled_owned())
            .into_future()
    };
    let admin = ratatoskr_threads_archive_service::admin_router(runtime, render_metrics);
    tokio::try_join!(
        serve_one(listener, admin),
        serve_one(product_listener, product)
    )?;
    Ok(())
}

/// Copies the database answer into readiness forever.
///
/// A separate loop because it answers a different question at a different
/// cadence than any request: this keeps `/health/ready` honest while adding
/// almost no load — one `select 1` per interval.
fn spawn_database_prober(
    database: Database,
    runtime: Arc<RuntimeState>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(DATABASE_PROBE_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            runtime.set_database_reachable(database.ping().await.is_ok());
        }
    })
}

#[cfg(unix)]
async fn shutdown_signal() -> std::io::Result<()> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = terminate.recv() => Ok(()),
        result = tokio::signal::ctrl_c() => result,
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}
