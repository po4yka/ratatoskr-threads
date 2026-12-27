#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Domain library for the Ratatoskr Threads bounded context.
//!
//! The foundation owns process configuration, telemetry bootstrap, and
//! application of the first-version `threads_archive` schema. Explicit-capture
//! intake lives in the `capture` module, and the own posts of a connected
//! account in `account_sync`.

/// The scheduled reading of the own posts of a connected account.
pub mod account_sync;
/// The deletion of raw evidence that nothing refers to any more.
pub mod blob_deletion;
/// Contract validation and durable intake for Platform-routed browser captures.
pub mod browser_capture_command;
/// Transactional inbox intake for Platform-routed browser captures.
pub mod browser_capture_inbox;
/// Provenance semantics: the capability matrix, acquisition modes and their
/// authority ceilings, and the upstream-versus-preservation boundary.
pub mod capability;
/// Explicit capture intake: validated requests and stored capture records.
pub mod capture;
pub(crate) mod capture_reporting;
pub mod config;
/// The encryption of the stored provider token.
pub mod credential_cipher;
/// Safe Data Export archive receipt, inspection, parsing, and reconciliation.
pub mod data_export;
/// Deterministic parser-version reprocessing over retained immutable exports.
pub mod data_export_reprocessing;
/// The owned `PostgreSQL` pool and the embedded `threads_archive` schema.
pub mod database;
/// Consumption of Knowledge's acknowledgement of a removal fact.
pub mod deletion_acks;
/// Privacy-safe observational linkage to completed Knowledge analyses.
pub mod knowledge;
/// The posts and data exports of one owner, as the read routes show them.
pub mod library;
/// The bus connection, its durables and the supervised tasks that use them.
pub mod nats;
pub(crate) mod notifications;
/// The connection of a Threads account: the authorization and the stored grant.
pub mod oauth;
/// The outbox and the inbox on `ratatoskr-service-runtime`, and the upkeep of the outbox.
pub mod outbox;
pub mod permalink;
/// Closed owned-data inventory and owner privacy-deletion classifications.
pub mod privacy_deletion;
pub(crate) mod publishing;
/// The content-addressed directory of raw evidence.
pub mod raw_objects;
/// The state machine that keeps a removal fact until Knowledge acknowledges it.
pub mod removal_acknowledgement;
/// The present snapshot of one source, stated to Knowledge again on request.
pub mod restatement;
/// Structured logs and the Prometheus registry.
pub mod telemetry;
/// The client of the official Threads API.
pub mod threads_api;

pub use config::{
    AdminConfig, ApiConfig, BusConfig, Config, ConfigError, Limits, StorageConfig, TelemetryConfig,
    ThreadsAppConfig, TombstoneConfig,
};
pub use database::{Database, PersistenceError};
pub use telemetry::{TelemetryError, TelemetryGuard, init_telemetry};

#[cfg(feature = "test-support")]
pub mod test_support;
