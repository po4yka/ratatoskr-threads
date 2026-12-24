#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Domain library for the Ratatoskr Threads bounded context.
//!
//! The foundation owns process configuration, telemetry bootstrap, and
//! application of the first-version `threads_archive` schema. Account
//! connection, public resolution, and Data Export imports arrive with later
//! implementation plan items; explicit-capture intake lives in the `capture`
//! module.

/// Provenance semantics: the capability matrix, acquisition modes and their
/// authority ceilings, and the upstream-versus-preservation boundary.
pub mod account_sync;
/// Contract validation and durable intake for Platform-routed browser captures.
pub mod browser_capture_command;
/// Transactional inbox intake for Platform-routed browser captures.
pub mod browser_capture_inbox;
pub mod capability;
/// Explicit capture intake: validated requests, stored capture records, and
/// truthful unavailability observations.
pub mod capture;
pub(crate) mod capture_reporting;
/// Resolution of accepted captures through the public oEmbed surface, with bounded retry and
/// exactly-once terminal operation reports.
pub mod capture_resolution;
pub mod config;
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
/// Explicit policy for provider-media metadata, byte archival, and retention.
pub mod media_retention;
/// Provider-specific JetStream command consumption and transactional-outbox publication.
pub mod nats;
/// Official Threads OAuth credentials and account capability discovery.
pub mod oauth;
/// The outbox pump: fresh rows first, then unacknowledged removals published again.
pub mod outbox_relay;
pub mod permalink;
/// Closed owned-data inventory and owner privacy-deletion classifications.
pub mod privacy_deletion;
/// Supported public-resolution parsing and persistence.
pub mod public_resolution;
pub(crate) mod publishing;
/// Deterministic candidate selection and finite budget admission for public re-resolution.
pub mod re_resolution;
/// The reply, quote, and repost edge contract with its open relation-kind
/// grammar aligned to the published social contracts.
pub mod relation;
/// The state machine that keeps a removal fact until Knowledge acknowledges it.
pub mod removal_acknowledgement;
/// Structured logs and the Prometheus registry.
pub mod telemetry;

pub use config::{
    AdminConfig, ApiConfig, BusConfig, Config, ConfigError, Limits, PublicResolutionConfig,
    StorageConfig, TelemetryConfig, TombstoneConfig,
};
pub use database::{Database, PersistenceError};
pub use telemetry::{TelemetryError, TelemetryGuard, init_telemetry};

#[cfg(feature = "test-support")]
pub mod test_support;
