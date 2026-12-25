//! Social-source publication integration tests use synthetic Threads evidence.

#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "assertions and synthetic fixture setup in an integration test"
)]

mod common;

use ratatoskr_event_envelope::EventEnvelope;
use ratatoskr_identifiers::{Extensions, SocialSourceId, TenantRef, UserId, WireTimestamp};
use ratatoskr_social_contracts::{SocialSourceAnalysisCompleted, SocialSourceCaptured};
use ratatoskr_threads_archive::browser_capture_command::BrowserCaptureCommand;
use ratatoskr_threads_archive::browser_capture_inbox::accept;
use ratatoskr_threads_archive::knowledge::{CompletionLinkOutcome, KnowledgeCompletionStore};
use ratatoskr_threads_archive::test_support::TestDatabase;
use uuid::Uuid;

#[tokio::test]
async fn matching_knowledge_completion_links_once_to_the_exact_source_revision() {
    let database = TestDatabase::create()
        .await
        .expect("a disposable database is available");
    let capture_id = capture(&database, Uuid::now_v7(), "Words").await;
    let captured = captured_fact(&database, capture_id).await;
    let completion = SocialSourceAnalysisCompleted {
        owner: captured.source.owner,
        social_source_id: captured.source.social_source_id,
        content_digest: captured.source.content_digest.clone(),
        completed_at: WireTimestamp::now(), // wall-clock: opaque fixture value, stored but never compared to a calendar value
        extensions: Extensions::default(),
    };
    let store = KnowledgeCompletionStore::new(&database.database);
    let event_id = Uuid::now_v7();
    let first = store
        .record(event_id, &completion)
        .await
        .expect("a matching completion is accepted");
    let replay = store
        .record(event_id, &completion)
        .await
        .expect("completion replay is accepted idempotently");
    let link: Option<(Uuid, String)> = sqlx::query_as(
        "select social_source_id, content_digest from threads_archive.social_analysis_links \
         where completion_event_id = $1",
    )
    .bind(event_id)
    .fetch_optional(database.database.pool())
    .await
    .expect("the persisted completion linkage is retrievable");

    database.cleanup().await.expect("cleanup succeeds");

    assert_eq!(first, CompletionLinkOutcome::Linked);
    assert_eq!(replay, CompletionLinkOutcome::Duplicate);
    assert_eq!(
        link,
        Some((
            completion
                .social_source_id
                .to_string()
                .parse()
                .expect("contract source id is a UUID"),
            completion.content_digest.hex.to_string(),
        ))
    );
}

#[tokio::test]
async fn foreign_or_stale_knowledge_completion_does_not_link() {
    let database = TestDatabase::create()
        .await
        .expect("a disposable database is available");
    let owner = Uuid::now_v7();
    let capture_id = capture(&database, owner, "Words").await;
    let original = captured_fact(&database, capture_id).await;
    capture(&database, owner, "Changed words").await;
    let store = KnowledgeCompletionStore::new(&database.database);
    let older_exact = SocialSourceAnalysisCompleted {
        owner: original.source.owner,
        social_source_id: original.source.social_source_id,
        content_digest: original.source.content_digest.clone(),
        completed_at: WireTimestamp::now(), // wall-clock: opaque fixture value, stored but never compared to a calendar value
        extensions: Extensions::default(),
    };
    let foreign_owner = SocialSourceAnalysisCompleted {
        owner: TenantRef::parse(&format!("user:{}", Uuid::now_v7())).expect("fixture owner parses"),
        ..older_exact.clone()
    };
    let wrong_source = SocialSourceAnalysisCompleted {
        social_source_id: SocialSourceId::parse(&Uuid::now_v7().to_string())
            .expect("fixture source id parses"),
        ..older_exact.clone()
    };
    let exact = store
        .record(Uuid::now_v7(), &older_exact)
        .await
        .expect("an older exact completion is accepted");
    let foreign = store
        .record(Uuid::now_v7(), &foreign_owner)
        .await
        .expect("a foreign completion is recorded as rejected");
    let stale = store
        .record(Uuid::now_v7(), &wrong_source)
        .await
        .expect("a stale completion is recorded as rejected");
    let links: i64 =
        sqlx::query_scalar("select count(*) from threads_archive.social_analysis_links")
            .fetch_one(database.database.pool())
            .await
            .expect("the linkage query answers");

    database.cleanup().await.expect("cleanup succeeds");

    assert_eq!(exact, CompletionLinkOutcome::Linked);
    assert_eq!(foreign, CompletionLinkOutcome::Rejected);
    assert_eq!(stale, CompletionLinkOutcome::Rejected);
    assert_eq!(links, 1, "only the exact historical revision links");
}

