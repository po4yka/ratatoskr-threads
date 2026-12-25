//! Process configuration read from `RATATOSKR__`-prefixed environment
//! variables.
//!
//! The key set is closed: every entry under the prefix must name a known
//! key and carry a valid value, and nothing is silently ignored. All entries
//! are examined so one load reports every violation found, never only the
//! first, and the report names keys and rules but never renders supplied
//! values — a value that reached an error message is a value that reached a
//! log aggregator.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use secrecy::SecretString;
use serde::Serialize;

use crate::removal_acknowledgement::ResendPolicy;

const ENV_PREFIX: &str = "RATATOSKR__";
const RESEND_AFTER_KEY: &str = "RATATOSKR__TOMBSTONE__RESEND_AFTER_SECONDS";
const RESEND_CAP_KEY: &str = "RATATOSKR__TOMBSTONE__RESEND_CAP_SECONDS";
const RAW_OBJECT_ROOT_KEY: &str = "RATATOSKR__STORAGE__RAW_OBJECT_ROOT";
const APP_ID_KEY: &str = "RATATOSKR__THREADS_APP__APP_ID";
const APP_SECRET_PATH_KEY: &str = "RATATOSKR__THREADS_APP__APP_SECRET_PATH";
const REDIRECT_URI_KEY: &str = "RATATOSKR__THREADS_APP__REDIRECT_URI";
const TOKEN_KEY_PATH_KEY: &str = "RATATOSKR__THREADS_APP__TOKEN_KEY_PATH";

/// Process configuration with finite built-in limits.
#[derive(Debug, Clone, Serialize)]
pub struct Config {
    /// Operator listener configuration.
    pub admin: AdminConfig,
    /// Product listener configuration.
    pub api: ApiConfig,
    /// Owned durable storage configuration.
    pub storage: StorageConfig,
    /// NATS configuration for provider-command consumption.
    pub bus: BusConfig,
    /// The registered app of the official Threads API. Without it no account can be connected.
    pub threads_app: ThreadsAppConfig,
    /// How long a removal fact waits for Knowledge's acknowledgement before it is published again.
    pub tombstone: TombstoneConfig,
    /// Telemetry pipeline configuration.
    pub telemetry: TelemetryConfig,
    /// Resource and shutdown limits.
    pub limits: Limits,
}

/// The registered app of the official Threads API: all four values, or none of them.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ThreadsAppConfig {
    /// The identifier of the app.
    pub app_id: Option<String>,
    /// The file with the secret of the app. Only the command `connect` reads it.
    pub app_secret_path: Option<PathBuf>,
    /// The registered address to which the browser is sent back. Nothing has to listen there.
    pub redirect_uri: Option<String>,
    /// The file with the key that seals the stored tokens: 64 hexadecimal digits.
    pub token_key_path: Option<PathBuf>,
}

/// The resend schedule of an unacknowledged `social.source.removed.v1` fact (XR-021
/// CONTRACTS.md R5-11).
#[derive(Debug, Clone, Serialize)]
pub struct TombstoneConfig {
    /// Seconds before the first republish; each later delay doubles. 30 to 86400.
    pub resend_after_seconds: u64,
    /// The longest delay between two republishes in seconds: at least the first delay, at most
    /// 604800.
    pub resend_cap_seconds: u64,
}

impl TombstoneConfig {
    /// The schedule in the form the outbox pump takes.
    #[must_use]
    pub const fn resend_policy(&self) -> ResendPolicy {
        ResendPolicy::new(
            Duration::from_secs(self.resend_after_seconds),
            Duration::from_secs(self.resend_cap_seconds),
        )
    }
}

/// The narrow NATS connection held by this service role.
#[derive(Debug, Clone, Serialize)]
pub struct BusConfig {
    /// A credential-free `nats://` or `tls://` endpoint.
    pub url: String,
    /// Optional path to this role's NATS nkey seed; the seed itself never enters config.
    pub nkey_seed_path: Option<PathBuf>,
}

