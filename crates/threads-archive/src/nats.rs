//! The bus side of the service on `ratatoskr-service-runtime`: the connection of the Threads
//! identity, its two durables and the supervised tasks that use them.
//!
//! This service pulls only its provider-specific command and Knowledge's acknowledgements, and
//! publishes only facts that its transactional outbox already holds. Edge provisions both
//! durables. The consumer of the crate compares each with its specification at every start and
//! never creates or changes one.

use std::path::Path;
use std::time::Duration;

use ratatoskr_service_runtime::{ConsumerSpec, Handler, InboxProcessor, NatsPublisher, Supervisor};

use crate::browser_capture_inbox::BrowserCaptureHandler;
use crate::deletion_acks::{DeletionAckHandler, register_metrics};
use crate::removal_acknowledgement::ResendPolicy;
use crate::{Database, outbox};

/// The fleet-owned command stream declared by Platform.
pub const COMMAND_STREAM: &str = "ratatoskr_commands";
/// The sole command subject this service may consume.
pub const COMMAND_SUBJECT: &str = "cmd.threads.capture.requested.v1";
/// Durable cursor name for this provider command handler.
pub const CONSUMER_NAME: &str = "threads_browser_capture";
/// The stream that holds Knowledge's acknowledgements.
pub const EVENTS_STREAM: &str = "ratatoskr_events";
/// The only event subject this service may consume.
pub const ACKS_SUBJECT: &str = "evt.knowledge.deletion.acknowledged.v1";
/// The durable of the acknowledgements.
pub const ACKS_DURABLE: &str = "ratatoskr_threads_deletion_acks";
/// The inbox prefix of the Threads identity: the one subject tree its stanza in the deployed ACL
/// lets it subscribe to (`subscribe.allow = ["_INBOX_threads.>"]`). Every `JetStream` reply reaches
/// the service on a subject under it, so a connection without the prefix never receives one.
pub const INBOX_PREFIX: &str = "_INBOX_threads";
/// The acknowledgement wait that Edge provisions for both durables.
const ACK_WAIT: Duration = Duration::from_secs(30);

/// The connection cannot be opened. The text holds no part of the seed.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// The configured nkey seed could not be read.
    #[error("the NATS credential could not be read")]
    Credential(#[source] std::io::Error),
    /// The server cannot be reached or refuses the identity.
    #[error("the bus cannot be reached")]
    Server(#[from] async_nats::ConnectError),
}

/// Connects to `url` with the nkey seed at `seed_path`, or without a credential for a local
/// development broker.
///
/// # Errors
///
/// [`ConnectError`] when the seed cannot be read or NATS refuses the connection.
pub async fn connect(
    url: &str,
    seed_path: Option<&Path>,
) -> Result<async_nats::Client, ConnectError> {
    let options = match seed_path {
        Some(path) => {
            let seed = tokio::fs::read_to_string(path)
                .await
                .map_err(ConnectError::Credential)?;
            async_nats::ConnectOptions::with_nkey(seed.trim().to_owned())
        }
        None => async_nats::ConnectOptions::new(),
    };
    Ok(options
        .custom_inbox_prefix(INBOX_PREFIX)
        .connect(url)
        .await?)
}

/// Starts the task that queues due removals again, refreshes the outbox gauges and deletes old
/// rows. It needs no bus.
pub fn spawn_outbox_upkeep(tasks: &mut Supervisor, database: &Database, resend: ResendPolicy) {
    let database = database.clone();
    tasks.spawn("outbox_upkeep", move |attempt| {
        outbox::keep_up(database.clone(), resend, attempt)
    });
}

/// Starts the relay and the consumers of both durables over `client`.
///
/// # Errors
///
/// `sqlx::Error` when the schema name is refused, which the tests rule out.
pub fn spawn_bus_tasks(
    tasks: &mut Supervisor,
    client: &async_nats::Client,
    database: &Database,
) -> Result<(), sqlx::Error> {
    register_metrics();
    tasks.spawn_relay(outbox::relay(database, NatsPublisher::new(client.clone()))?);
    let commands = ConsumerSpec::new(COMMAND_STREAM, CONSUMER_NAME, [COMMAND_SUBJECT], ACK_WAIT);
    let captures = processor(database, CONSUMER_NAME, BrowserCaptureHandler)?;
    tasks.spawn_consumer(client.clone(), commands, captures);
    let answers = ConsumerSpec::new(EVENTS_STREAM, ACKS_DURABLE, [ACKS_SUBJECT], ACK_WAIT);
    let acknowledgements = processor(database, ACKS_DURABLE, DeletionAckHandler)?;
    tasks.spawn_consumer(client.clone(), answers, acknowledgements);
    Ok(())
}

/// Applies each message of `durable` once with `handler`, in one transaction with its inbox row.
///
/// # Errors
///
/// `sqlx::Error` when the schema name is refused, which the tests rule out.
pub fn processor<H: Handler>(
    database: &Database,
    durable: &str,
    handler: H,
) -> Result<InboxProcessor<H>, sqlx::Error> {
    Ok(InboxProcessor::new(
        database.pool().clone(),
        outbox::inbox()?,
        durable,
        handler,
    ))
}
