//! Real broker and database proof for the Threads browser-capture consumer.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use ratatoskr_service_runtime::ComponentState;
use ratatoskr_social_contracts::SocialCaptureProvider;
use ratatoskr_threads_archive::capture_resolution::{CaptureResolver, ResolverPolicy};
use ratatoskr_threads_archive::nats::{
    self, ACKS_DURABLE, ACKS_SUBJECT, COMMAND_STREAM, COMMAND_SUBJECT, CONSUMER_NAME,
};
use ratatoskr_threads_archive::public_resolution::{ApprovedOembedClient, RawObjectStore};
use ratatoskr_threads_archive::removal_acknowledgement::ResendPolicy;
use ratatoskr_threads_archive::test_support::fake_oembed::{FakeOembed, FakeReply};
use ratatoskr_threads_archive::test_support::{TestDatabase, nats_url};
use uuid::Uuid;

mod common;
mod worker;

use common::{PERMALINK, command_with, threads_command};
use worker::Worker;

/// Every test here runs the real worker against the one durable consumer of the shared broker, so
/// two of them at once would steal each other's commands.
static BROKER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The bus tasks as the service runs them, with the deployed resend defaults.
#[expect(
    clippy::expect_used,
    reason = "test helper: a worker that cannot start is the failure"
)]
async fn start_worker(database: &TestDatabase) -> Worker {
    let client = nats::connect(&nats_url(), None)
        .await
        .expect("the service role connects");
    Worker::start(&client, &database.database, ResendPolicy::default())
}

#[expect(
    clippy::expect_used,
    reason = "fixture helper: the broker topology is a precondition of every test here"
)]
async fn provision(
    context: &async_nats::jetstream::Context,
) -> async_nats::jetstream::stream::Stream {
    let commands = context
        .get_or_create_stream(async_nats::jetstream::stream::Config {
            name: COMMAND_STREAM.to_owned(),
            subjects: vec!["cmd.>".to_owned()],
            ..async_nats::jetstream::stream::Config::default()
        })
        .await
        .expect("the command stream exists");
    let events = context
        .get_or_create_stream(async_nats::jetstream::stream::Config {
            name: "ratatoskr_events".to_owned(),
            subjects: vec!["evt.>".to_owned()],
            ..async_nats::jetstream::stream::Config::default()
        })
        .await
        .expect("the event stream exists");
    let _acknowledgements = events
        .get_or_create_consumer(
            ACKS_DURABLE,
            async_nats::jetstream::consumer::pull::Config {
                durable_name: Some(ACKS_DURABLE.to_owned()),
                filter_subject: ACKS_SUBJECT.to_owned(),
                ..async_nats::jetstream::consumer::pull::Config::default()
            },
        )
        .await
        .expect("the preprovisioned acknowledgement consumer exists");
    let _consumer = commands
        .get_or_create_consumer(
            CONSUMER_NAME,
            async_nats::jetstream::consumer::pull::Config {
                durable_name: Some(CONSUMER_NAME.to_owned()),
                filter_subject: COMMAND_SUBJECT.to_owned(),
                ..async_nats::jetstream::consumer::pull::Config::default()
            },
        )
        .await
        .expect("the preprovisioned Threads consumer exists");
    commands
}