/// Loopback-only operator listener configuration.
#[derive(Debug, Clone, Serialize)]
pub struct AdminConfig {
    /// Socket address for health, metrics, and version routes.
    pub listen_address: SocketAddr,
}

/// Loopback-only product listener configuration.
#[derive(Debug, Clone, Serialize)]
pub struct ApiConfig {
    /// Socket address for the read routes that Edge proxies.
    pub listen_address: SocketAddr,
}

/// `PostgreSQL` storage locations owned by this service.
#[derive(Clone, Serialize)]
pub struct StorageConfig {
    /// Archive `PostgreSQL` connection URL. Absent until configured; there is
    /// deliberately no default that is not either wrong or a secret in the
    /// source tree.
    #[serde(skip_serializing)]
    pub database_url: Option<SecretString>,
    /// The directory of the raw evidence: the answers of the official API.
    pub raw_object_root: Option<PathBuf>,
}

impl std::fmt::Debug for StorageConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StorageConfig")
            .field("database_url", &"[REDACTED]")
            .field("raw_object_root", &self.raw_object_root)
            .finish()
    }
}

/// Telemetry pipeline configuration.
#[derive(Debug, Clone, Serialize)]
pub struct TelemetryConfig {
    /// Structured log filter expression.
    pub log_filter: String,
}

/// Finite limits used by the process foundation.
#[derive(Debug, Clone, Serialize)]
pub struct Limits {
    /// Maximum database connections.
    pub database_connections: u32,
    /// Maximum wait for a database connection.
    pub database_acquire_timeout_ms: u64,
    /// Maximum graceful shutdown duration.
    pub shutdown_timeout_ms: u64,
}

/// One configuration violation. The offending key and the rule it broke, and
/// never the supplied value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The environment variable key.
    pub key: String,
    /// The rule the value violated.
    pub rule: &'static str,
}

/// Configuration loading failure carrying every violation found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// Every violation found, in first-seen order.
    pub violations: Vec<Violation>,
}

impl ConfigError {
    fn new(key: &str, rule: &'static str) -> Self {
        Self {
            violations: vec![Violation {
                key: key.to_owned(),
                rule,
            }],
        }
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "configuration is invalid")?;
        for violation in &self.violations {
            write!(formatter, "\n  {} {}", violation.key, violation.rule)?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Loads the current process environment.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] carrying every violation found.
    pub fn load() -> Result<Self, ConfigError> {
        let mut entries = Vec::new();
        for (key, value) in std::env::vars_os() {
            let Some(key) = key.into_string().ok() else {
                continue;
            };
            if !key.starts_with(ENV_PREFIX) {
                continue;
            }
            let Ok(value) = value.into_string() else {
                return Err(ConfigError::new(&key, "must contain Unicode text"));
            };
            entries.push((key, value));
        }

        Self::from_environment(entries)
    }

    /// Loads configuration from prefixed environment entries.
    ///
    /// Every entry under [`ENV_PREFIX`] must name a known key and carry a
    /// valid value; nothing is silently ignored. All entries are examined so
    /// one load reports every violation found, never only the first.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] carrying every violation found.
    pub fn from_environment<I, K, V>(entries: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut violations = Vec::new();
        let mut config = Self::default();
        for (key, value) in entries {
            let key = key.as_ref();
            if !key.starts_with(ENV_PREFIX) {
                continue;
            }
            apply_entry(&mut config, key, value.as_ref(), &mut violations);
        }
        if config.bus.url.is_empty() {
            violations.push(Violation {
                key: "RATATOSKR__BUS__URL".to_owned(),
                rule: "is required for the Threads command consumer",
            });
        }

        violations.extend(missing_app_keys(&config, &violations));

        // The cap is only compared when both keys were accepted, so one bad value is reported once.
        let tombstone = &config.tombstone;
        if tombstone.resend_cap_seconds < tombstone.resend_after_seconds
            && !violations.iter().any(|violation| {
                violation.key == RESEND_CAP_KEY || violation.key == RESEND_AFTER_KEY
            })
        {
            violations.push(Violation {
                key: RESEND_CAP_KEY.to_owned(),
                rule: "must be at least the resend delay",
            });
        }

        if violations.is_empty() {
            Ok(config)
        } else {
            Err(ConfigError { violations })
        }
    }
}