#[tokio::test]
async fn late_knowledge_completion_cannot_resurrect_a_locally_removed_source() {
    let database = TestDatabase::create()
        .await
        .expect("a disposable database is available");
    let owner = Uuid::now_v7();
    let post_id = Uuid::now_v7();
    sqlx::query(
        "insert into threads_archive.posts \
         (post_id, provider_post_id, permalink, post_kind, acquisition_method, saved_authority, upstream_status) \
         values ($1, 'late-completion-post', 'https://www.threads.net/@safe/post/late', 'post', \
          'share_extension', 'explicit_user_capture', 'active')",
    )
    .bind(post_id)
    .execute(database.database.pool())
    .await
    .expect("post stores");
    let source_id = Uuid::now_v7();
    sqlx::query(
        "insert into threads_archive.social_sources \
         (social_source_id, user_ref, post_id) values ($1, $2, $3)",
    )
    .bind(source_id)
    .bind(owner)
    .bind(post_id)
    .execute(database.database.pool())
    .await
    .expect("source stores");
    let digest = "a".repeat(64);
    sqlx::query(
        "insert into threads_archive.social_source_revisions \
         (source_revision_id, social_source_id, content_digest, snapshot, observed_at) \
         values ($1, $2, $3, '{}', now())",
    )
    .bind(Uuid::now_v7())
    .bind(source_id)
    .bind(&digest)
    .execute(database.database.pool())
    .await
    .expect("source revision stores");
    let operation_id = Uuid::now_v7();
    sqlx::query(
        "insert into threads_archive.deletion_operations \
         (operation_id, user_ref, target_kind, target_id, reason, state, requested_at, finished_at) \
         values ($1, $2, 'capture', $3, 'user_requested', 'complete', now(), now())",
    )
    .bind(operation_id)
    .bind(owner)
    .bind(Uuid::now_v7())
    .execute(database.database.pool())
    .await
    .expect("deletion audit stores");
    sqlx::query(
        "insert into threads_archive.local_source_removals \
         (user_ref, social_source_id, post_id, operation_id, reason, removed_at) \
         values ($1, $2, $3, $4, 'user_requested', now())",
    )
    .bind(owner)
    .bind(source_id)
    .bind(post_id)
    .bind(operation_id)
    .execute(database.database.pool())
    .await
    .expect("local removal guard stores");
    let completion = SocialSourceAnalysisCompleted {
        owner: TenantRef::parse(&format!("user:{owner}")).expect("fixture owner parses"),
        social_source_id: SocialSourceId::parse(&source_id.to_string())
            .expect("fixture source id parses"),
        content_digest: ratatoskr_identifiers::ContentDigest {
            algorithm: ratatoskr_identifiers::DigestAlgorithm::Sha256,
            hex: ratatoskr_identifiers::DigestHex::parse(&digest).expect("fixture digest parses"),
        },
        completed_at: WireTimestamp::now(), // wall-clock: opaque fixture value, stored but never compared to a calendar value
        extensions: Extensions::default(),
    };
    let event_id = Uuid::now_v7();

    let first = KnowledgeCompletionStore::new(&database.database)
        .record(event_id, &completion)
        .await
        .expect("late completion is safely consumed");
    let replay = KnowledgeCompletionStore::new(&database.database)
        .record(event_id, &completion)
        .await
        .expect("late completion replay is safe");
    let (links, outcome): (i64, String) = sqlx::query_as(
        "select \
           (select count(*) from threads_archive.social_analysis_links), \
           (select outcome from threads_archive.inbox \
            where consumer = 'threads-social-source-knowledge' and message_id = $1)",
    )
    .bind(event_id)
    .fetch_one(database.database.pool())
    .await
    .expect("late completion outcome reads");

    assert_eq!(first, CompletionLinkOutcome::LocallyRemoved);
    assert_eq!(replay, CompletionLinkOutcome::Duplicate);
    assert_eq!((links, outcome), (0, "skipped".to_owned()));

    database.cleanup().await.expect("cleanup succeeds");
}

async fn captured_fact(database: &TestDatabase, capture_id: Uuid) -> SocialSourceCaptured {
    let body: serde_json::Value = sqlx::query_scalar(
        "select payload from threads_archive.outbox \
         where payload ->> 'correlation_id' = 'capture:' || $1::text \
           and subject like 'evt.social.%'",
    )
    .bind(capture_id)
    .fetch_one(database.database.pool())
    .await
    .expect("the captured outbox fact is present");
    let envelope = EventEnvelope::from_json(
        serde_json::to_vec(&body)
            .expect("stored envelope re-serializes")
            .as_slice(),
    )
    .expect("stored event is a valid envelope");
    envelope
        .payload_as::<SocialSourceCaptured>()
        .expect("stored event has a typed captured payload")
}

/// Stores a capture of the one test post, whose text the browser of `owner` showed.
async fn capture(database: &TestDatabase, owner: Uuid, text: &str) -> Uuid {
    let mut command = common::threads_command(Uuid::now_v7());
    command.tenant_id = Some(TenantRef::of_user(UserId(owner)));
    command.payload.insert("text".to_owned(), text.into());
    let command = BrowserCaptureCommand::parse(&command).expect("a valid command");
    let mut transaction = database
        .database
        .pool()
        .begin()
        .await
        .expect("a transaction");
    let capture_id = accept(&mut transaction, &command)
        .await
        .expect("the capture stores");
    transaction.commit().await.expect("the capture commits");
    capture_id
}