#[tokio::test]
async fn durable_threads_subject_commits_then_reports_and_acknowledges() {
    let _broker = BROKER.lock().await;
    let database = TestDatabase::create().await.expect("a test database");
    let client = async_nats::connect(nats_url())
        .await
        .expect("the isolated NATS broker is reachable");
    let context = async_nats::jetstream::new(client.clone());
    let commands = provision(&context).await;
    let mut reports = client
        .subscribe("evt.platform.operation.reported.v1")
        .await
        .expect("subscribing before command publication");
    let worker = start_worker(&database).await;

    let command = threads_command(Uuid::now_v7());
    let published = context
        .publish(
            COMMAND_SUBJECT,
            command
                .to_canonical_json()
                .expect("the command serializes")
                .into(),
        )
        .await
        .expect("publishing a durable command");
    published.await.expect("the command is stored by JetStream");

    let report = tokio::time::timeout(Duration::from_secs(10), reports.next())
        .await
        .expect("the queued operation report arrives")
        .expect("the report subscription remains open");
    let report: serde_json::Value =
        serde_json::from_slice(&report.payload).expect("valid report JSON");
    assert_eq!(report["payload"]["status"], "queued");
    assert!(report["payload"].get("error").is_none());
    assert!(report["payload"].get("warnings").is_none());

    let captures: i64 = sqlx::query_scalar("select count(*) from threads_archive.captures")
        .fetch_one(database.database.pool())
        .await
        .expect("the capture transaction committed before the report");
    let inbox: i64 = sqlx::query_scalar("select count(*) from threads_archive.inbox")
        .fetch_one(database.database.pool())
        .await
        .expect("the inbox transaction committed before acknowledgement");
    assert_eq!(captures, 1);
    assert_eq!(inbox, 1);

    let mut consumer = commands
        .get_consumer::<async_nats::jetstream::consumer::pull::Config>(CONSUMER_NAME)
        .await
        .expect("reading the preprovisioned consumer");
    // The acknowledgement follows the report on the wire, so give the broker a moment to apply it.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let (pending, ack_pending) = loop {
        let info = consumer.info().await.expect("reading consumer state");
        let counts = (info.num_pending, info.num_ack_pending);
        if counts == (0, 0) || tokio::time::Instant::now() >= deadline {
            break counts;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(pending, 0, "the durable command was acknowledged");
    assert_eq!(ack_pending, 0, "no unacknowledged command remains");

    worker.stop().await;
    database
        .cleanup()
        .await
        .expect("dropping the test database");
}

/// Inserts one outbox row whose payload carries only a marker, so a test can recognise its own
/// messages among those of the other tests sharing the broker.
#[expect(
    clippy::expect_used,
    reason = "fixture helper: an unanswered insert is the failure"
)]
async fn insert_outbox_row(pool: &sqlx::PgPool, subject: &str, payload: serde_json::Value) -> Uuid {
    let event_id = Uuid::now_v7();
    sqlx::query(
        "insert into threads_archive.outbox (message_id, subject, payload) values ($1, $2, $3)",
    )
    .bind(event_id)
    .bind(subject)
    .bind(payload)
    .execute(pool)
    .await
    .expect("the outbox row inserts");
    event_id
}

/// Collects the `Nats-Msg-Id` of every wanted message that reaches `subscription`, in arrival
/// order, until all of `wanted` were seen.
#[expect(
    clippy::expect_used,
    reason = "test helper: a missing message is the failure under test"
)]
async fn wait_for_messages(
    subscription: &mut async_nats::Subscriber,
    wanted: &[Uuid],
) -> Vec<Uuid> {
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while wanted.iter().any(|id| !seen.contains(id)) {
        let received = tokio::time::timeout_at(deadline, subscription.next()).await;
        assert!(
            received.is_ok(),
            "timed out waiting for {wanted:?}; saw {seen:?}"
        );
        let message = received
            .ok()
            .flatten()
            .expect("the subscription stays open");
        let id = message
            .headers
            .as_ref()
            .and_then(|headers| headers.get("Nats-Msg-Id"))
            .and_then(|value| value.as_str().parse::<Uuid>().ok())
            .expect("every relayed fact carries its event id");
        if wanted.contains(&id) {
            seen.push(id);
        }
    }
    seen
}

#[tokio::test]
async fn removal_row_is_published_and_later_rows_are_not_blocked() {
    let _broker = BROKER.lock().await;
    let database = TestDatabase::create().await.expect("a test database");
    let client = async_nats::connect(nats_url())
        .await
        .expect("the isolated NATS broker is reachable");
    let context = async_nats::jetstream::new(client.clone());
    let _commands = provision(&context).await;
    let mut facts = client
        .subscribe("evt.social.source.>")
        .await
        .expect("subscribing before the relay starts");

    let pool = database.database.pool();
    let removed = insert_outbox_row(
        pool,
        "evt.social.source.removed.v1",
        serde_json::json!({"marker": "removed"}),
    )
    .await;
    let captured = insert_outbox_row(
        pool,
        "evt.social.source.captured.v1",
        serde_json::json!({"marker": "captured"}),
    )
    .await;

    let worker = start_worker(&database).await;

    let seen = wait_for_messages(&mut facts, &[removed, captured]).await;
    assert_eq!(
        seen,
        vec![removed, captured],
        "the removal fact publishes first and does not stop the later fact"
    );
    // The relay marks a row published after its PubAck, which can land just after the subscriber
    // sees the message, so wait for the effect under a deadline rather than reading it once.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let unpublished = loop {
        let count: i64 = sqlx::query_scalar(
            "select count(*) from threads_archive.outbox where published_at is null",
        )
        .fetch_one(pool)
        .await
        .expect("counting unpublished rows");
        if count == 0 || tokio::time::Instant::now() >= deadline {
            break count;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        unpublished, 0,
        "both rows are marked published after PubAck"
    );

    worker.stop().await;
    database
        .cleanup()
        .await
        .expect("dropping the test database");
}

