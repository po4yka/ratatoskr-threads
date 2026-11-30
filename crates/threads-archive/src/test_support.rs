//! Disposable database support for integration tests.
//!
//! Each test creates its own database rather than sharing one: the behaviors
//! worth testing here — constraint refusal, idempotent re-application,
//! catalog shape — need a database whose contents no other test has touched.

pub mod fake_oembed;

use sqlx::Executor as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use crate::{Database, PersistenceError};

/// How many connections one test may hold. The suite runs several test
/// binaries at once and each test owns a database, so larger pools exhaust
/// the server's connection budget before they make anything faster.
const TEST_POOL_SIZE: u32 = 2;

/// Where disposable databases are created.
///
/// `THREADS_ARCHIVE_TEST_DATABASE_URL` overrides it; the default matches
/// `compose.yaml`, so `docker compose up -d` followed by `cargo test` works
/// with no further setup.
///
/// # Panics
///
/// Never in normal operation; the environment read is the one sanctioned
/// exception to the closed-config rule because it names where tests may
/// create databases, which is not process configuration at all.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "test-only database location is not process configuration"
)]
pub fn admin_url() -> String {
    match std::env::var("THREADS_ARCHIVE_TEST_DATABASE_URL") {
        Ok(value) => value,
        Err(_) => "postgres://threads:threads@127.0.0.1:5437/threads".to_owned(),
    }
}

/// Where the JetStream-enabled test broker listens.
///
/// `THREADS_ARCHIVE_TEST_NATS_URL` overrides it; the default matches
/// `compose.yaml`.
///
/// # Panics
///
/// Never in normal operation; see [`admin_url`] for why the environment read
/// is sanctioned here.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "test-only broker location is not process configuration"
)]
pub fn nats_url() -> String {
    match std::env::var("THREADS_ARCHIVE_TEST_NATS_URL") {
        Ok(value) => value,
        Err(_) => "nats://127.0.0.1:5422".to_owned(),
    }
}

/// A directory for the raw evidence of a service process started by a test.
///
/// The service creates it on start; `RATATOSKR__PUBLIC_RESOLUTION__RAW_OBJECT_ROOT` is required
/// whenever the bus is configured, which every such test does.
#[must_use]
pub fn raw_object_root() -> std::path::PathBuf {
    std::env::temp_dir().join("ratatoskr-threads-test-raw")
}

/// An isolated disposable archive database.
#[derive(Debug)]
pub struct TestDatabase {
    /// Connected archive database, ready for queries.
    pub database: Database,
    name: String,
}

impl TestDatabase {
    /// Creates an isolated database and applies the current schema definition.
    ///
    /// # Errors
    ///
    /// Returns [`PersistenceError`] when database creation or application
    /// fails. A missing server is a real failure, never a skip.
    pub async fn create() -> Result<Self, PersistenceError> {
        let database = Self::create_raw().await?;
        database.database.apply_schema().await?;
        Ok(database)
    }

    /// Creates an isolated database WITHOUT applying the schema, for tests
    /// that drive application themselves (idempotency, concurrency).
    ///
    /// # Errors
    ///
    /// Returns [`PersistenceError`] when database creation fails.
    pub async fn create_raw() -> Result<Self, PersistenceError> {
        let name = format!("threads_archive_test_{}", Uuid::now_v7().simple());
        let admin_url = admin_url();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&admin_url)
            .await
            .map_err(PersistenceError::Connect)?;
        // The name is generated from a UUID, so it cannot carry an injection;
        // PostgreSQL has no bind parameters for identifiers in DDL.
        //
        // The locale is stated rather than inherited from template1, whose
        // collation is a property of whatever cluster happened to start:
        // ICU here matches compose.yaml, CI, and every other repository in
        // the fleet that checks text ordering against this one.
        admin
            .execute(sqlx::AssertSqlSafe(format!(
                r#"create database "{name}" template template0
                       locale_provider icu icu_locale 'und-x-icu' encoding 'UTF8'"#
            )))
            .await
            .map_err(PersistenceError::Query)?;
        admin.close().await;

        let options = admin_url
            .parse::<PgConnectOptions>()
            .map_err(PersistenceError::Connect)?
            .database(&name);
        let pool = PgPoolOptions::new()
            .max_connections(TEST_POOL_SIZE)
            .connect_with(options)
            .await
            .map_err(PersistenceError::Connect)?;

        Ok(Self {
            database: Database::from_pool(pool),
            name,
        })
    }

    /// The generated database name, for assertions about existence.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Closes the pool and drops the database.
    ///
    /// Explicit rather than a `Drop` impl: dropping requires async work, and
    /// a blocking drop inside a Tokio worker deadlocks. A test that panics
    /// leaves its database behind on purpose while the failure is read.
    ///
    /// # Errors
    ///
    /// Returns [`PersistenceError`] when cleanup fails.
    pub async fn cleanup(self) -> Result<(), PersistenceError> {
        self.database.close().await;
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&admin_url())
            .await
            .map_err(PersistenceError::Connect)?;
        // The same generated name as in `create_raw`, so the identifier carries no injection.
        admin
            .execute(sqlx::AssertSqlSafe(format!(
                r#"drop database if exists "{}" with (force)"#,
                self.name
            )))
            .await
            .map_err(PersistenceError::Query)?;
        admin.close().await;
        Ok(())
    }
}
