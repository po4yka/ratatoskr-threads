#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Process boundary for Ratatoskr Threads Archive: the runtime lifecycle
//! facts, the loopback operator router and the read routes of a user.
//!
//! - [`RuntimeState`] — the facts readiness is computed from, written by the
//!   boot sequence and its prober, read by every readiness request.
//! - [`admin_router`] — liveness, readiness, metrics and version, on the
//!   operator listener only.
//! - [`product_router`] — the read routes and the receipt of Data Exports, on the product
//!   listener only.
//!
//! Every admin response carries `Cache-Control: no-store`: a cached "ready"
//! is a routing decision made from stale data.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ratatoskr_service_runtime::{ComponentState, Readiness};
use serde::Serialize;

/// The operator commands that connect a Threads account and end its connection.
pub mod connection;
mod read_api;
mod receipt;
mod restatements;

pub use read_api::product_router;

/// No probe has asked the database yet.
const ABSENT: u8 = 0;
/// The database answered the last probe.
const UP: u8 = 1;
/// The database did not answer the last probe.
const DOWN: u8 = 2;

/// The deployable role this process serves, one of one.
pub const ROLE: &str = "archive";

/// Shared process lifecycle used by readiness computation.
///
/// Readiness is startup, drain and the components of the supervised tasks. A task that stops makes
/// its component fail until the supervisor has started it again. What the last database probe
/// found is only REPORTED in the check list: the tasks that need the database fail by themselves.
#[derive(Debug)]
pub struct RuntimeState {
    startup_complete: AtomicBool,
    draining: AtomicBool,
    database: AtomicU8,
    tasks: Readiness,
}

impl RuntimeState {
    /// A process that has bound nothing yet: readiness fails, liveness does not. `tasks` holds the
    /// components of the supervised tasks.
    #[must_use]
    pub const fn new(tasks: Readiness) -> Self {
        Self {
            startup_complete: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            database: AtomicU8::new(ABSENT),
            tasks,
        }
    }

    /// Configuration validated, telemetry installed, every configured
    /// listener bound. Set exactly once.
    pub fn mark_startup_complete(&self) {
        self.startup_complete.store(true, Ordering::Release);
    }

    /// A shutdown signal arrived. Readiness fails immediately; the listener
    /// stays open through the drain window.
    pub fn begin_draining(&self) {
        self.draining.store(true, Ordering::Release);
    }

    /// Record what the latest database probe found.
    ///
    /// Called by the prober, not by a request: a readiness probe must never
    /// open a connection, or a saturated pool would make the health check the
    /// thing that finishes it off.
    pub fn set_database_reachable(&self, reachable: bool) {
        self.database
            .store(if reachable { UP } else { DOWN }, Ordering::Release);
    }

    /// Whether new work may be routed to this process.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.startup_complete.load(Ordering::Acquire)
            && !self.draining.load(Ordering::Acquire)
            && self.tasks.is_ready()
    }

    /// The readiness checks, sorted by name so two consecutive bodies are
    /// byte-identical and `diff` stays usable at 03:00.
    ///
    /// A database that was never configured reports no database check at all:
    /// a passing check for something that does not exist is the readiness
    /// equivalent of an always-zero metric.
    #[must_use]
    pub fn checks(&self) -> Vec<Check> {
        let draining = self.draining.load(Ordering::Acquire);
        let started = self.startup_complete.load(Ordering::Acquire);
        let mut checks = vec![
            Check::new("drain", draining.then_some("shutdown_requested")),
            Check::new("startup", (!started).then_some("startup_incomplete")),
        ];
        let database = self.database.load(Ordering::Acquire);
        if database != ABSENT {
            let failure = (database == DOWN).then_some("dependency_unavailable");
            checks.push(Check::new("database", failure));
        }
        checks.extend(self.tasks.components().into_iter().map(|(name, state)| {
            let failure = match state {
                ComponentState::Ready => None,
                ComponentState::Down(reason) => Some(reason),
                _ => Some("unknown"),
            };
            Check::new(name, failure)
        }));
        checks.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        checks
    }
}