#[tokio::test]
async fn a_message_the_broker_cannot_take_does_not_hold_the_later_ones() {
    let _broker = BROKER.lock().await;
    let database = TestDatabase::create().await.expect("a test database");
    let client = async_nats::connect(nats_url())
        .await
        .expect("the isolated NATS broker is reachable");
    let context = async_nats::jetstream::new(client.clone());
    let _commands = provision(&context).await;
    let mut facts = client
        .subscribe("evt.social.source.>")
        .await
        .expect("subscribing before the relay starts");

    // A payload beyond the broker's maximum is refused before it leaves the client: the cheapest
    // deterministic publish failure that does not depend on a broker permission.
    let pool = database.database.pool();
    let poison = insert_outbox_row(
        pool,
        "evt.social.source.captured.v1",
        serde_json::json!({"marker": "x".repeat(2 * 1024 * 1024)}),
    )
    .await;
    let healthy = insert_outbox_row(
        pool,
        "evt.social.source.updated.v1",
        serde_json::json!({"marker": "healthy"}),
    )
    .await;

    let worker = start_worker(&database).await;
    let seen = wait_for_messages(&mut facts, &[healthy]).await;
    assert_eq!(
        seen,
        vec![healthy],
        "the row behind the failing one publishes"
    );

    let (last_error, undeliverable, published): (Option<String>, bool, bool) = sqlx::query_as(
        "select last_error, undeliverable_at is not null, published_at is not null \
         from threads_archive.outbox where message_id = $1",
    )
    .bind(poison)
    .fetch_one(pool)
    .await
    .expect("the failing row is still stored");
    assert!(last_error.is_some(), "the class of the failure is stored");
    assert!(undeliverable, "a retry cannot make the message smaller");
    assert!(!published, "a failed publication is never marked published");
    worker.stop().await;

    database
        .cleanup()
        .await
        .expect("dropping the test database");
}

/// Waits for the first message on `subscription` whose JSON body satisfies `wanted`.
#[expect(
    clippy::expect_used,
    reason = "test helper: a missing message is the failure under test"
)]
async fn next_matching(
    subscription: &mut async_nats::Subscriber,
    what: &str,
    wanted: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let received = tokio::time::timeout_at(deadline, subscription.next()).await;
        assert!(received.is_ok(), "timed out waiting for {what}");
        let message = received
            .ok()
            .flatten()
            .expect("the subscription stays open");
        let body: serde_json::Value =
            serde_json::from_slice(&message.payload).expect("every relayed fact is JSON");
        if wanted(&body) {
            return body;
        }
    }
}

/// Adds the capture resolver to `worker`, as the service runs it beside the bus tasks.
#[expect(
    clippy::expect_used,
    reason = "test helper: a resolver that cannot start is the failure"
)]
fn spawn_resolver(worker: &mut Worker, database: &TestDatabase, fake: &FakeOembed) {
    let raw_root = std::env::temp_dir().join(format!("ratatoskr-threads-raw-{}", Uuid::now_v7()));
    let resolver = Arc::new(CaptureResolver::new(
        database.database.clone(),
        ApprovedOembedClient::for_loopback_test(&fake.endpoint()).expect("a loopback endpoint"),
        RawObjectStore::new(raw_root),
        ResolverPolicy {
            max_attempts: 5,
            batch_size: 8,
            poll_interval: Duration::from_millis(20),
        },
    ));
    worker.tasks.spawn("resolver", move |attempt| {
        let resolver = Arc::clone(&resolver);
        async move { resolver.run(attempt).await }
    });
}

