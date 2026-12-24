//! The bus tasks and the outbox upkeep, supervised as the service runs them.

#![allow(
    clippy::expect_used,
    dead_code,
    reason = "assertions in a test binary; each test binary uses a part of these helpers"
)]

use std::time::Duration;

use ratatoskr_service_runtime::{Readiness, Supervisor};
use ratatoskr_threads_archive::removal_acknowledgement::ResendPolicy;
use ratatoskr_threads_archive::{Database, nats};
use tokio_util::sync::CancellationToken;

/// The running tasks. A dropped worker aborts them.
pub(crate) struct Worker {
    pub(crate) tasks: Supervisor,
    pub(crate) readiness: Readiness,
}

impl Worker {
    /// Starts the relay, both consumers and the upkeep of the outbox over `client`.
    pub(crate) fn start(
        client: &async_nats::Client,
        database: &Database,
        policy: ResendPolicy,
    ) -> Self {
        let readiness = Readiness::new();
        let mut tasks = Supervisor::new(readiness.clone(), CancellationToken::new());
        nats::spawn_outbox_upkeep(&mut tasks, database, policy);
        nats::spawn_bus_tasks(&mut tasks, client, database).expect("the bus tasks start");
        Self { tasks, readiness }
    }

    /// Stops every task after its unit of work.
    pub(crate) async fn stop(self) {
        self.tasks
            .drain(Duration::from_secs(10))
            .await
            .expect("every task stops within the window");
    }
}