fn apply_entry(config: &mut Config, key: &str, value: &str, violations: &mut Vec<Violation>) {
    let refused = |rule: &'static str| Violation {
        key: key.to_owned(),
        rule,
    };
    match key {
        "RATATOSKR__ADMIN__LISTEN_ADDRESS" => match value.parse::<SocketAddr>() {
            Ok(address) if address.ip().is_loopback() && address.port() != 0 => {
                config.admin.listen_address = address;
            }
            Ok(_) => violations.push(refused("must be a loopback address with a port")),
            Err(_) => violations.push(refused("must be a socket address")),
        },
        "RATATOSKR__API__LISTEN_ADDRESS" => match value.parse::<SocketAddr>() {
            Ok(address) if address.ip().is_loopback() && address.port() != 0 => {
                config.api.listen_address = address;
            }
            Ok(_) => violations.push(refused("must be a loopback address with a port")),
            Err(_) => violations.push(refused("must be a socket address")),
        },
        "RATATOSKR__STORAGE__DATABASE_URL" => {
            match value.parse::<sqlx::postgres::PgConnectOptions>() {
                Ok(_) => {
                    config.storage.database_url = Some(SecretString::from(value));
                }
                Err(_) => violations.push(refused(
                    "must be a PostgreSQL connection URL naming user, password, host, and database",
                )),
            }
        }
        "RATATOSKR__BUS__URL" => {
            if valid_bus_url(value) {
                value.clone_into(&mut config.bus.url);
            } else {
                violations.push(refused("must be a credential-free nats:// or tls:// URL"));
            }
        }
        "RATATOSKR__BUS__NKEY_SEED_PATH" => {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                config.bus.nkey_seed_path = Some(path);
            } else {
                violations.push(refused("must be an absolute path to a readable nkey seed"));
            }
        }
        RAW_OBJECT_ROOT_KEY => match absolute(value) {
            Some(path) => config.storage.raw_object_root = Some(path),
            None => violations.push(refused("must be an absolute path to a directory")),
        },
        APP_ID_KEY | APP_SECRET_PATH_KEY | REDIRECT_URI_KEY | TOKEN_KEY_PATH_KEY => {
            violations.extend(
                set_app_entry(&mut config.threads_app, key, value)
                    .err()
                    .map(refused),
            );
        }
        RESEND_AFTER_KEY => match parse_in_range(value, 30, 86_400) {
            Ok(parsed) => config.tombstone.resend_after_seconds = parsed,
            Err(()) => violations.push(refused("must be between 30 and 86400 seconds")),
        },
        RESEND_CAP_KEY => match parse_in_range(value, 1, 604_800) {
            Ok(parsed) => config.tombstone.resend_cap_seconds = parsed,
            Err(()) => violations.push(refused("must be at most 604800 seconds")),
        },
        "RATATOSKR__TELEMETRY__LOG_FILTER" => {
            if value.trim().is_empty() {
                violations.push(refused("must be a non-empty tracing filter expression"));
            } else {
                value.clone_into(&mut config.telemetry.log_filter);
            }
        }
        "RATATOSKR__LIMITS__DATABASE_CONNECTIONS" => match parse_positive::<u32>(value) {
            Ok(parsed) => config.limits.database_connections = parsed,
            Err(rule) => violations.push(refused(rule)),
        },
        "RATATOSKR__LIMITS__DATABASE_ACQUIRE_TIMEOUT_MS" => match parse_positive::<u64>(value) {
            Ok(parsed) => config.limits.database_acquire_timeout_ms = parsed,
            Err(rule) => violations.push(refused(rule)),
        },
        "RATATOSKR__LIMITS__SHUTDOWN_TIMEOUT_MS" => match parse_positive::<u64>(value) {
            Ok(parsed) => config.limits.shutdown_timeout_ms = parsed,
            Err(rule) => violations.push(refused(rule)),
        },
        _ => violations.push(refused("is not recognized")),
    }
}