#[tokio::test]
async fn command_to_terminal_report_and_source_fact() {
    let _broker = BROKER.lock().await;
    let database = TestDatabase::create().await.expect("a test database");
    let client = async_nats::connect(nats_url())
        .await
        .expect("the isolated NATS broker is reachable");
    let context = async_nats::jetstream::new(client.clone());
    let _commands = provision(&context).await;
    let mut reports = client
        .subscribe("evt.platform.operation.reported.v1")
        .await
        .expect("subscribing to operation reports");
    let mut facts = client
        .subscribe("evt.social.source.captured.v1")
        .await
        .expect("subscribing to captured facts");

    let fake = FakeOembed::start(PERMALINK, vec![FakeReply::Oembed])
        .await
        .expect("the fake oEmbed endpoint binds");
    let mut worker = start_worker(&database).await;
    spawn_resolver(&mut worker, &database, &fake);

    let command = threads_command(Uuid::now_v7());
    let operation = command
        .correlation_id
        .to_string()
        .trim_start_matches("operation:")
        .to_owned();
    let tenant = command
        .tenant_id
        .expect("the command names its tenant")
        .to_string();
    let published = context
        .publish(
            COMMAND_SUBJECT,
            command
                .to_canonical_json()
                .expect("the command serializes")
                .into(),
        )
        .await
        .expect("publishing the command");
    published.await.expect("the command is stored by JetStream");

    let ours = |body: &serde_json::Value, status: &str| {
        body["correlation_id"] == format!("operation:{operation}")
            && body["payload"]["status"] == status
    };
    let queued = next_matching(&mut reports, "the queued report", |body| {
        ours(body, "queued")
    })
    .await;
    assert_eq!(queued["tenant_id"], tenant.as_str());
    let captured = next_matching(&mut facts, "the captured source fact", |body| {
        body["tenant_id"] == tenant.as_str()
    })
    .await;
    assert_eq!(captured["event_type"], "social.source.captured.v1");
    let terminal = next_matching(&mut reports, "the terminal report", |body| {
        ours(body, "succeeded")
    })
    .await;
    assert_eq!(terminal["tenant_id"], tenant.as_str());
    assert_eq!(terminal["payload"]["stage"], "capture_preserved");
    assert_eq!(
        terminal["payload"]["results"][0]["target"],
        format!(
            "social_source:{}",
            captured["payload"]["source"]["social_source_id"]
                .as_str()
                .expect("the fact names its source")
        ),
        "the report points at the source the fact announced"
    );
    assert_eq!(fake.requests(), 1);

    worker.stop().await;
    database
        .cleanup()
        .await
        .expect("dropping the test database");
}

/// A permalink the contract accepts (any `https` link) that Threads cannot map to a post.
const UNSUPPORTED_PERMALINK: &str = "https://example.com/@author/post/AbCd1";

#[expect(
    clippy::expect_used,
    reason = "test helper: an unstored command is the failure"
)]
async fn publish_command(
    context: &async_nats::jetstream::Context,
    command: &ratatoskr_event_envelope::CommandEnvelope,
) {
    context
        .publish(
            COMMAND_SUBJECT,
            command
                .to_canonical_json()
                .expect("the command serializes")
                .into(),
        )
        .await
        .expect("publishing the command")
        .await
        .expect("the command is stored by JetStream");
}