/// One readiness check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// The logical name of the subject: a fixed name of this service or of a supervised task,
    /// never a hostname, port, DSN or driver message.
    pub name: String,
    /// Whether the subject passes.
    pub state: CheckState,
    /// The fixed class of the failure. NEVER a formatted dependency error: a driver message can
    /// carry a host, a port and sometimes a password.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

impl Check {
    fn new(name: impl Into<String>, failure: Option<&'static str>) -> Self {
        Self {
            name: name.into(),
            state: if failure.is_none() {
                CheckState::Pass
            } else {
                CheckState::Fail
            },
            reason: failure,
        }
    }
}

/// Whether one check passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    /// The subject is healthy.
    Pass,
    /// The subject is not healthy.
    Fail,
}

/// The Prometheus text exposition format the `metrics` crate renders.
const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4";

struct AdminState {
    runtime: Arc<RuntimeState>,
    render_metrics: Box<dyn Fn() -> String + Send + Sync>,
}

/// Builds the loopback operator router.
pub fn admin_router(
    state: Arc<RuntimeState>,
    render_metrics: impl Fn() -> String + Send + Sync + 'static,
) -> Router {
    let state = Arc::new(AdminState {
        runtime: state,
        render_metrics: Box::new(render_metrics),
    });
    Router::new()
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
        .route("/metrics", get(metrics))
        .route("/version", get(version))
        .with_state(state)
        .layer(middleware::from_fn(no_store))
}

/// *This process's async runtime is scheduling tasks and the server answers.*
///
/// It consults nothing external, ever, and it answers 200 from bind until
/// exit INCLUDING throughout drain. Wiring liveness to a dependency converts
/// one database blip into a restart loop.
async fn live() -> Json<Liveness> {
    Json(Liveness {
        state: "live",
        role: ROLE,
    })
}

/// *Route new work to me.*
async fn ready(State(state): State<Arc<AdminState>>) -> Response {
    let ready = state.runtime.is_ready();
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(ReadinessBody {
            state: if ready { "ready" } else { "not_ready" },
            role: ROLE,
            checks: state.runtime.checks(),
        }),
    )
        .into_response()
}

/// Prometheus pull. One route calling the renderer closure: no second HTTP
/// server and no push gateway.
async fn metrics(State(state): State<Arc<AdminState>>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE)],
        (state.render_metrics)(),
    )
}

/// The build identity, kept on the operator plane so a build fingerprint is
/// never public.
async fn version() -> Json<Version> {
    Json(Version {
        service: ratatoskr_threads_archive::telemetry::SERVICE_NAME,
        role: ROLE,
        version: ratatoskr_threads_archive::telemetry::VERSION,
        git_sha: ratatoskr_threads_archive::telemetry::GIT_SHA,
        rust_version: ratatoskr_threads_archive::telemetry::RUST_VERSION,
    })
}

/// `Cache-Control: no-store` on every admin response, including bare 404s.
async fn no_store(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `GET /health/live`.
#[derive(Serialize)]
struct Liveness {
    /// Always `live`. The property is `state`, not `status`.
    state: &'static str,
    /// The deployable role.
    role: &'static str,
}

/// `GET /health/ready`.
#[derive(Serialize)]
struct ReadinessBody {
    /// `ready` | `not_ready`.
    state: &'static str,
    /// The deployable role.
    role: &'static str,
    /// Name-sorted, never a map, so two consecutive bodies are identical.
    checks: Vec<Check>,
}

/// `GET /version`.
#[allow(
    clippy::struct_field_names,
    reason = "the member names are the operator-facing JSON shape, not a naming choice"
)]
#[derive(Serialize)]
struct Version {
    /// The one wire identity of this bounded context.
    service: &'static str,
    /// The deployable role.
    role: &'static str,
    /// The crate version.
    version: &'static str,
    /// The build's git commit, or `unknown` outside a container build.
    git_sha: &'static str,
    /// The declared toolchain.
    rust_version: &'static str,
}