fn set_app_entry(app: &mut ThreadsAppConfig, key: &str, value: &str) -> Result<(), &'static str> {
    const FILE: &str = "must be an absolute path to a readable file";
    match key {
        APP_ID_KEY => {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("must be the numeric identifier of the app");
            }
            app.app_id = Some(value.to_owned());
        }
        REDIRECT_URI_KEY => {
            if !valid_redirect(value) {
                return Err("must be an https:// address without a query, a fragment or a user");
            }
            app.redirect_uri = Some(value.to_owned());
        }
        APP_SECRET_PATH_KEY => app.app_secret_path = Some(absolute(value).ok_or(FILE)?),
        _ => app.token_key_path = Some(absolute(value).ok_or(FILE)?),
    }
    Ok(())
}

/// Every key that the app still needs once one of its keys is set. A key whose value was refused is
/// reported once, by its own rule.
fn missing_app_keys(config: &Config, found: &[Violation]) -> Vec<Violation> {
    let app = &config.threads_app;
    let set = [
        (APP_ID_KEY, app.app_id.is_some()),
        (APP_SECRET_PATH_KEY, app.app_secret_path.is_some()),
        (REDIRECT_URI_KEY, app.redirect_uri.is_some()),
        (TOKEN_KEY_PATH_KEY, app.token_key_path.is_some()),
    ];
    if set.iter().all(|(_, set)| !set) {
        return Vec::new();
    }
    set.into_iter()
        .chain([(
            RAW_OBJECT_ROOT_KEY,
            config.storage.raw_object_root.is_some(),
        )])
        .filter(|(key, set)| !set && !found.iter().any(|violation| violation.key == *key))
        .map(|(key, _)| Violation {
            key: key.to_owned(),
            rule: "is required once a key of the Threads app is set",
        })
        .collect()
}

fn absolute(value: &str) -> Option<PathBuf> {
    Some(PathBuf::from(value)).filter(|path| path.is_absolute())
}

fn valid_redirect(value: &str) -> bool {
    reqwest::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn valid_bus_url(value: &str) -> bool {
    (value.starts_with("nats://") || value.starts_with("tls://"))
        && !value.contains('@')
        && value.len() <= 2048
}

fn parse_in_range(value: &str, lowest: u64, highest: u64) -> Result<u64, ()> {
    value
        .parse::<u64>()
        .ok()
        .filter(|parsed| (lowest..=highest).contains(parsed))
        .ok_or(())
}

fn parse_positive<T>(value: &str) -> Result<T, &'static str>
where
    T: std::str::FromStr + Default + PartialOrd,
{
    let parsed = value
        .parse::<T>()
        .map_err(|_| "must be a positive integer")?;
    if parsed <= T::default() {
        return Err("must be a positive integer");
    }
    Ok(parsed)
}

impl Default for Config {
    fn default() -> Self {
        Self {
            admin: AdminConfig {
                listen_address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9084),
            },
            api: ApiConfig {
                listen_address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8101),
            },
            storage: StorageConfig {
                database_url: None,
                raw_object_root: None,
            },
            threads_app: ThreadsAppConfig::default(),
            bus: BusConfig {
                url: String::new(),
                nkey_seed_path: None,
            },
            tombstone: TombstoneConfig {
                resend_after_seconds: 600,
                resend_cap_seconds: 21_600,
            },
            telemetry: TelemetryConfig {
                log_filter: "info".to_owned(),
            },
            limits: Limits {
                database_connections: 8,
                database_acquire_timeout_ms: 5_000,
                shutdown_timeout_ms: 10_000,
            },
        }
    }
}