#[tokio::test]
async fn rejected_but_attributable_command_gets_one_failed_report() {
    let _broker = BROKER.lock().await;
    let database = TestDatabase::create().await.expect("a test database");
    let client = async_nats::connect(nats_url())
        .await
        .expect("the isolated NATS broker is reachable");
    let context = async_nats::jetstream::new(client.clone());
    let commands = provision(&context).await;
    let mut reports = client
        .subscribe("evt.platform.operation.reported.v1")
        .await
        .expect("subscribing to operation reports");
    let worker = start_worker(&database).await;

    let command = command_with(
        Uuid::now_v7(),
        UNSUPPORTED_PERMALINK,
        SocialCaptureProvider::Threads,
    );
    let operation = command
        .correlation_id
        .to_string()
        .trim_start_matches("operation:")
        .to_owned();
    let tenant = command
        .tenant_id
        .expect("the command names its tenant")
        .to_string();
    publish_command(&context, &command).await;

    let report = next_matching(&mut reports, "the failed report", |body| {
        body["correlation_id"] == format!("operation:{operation}")
    })
    .await;
    assert_eq!(report["tenant_id"], tenant.as_str());
    assert_eq!(
        report["causation_id"],
        format!("command:{}", command.command_id.0)
    );
    assert_eq!(report["payload"]["status"], "failed");
    assert_eq!(report["payload"]["stage"], "capture_unavailable");
    assert_eq!(
        report["payload"]["error"]["code"],
        "social.source.unavailable"
    );
    assert_eq!(report["payload"]["error"]["retryable"], false);

    // The same command arriving again (a redelivery after a lost ack) adds nothing.
    publish_command(&context, &command).await;
    let again = tokio::time::timeout(Duration::from_millis(1_500), async {
        loop {
            let message = reports.next().await?;
            let body: serde_json::Value = serde_json::from_slice(&message.payload).ok()?;
            if body["correlation_id"] == format!("operation:{operation}") {
                return Some(body);
            }
        }
    })
    .await;
    assert!(
        again.is_err(),
        "a redelivered rejection reports nothing more"
    );
    let stored: i64 = sqlx::query_scalar(
        "select count(*) from threads_archive.outbox \
         where subject = 'evt.platform.operation.reported.v1'",
    )
    .fetch_one(database.database.pool())
    .await
    .expect("counting reports");
    let rejected: i64 =
        sqlx::query_scalar("select count(*) from threads_archive.inbox where outcome = 'rejected'")
            .fetch_one(database.database.pool())
            .await
            .expect("counting rejections");
    let captures: i64 = sqlx::query_scalar("select count(*) from threads_archive.captures")
        .fetch_one(database.database.pool())
        .await
        .expect("counting captures");
    assert_eq!((stored, rejected, captures), (1, 1, 0));

    let mut consumer = commands
        .get_consumer::<async_nats::jetstream::consumer::pull::Config>(CONSUMER_NAME)
        .await
        .expect("reading the preprovisioned consumer");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let counts = loop {
        let info = consumer.info().await.expect("reading consumer state");
        let counts = (info.num_pending, info.num_ack_pending);
        if counts == (0, 0) || tokio::time::Instant::now() >= deadline {
            break counts;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(counts, (0, 0), "both deliveries were settled");

    worker.stop().await;
    database
        .cleanup()
        .await
        .expect("dropping the test database");
}

#[tokio::test]
async fn unattributable_commands_are_terminated_without_a_report() {
    let _broker = BROKER.lock().await;
    let database = TestDatabase::create().await.expect("a test database");
    let client = async_nats::connect(nats_url())
        .await
        .expect("the isolated NATS broker is reachable");
    let context = async_nats::jetstream::new(client.clone());
    let _commands = provision(&context).await;
    let mut terminated = client
        .subscribe(format!(
            "$JS.EVENT.ADVISORY.CONSUMER.MSG_TERMINATED.{COMMAND_STREAM}.{CONSUMER_NAME}"
        ))
        .await
        .expect("subscribing to termination advisories");
    let worker = start_worker(&database).await;

    context
        .publish(COMMAND_SUBJECT, "{\"not\":\"an envelope\"}".into())
        .await
        .expect("publishing garbage")
        .await
        .expect("the garbage is stored by JetStream");
    publish_command(
        &context,
        &command_with(Uuid::now_v7(), PERMALINK, SocialCaptureProvider::Instagram),
    )
    .await;

    for what in ["the undecodable command", "the wrong-provider command"] {
        let advisory = tokio::time::timeout(Duration::from_secs(10), terminated.next()).await;
        assert!(
            advisory.is_ok_and(|message| message.is_some()),
            "{what} is terminated, not acknowledged"
        );
    }
    let reports: i64 = sqlx::query_scalar("select count(*) from threads_archive.outbox")
        .fetch_one(database.database.pool())
        .await
        .expect("counting outbox rows");
    assert_eq!(
        reports, 0,
        "nothing is attributable, so nothing is reported"
    );

    worker.stop().await;
    database
        .cleanup()
        .await
        .expect("dropping the test database");
}

#[tokio::test]
async fn a_failing_inbox_write_naks_and_the_command_completes_on_redelivery() {
    let _broker = BROKER.lock().await;
    let database = TestDatabase::create().await.expect("a test database");
    let client = async_nats::connect(nats_url())
        .await
        .expect("the isolated NATS broker is reachable");
    let context = async_nats::jetstream::new(client.clone());
    let _commands = provision(&context).await;
    let mut reports = client
        .subscribe("evt.platform.operation.reported.v1")
        .await
        .expect("subscribing to operation reports");
    let worker = start_worker(&database).await;
    let pool = database.database.pool();

    sqlx::query("alter table threads_archive.inbox rename to inbox_offline")
        .execute(pool)
        .await
        .expect("taking the inbox offline");
    let command = threads_command(Uuid::now_v7());
    let operation = command
        .correlation_id
        .to_string()
        .trim_start_matches("operation:")
        .to_owned();
    publish_command(&context, &command).await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let consumer = worker
        .readiness
        .components()
        .into_iter()
        .find(|(name, _)| name == CONSUMER_NAME);
    assert_eq!(
        consumer,
        Some((CONSUMER_NAME.to_owned(), ComponentState::Ready)),
        "a transient inbox failure must not end the consumer"
    );

    sqlx::query("alter table threads_archive.inbox_offline rename to inbox")
        .execute(pool)
        .await
        .expect("bringing the inbox back");
    let queued = next_matching(&mut reports, "the queued report after redelivery", |body| {
        body["correlation_id"] == format!("operation:{operation}")
    })
    .await;
    assert_eq!(queued["payload"]["status"], "queued");

    worker.stop().await;
    database
        .cleanup()
        .await
        .expect("dropping the test database");
}
