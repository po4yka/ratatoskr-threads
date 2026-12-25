//! The own posts of a connected account, against a local fake of the official API.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "the disposable database and the local fake are the integration contract"
)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ratatoskr_identifiers::{TenantRef, UserId};
use ratatoskr_notification_contracts::NotificationRaised;
use ratatoskr_service_runtime::{Disposition, Incoming, Processor as _};
use secrecy::SecretString;
use serde_json::{Value, json};
use uuid::Uuid;

use ratatoskr_threads_archive::account_sync::{OwnPosts, PORTION, RunOutcome};
use ratatoskr_threads_archive::browser_capture_inbox::BrowserCaptureHandler;
use ratatoskr_threads_archive::credential_cipher::CredentialCipher;
use ratatoskr_threads_archive::nats;
use ratatoskr_threads_archive::oauth::{self, AccountStore, App, ConnectionError};
use ratatoskr_threads_archive::privacy_deletion::{DeletionRequest, DeletionStore, DeletionTarget};
use ratatoskr_threads_archive::raw_objects::RawObjectStore;
use ratatoskr_threads_archive::test_support::TestDatabase;
use ratatoskr_threads_archive::test_support::threads_fake::{
    APP_ID, APP_SECRET, CODE, LISTING, REDIRECT_URI, REFRESH, ThreadsFake, text_post,
};
use ratatoskr_threads_archive::threads_api::ApiError;

const CAPTURED: &str = "evt.social.source.captured.v1";
const UPDATED: &str = "evt.social.source.updated.v1";
const REMOVED: &str = "evt.social.source.removed.v1";
const NOTIFIED: &str = "evt.platform.notification.raised.v1";
/// The post that the shared capture command names.
const CAPTURED_CODE: &str = "AbCd1";

struct Archive {
    test: TestDatabase,
    fake: ThreadsFake,
    owner: Uuid,
    root: PathBuf,
    reader: Arc<OwnPosts>,
}

fn cipher() -> CredentialCipher {
    CredentialCipher::from_hex(&SecretString::from("5a".repeat(32))).expect("a key")
}

impl Archive {
    async fn new() -> Self {
        let test = TestDatabase::create().await.expect("a test database");
        let fake = ThreadsFake::start().await.expect("the fake starts");
        let root = std::env::temp_dir().join(format!("threads-own-posts-{}", Uuid::now_v7()));
        let reader = Arc::new(OwnPosts::new(
            test.database.clone(),
            AccountStore::new(test.database.clone(), cipher()),
            fake.client().expect("a client"),
            RawObjectStore::new(&root),
        ));
        Self {
            test,
            fake,
            owner: Uuid::now_v7(),
            root,
            reader,
        }
    }

    async fn connected(posts: Vec<Value>) -> Self {
        let archive = Self::new().await;
        archive.fake.set_posts(posts);
        archive.connect(archive.owner).await.expect("a connection");
        archive
    }

    async fn connect(&self, user: Uuid) -> Result<String, ConnectionError> {
        oauth::connect(
            &self.fake.client().expect("a client"),
            &AccountStore::new(self.test.database.clone(), cipher()),
            App {
                id: APP_ID,
                redirect_uri: REDIRECT_URI,
            },
            &SecretString::from(APP_SECRET),
            user,
            &SecretString::from(CODE),
        )
        .await
    }

    async fn sql(&self, statement: &'static str) {
        sqlx::raw_sql(statement)
            .execute(self.test.database.pool())
            .await
            .expect("the statement runs");
    }

    async fn text(&self, query: &'static str) -> String {
        sqlx::query_scalar::<_, Option<String>>(query)
            .fetch_one(self.test.database.pool())
            .await
            .expect("the query runs")
            .unwrap_or_default()
    }

    async fn status(&self) -> String {
        self.text("select string_agg(connection_status, ' ') from threads_archive.accounts")
            .await
    }

    /// Carries out the run of the next hour.
    async fn run(&self) -> Option<RunOutcome> {
        self.sql("update threads_archive.account_sync_checkpoints set next_run_at = now()")
            .await;
        self.reader.run_due().await.expect("the run")
    }

    async fn queued(&self, subject: &str) -> Vec<Value> {
        sqlx::query_scalar(
            "select payload -> 'payload' from threads_archive.outbox where subject = $1 \
             order by position",
        )
        .bind(subject)
        .fetch_all(self.test.database.pool())
        .await
        .expect("the outbox reads")
    }

    /// Delivers a capture of the post [`CAPTURED_CODE`] from the browser.
    async fn capture(&self, text: Option<&str>) {
        let mut command = common::threads_command(Uuid::now_v7());
        command.tenant_id = Some(TenantRef::of_user(UserId(self.owner)));
        if let Some(text) = text {
            command.payload.insert("text".to_owned(), text.into());
        }
        let done = nats::processor(
            &self.test.database,
            nats::CONSUMER_NAME,
            BrowserCaptureHandler,
        )
        .expect("the consumer builds")
        .process(&Incoming::new(
            nats::COMMAND_SUBJECT,
            command.to_canonical_json().expect("the command serializes"),
        ))
        .await;
        assert_eq!(done, Disposition::Done);
    }

    async fn delete_connection(&self) {
        let account: Uuid = sqlx::query_scalar("select account_id from threads_archive.accounts")
            .fetch_one(self.test.database.pool())
            .await
            .expect("an account");
        DeletionStore::new(&self.test.database)
            .apply(DeletionRequest {
                operation_id: Uuid::now_v7(),
                user_ref: self.owner,
                target: DeletionTarget::Connection(account),
            })
            .await
            .expect("the connection is deleted");
    }

    /// Every row of the schema as text, so that no table can hide a word.
    async fn everything(&self) -> String {
        let tables: Vec<String> = sqlx::query_scalar(
            "select table_name::text from information_schema.tables \
             where table_schema = 'threads_archive'",
        )
        .fetch_all(self.test.database.pool())
        .await
        .expect("the tables read");
        let mut all = String::new();
        for table in tables {
            let rows: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "select string_agg(line::text, ' ') from threads_archive.{table} line"
            )))
            .fetch_one(self.test.database.pool())
            .await
            .expect("the rows read");
            all.push_str(&rows.unwrap_or_default());
        }
        all
    }

    async fn drop(self) {
        self.test.cleanup().await.expect("cleanup");
        let _ = std::fs::remove_dir_all(self.root);
    }
}

/// `count` posts of August 2026, the newest first.
fn posts(count: usize) -> Vec<Value> {
    (0..count)
        .rev()
        .map(|number| {
            text_post(
                &format!("Post{number:02}"),
                &format!("2026-08-{:02}T06:30:00", number + 1),
                &format!("Words {number:02}"),
            )
        })
        .collect()
}

const fn completed(published: usize) -> RunOutcome {
    RunOutcome::Completed { published }
}

#[tokio::test]
async fn a_connection_stores_the_token_encrypted_and_shows_the_name() {
    let archive = Archive::new().await;
    assert_eq!(archive.connect(archive.owner).await.expect("ok"), "author");

    assert_eq!(archive.status().await, "connected");
    let all = archive.everything().await;
    let hex = archive
        .text("select encode(access_token_ciphertext, 'escape') from threads_archive.credentials")
        .await;
    for secret in ["FAKE-LONG", "FAKE-SHORT", APP_SECRET, CODE] {
        assert!(!all.contains(secret) && !hex.contains(secret), "{secret}");
    }
    let days = archive
        .text(
            "select round(extract(epoch from expires_at - now()) / 86400)::text || ' ' || \
             round(extract(epoch from refresh_after - now()) / 86400)::text \
             from threads_archive.credentials",
        )
        .await;
    assert_eq!(days, "60 30", "the refresh starts at half of the life");
    archive.drop().await;
}

#[tokio::test]
async fn a_long_history_goes_out_in_small_portions_with_the_newest_first() {
    let archive = Archive::connected(posts(25)).await;
    archive.fake.set_page(7);

    assert_eq!(
        archive.reader.run_due().await.expect("the run"),
        Some(completed(usize::from(PORTION)))
    );
    assert_eq!(
        archive.reader.run_due().await.expect("no run"),
        None,
        "the next run is an hour later"
    );
    let stored = archive
        .text("select count(*)::text from threads_archive.library_posts")
        .await;
    assert_eq!(stored, "25", "the listing is complete at once");
    let first = archive.queued(CAPTURED).await;
    assert_eq!(first.len(), 10);
    assert_eq!(first[0]["source"]["text"], "Words 24");
    assert_eq!(first[9]["source"]["text"], "Words 15");

    assert_eq!(archive.run().await, Some(completed(10)));
    assert_eq!(archive.run().await, Some(completed(5)));
    assert_eq!(archive.run().await, Some(completed(0)));
    assert_eq!(archive.queued(CAPTURED).await.len(), 25);
    assert_eq!(archive.queued(UPDATED).await, [] as [Value; 0]);
    archive.drop().await;
}

#[tokio::test]
async fn the_listing_asks_as_documented_and_later_only_for_what_is_new() {
    let archive = Archive::connected(posts(5)).await;
    archive.fake.set_page(2);
    archive.run().await;
    let first = archive.fake.requests(LISTING);
    assert_eq!(first.len(), 4, "three pages and the empty one");
    for request in &first {
        assert_eq!(request.members["limit"], "100");
        assert!(!request.members.contains_key("since"));
        for field in ["permalink", "text", "timestamp", "shortcode", "media_type"] {
            assert!(request.members["fields"].split(',').any(|it| it == field));
        }
    }
    assert_eq!(first[1].members["after"], "2");

    let day_before = archive
        .text(
            "select floor(extract(epoch from listed_at - interval '1 day'))::bigint::text \
             from threads_archive.account_sync_checkpoints",
        )
        .await;
    archive.run().await;
    let requests = archive.fake.requests(LISTING);
    assert_eq!(requests[4].members["since"], day_before);
    archive.drop().await;
}

#[tokio::test]
async fn the_fact_says_that_the_provider_gave_the_post() {
    let archive = Archive::connected(posts(1)).await;
    archive.run().await;
    let facts = archive.queued(CAPTURED).await;
    let source = &facts[0]["source"];
    assert_eq!(source["text"], "Words 00");
    assert_eq!(source["acquisition"], "official_api");
    assert_eq!(source["saved_authority"], "authoritative_platform_state");
    assert_eq!(source["upstream_availability"], "available");
    assert_eq!(
        source["permalink"],
        "https://www.threads.net/@author/post/Post00"
    );
    let published = source["published_at"].as_str().expect("a time");
    assert_eq!(
        published.parse::<DateTime<Utc>>().expect("a time"),
        "2026-08-01T06:30:00Z"
            .parse::<DateTime<Utc>>()
            .expect("a time")
    );
    assert_eq!(facts[0].get("operation_id"), None);
    archive.drop().await;
}

#[tokio::test]
async fn a_captured_own_post_keeps_its_capture_and_gets_the_text_of_the_provider() {
    let archive = Archive::new().await;
    archive.capture(Some("What the page showed")).await;
    archive.fake.set_posts(vec![text_post(
        CAPTURED_CODE,
        "2026-08-01T06:30:00",
        "Own words",
    )]);
    archive.connect(archive.owner).await.expect("a connection");
    archive.run().await;

    let updated = archive.queued(UPDATED).await;
    assert_eq!(updated.len(), 1, "one source, not two");
    assert_eq!(updated[0]["source"]["text"], "Own words");
    assert_eq!(updated[0]["source"]["acquisition"], "official_api");
    let kept = archive
        .text("select post_text from threads_archive.captures")
        .await;
    assert_eq!(kept, "What the page showed");

    // A later capture hands its operation over with the text of the provider.
    archive.capture(Some("What the page showed later")).await;
    let updated = archive.queued(UPDATED).await;
    assert_eq!(updated.len(), 2);
    assert_eq!(updated[1]["source"]["text"], "Own words");
    assert!(updated[1].get("operation_id").is_some());
    archive.drop().await;
}

#[tokio::test]
async fn an_edit_is_a_new_fact_and_a_missing_text_erases_nothing() {
    let archive = Archive::connected(vec![text_post("Edit", RECENT, "First words")]).await;
    archive.run().await;
    archive
        .fake
        .set_posts(vec![text_post("Edit", RECENT, "Second words")]);
    archive.run().await;
    let updated = archive.queued(UPDATED).await;
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0]["source"]["text"], "Second words");

    let mut silent = text_post("Edit", RECENT, "");
    silent.as_object_mut().expect("an object").remove("text");
    archive.fake.set_posts(vec![silent.clone()]);
    assert_eq!(archive.run().await, Some(completed(0)));
    // Another member of the same post changes, and the text is still missing.
    silent["timestamp"] = "2099-08-01T06:30:01+0000".into();
    archive.fake.set_posts(vec![silent]);
    assert_eq!(archive.run().await, Some(completed(1)));
    let updated = archive.queued(UPDATED).await;
    assert_eq!(updated.len(), 2);
    assert_eq!(updated[1]["source"]["text"], "Second words");
    let kept = archive
        .text("select official_text from threads_archive.library_posts")
        .await;
    assert_eq!(kept, "Second words");
    archive.drop().await;
}

/// A time that no later listing leaves out, whatever the clock says.
const RECENT: &str = "2099-08-01T06:30:00";

#[tokio::test]
async fn an_odd_item_does_not_hide_the_others() {
    let mut repost = text_post("Repost", "2026-08-03T06:30:00", "Words of someone else");
    repost["media_type"] = "REPOST_FACADE".into();
    let mut flagged = text_post("Flagged", "2026-08-02T06:30:00", "Without a permalink");
    flagged
        .as_object_mut()
        .expect("an object")
        .remove("permalink");
    let broken = json!({"id": "1", "media_type": "TEXT_POST"});
    let mut good = text_post("Good", "2026-08-01T06:30:00", "Good words");
    good["is_quote_post"] = true.into();
    let archive = Archive::connected(vec![repost, broken, flagged, good]).await;

    assert_eq!(archive.run().await, Some(completed(2)));
    let facts = archive.queued(CAPTURED).await;
    assert_eq!(facts[0]["source"]["text"], "Without a permalink");
    assert_eq!(
        facts[0]["source"]["permalink"],
        "https://www.threads.net/@author/post/Flagged"
    );
    assert_eq!(facts[1]["source"]["text"], "Good words");
    archive.drop().await;
}

#[tokio::test]
async fn a_refused_token_stops_the_runs_and_tells_the_user_once() {
    let archive = Archive::connected(posts(3)).await;
    archive.fake.refuse(LISTING, 400, 190);

    assert_eq!(archive.run().await, Some(RunOutcome::NeedsNewGrant));
    assert_eq!(archive.status().await, "reauthorization_required");
    let left = archive
        .text("select count(*)::text from threads_archive.credentials")
        .await;
    assert_eq!(left, "0", "a refused token is of no use");
    assert_eq!(archive.run().await, None, "no run without a grant");

    let raised = archive.queued(NOTIFIED).await;
    assert_eq!(raised.len(), 1);
    let raised: NotificationRaised =
        serde_json::from_value(raised[0].clone()).expect("the contract accepts it");
    assert_eq!(raised.recipient, TenantRef::of_user(UserId(archive.owner)));
    assert_eq!(raised.operation_ref, None);
    let message = raised.message.expect("a message").to_string();
    assert!(
        message.contains("@author") && message.contains("connect it again"),
        "which account, and what to do: {message}"
    );
    let all = archive.everything().await;
    assert!(!all.contains("SECRET PROVIDER MESSAGE"));

    // The next connection works, and its refusal is a new notification.
    archive.fake.heal();
    archive.connect(archive.owner).await.expect("a connection");
    assert_eq!(archive.run().await, Some(completed(3)));
    archive.fake.refuse(LISTING, 403, 10);
    assert_eq!(archive.run().await, Some(RunOutcome::NeedsNewGrant));
    assert_eq!(archive.queued(NOTIFIED).await.len(), 2);
    archive.drop().await;
}

#[tokio::test]
async fn a_limit_or_a_fault_postpones_the_listing_and_keeps_the_grant() {
    let archive = Archive::connected(posts(12)).await;
    assert_eq!(archive.run().await, Some(completed(10)));

    archive.fake.refuse(LISTING, 429, 4);
    assert_eq!(
        archive.run().await,
        Some(RunOutcome::Postponed(ApiError::Throttled { code: 4 }))
    );
    assert_eq!(
        archive.queued(CAPTURED).await.len(),
        12,
        "stored posts go out without the provider"
    );
    archive.fake.fail(LISTING, 503, json!("no JSON object"));
    assert_eq!(
        archive.run().await,
        Some(RunOutcome::Postponed(ApiError::Unavailable))
    );
    assert_eq!(archive.status().await, "connected");
    assert_eq!(archive.queued(NOTIFIED).await, [] as [Value; 0]);
    archive.drop().await;
}

/// A first listing that stops half-way starts again from the beginning, and publishes nothing twice.
#[tokio::test]
async fn a_first_listing_that_failed_is_not_taken_for_complete() {
    let archive = Archive::connected(posts(3)).await;
    archive.fake.fail(LISTING, 500, json!({}));
    archive.run().await;
    archive.fake.heal();
    archive.run().await;
    let requests = archive.fake.requests(LISTING);
    assert!(!requests[1].members.contains_key("since"));
    assert_eq!(archive.queued(CAPTURED).await.len(), 3);
    archive.drop().await;
}

const REFRESH_DUE: &str = "update threads_archive.credentials set refresh_after = now()";

#[tokio::test]
async fn a_token_is_refreshed_when_that_is_due_and_not_earlier() {
    let archive = Archive::connected(posts(1)).await;
    archive.run().await;
    assert!(archive.fake.requests(REFRESH).is_empty());

    archive.sql(REFRESH_DUE).await;
    assert_eq!(archive.run().await, Some(completed(0)));
    assert_eq!(archive.fake.requests(REFRESH).len(), 1);
    assert_eq!(archive.fake.token(), "FAKE-LONG-TOKEN-2");
    let used = archive.fake.requests(LISTING);
    let last = used.last().expect("a listing");
    assert_eq!(last.members["access_token"], "FAKE-LONG-TOKEN-2");
    archive.run().await;
    assert_eq!(archive.fake.requests(REFRESH).len(), 1);
    archive.drop().await;
}

#[tokio::test]
async fn a_refresh_without_an_answer_is_tried_again_after_hours() {
    let archive = Archive::connected(posts(1)).await;
    archive.fake.fail(REFRESH, 500, json!({}));
    archive.sql(REFRESH_DUE).await;

    assert_eq!(
        archive.run().await,
        Some(completed(1)),
        "the old token works"
    );
    let hours = archive
        .text(
            "select round(extract(epoch from refresh_after - now()) / 3600)::text \
             from threads_archive.credentials",
        )
        .await;
    assert_eq!(hours, "6");
    archive.run().await;
    assert_eq!(archive.fake.requests(REFRESH).len(), 1);
    assert_eq!(archive.status().await, "connected");
    archive.drop().await;
}

#[tokio::test]
async fn a_refused_refresh_and_an_expired_token_need_a_new_grant() {
    let archive = Archive::connected(posts(1)).await;
    archive.fake.refuse(REFRESH, 400, 190);
    archive.sql(REFRESH_DUE).await;
    assert_eq!(archive.run().await, Some(RunOutcome::NeedsNewGrant));
    archive.fake.heal();

    archive.connect(archive.owner).await.expect("a connection");
    archive
        .sql("update threads_archive.credentials set expires_at = now()")
        .await;
    assert_eq!(archive.run().await, Some(RunOutcome::NeedsNewGrant));
    assert!(archive.fake.requests(LISTING).is_empty());
    assert_eq!(archive.queued(NOTIFIED).await.len(), 2);
    archive.drop().await;
}

/// The answer about a token that was replaced meanwhile must not end the new connection.
#[tokio::test]
async fn a_late_refusal_of_an_earlier_token_changes_nothing() {
    let archive = Archive::connected(posts(1)).await;
    archive.fake.refuse(LISTING, 400, 190);
    let gate = archive.fake.hold().await;
    let reader = Arc::clone(&archive.reader);
    let run = tokio::spawn(async move { reader.run_due().await });
    while archive.fake.requests(LISTING).is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    // What a second `connect` does to the token, while the answer waits.
    archive
        .sql("update threads_archive.credentials set credential_id = gen_random_uuid()")
        .await;
    drop(gate);
    run.await.expect("the task").expect("the run");

    assert_eq!(archive.status().await, "connected");
    assert_eq!(archive.queued(NOTIFIED).await, [] as [Value; 0]);
    archive.drop().await;
}

#[tokio::test]
async fn a_second_connection_replaces_the_token_and_only_of_the_same_account() {
    let archive = Archive::connected(posts(1)).await;
    archive.connect(archive.owner).await.expect("a new token");
    assert_eq!(archive.run().await, Some(completed(1)));
    let used = archive.fake.requests(LISTING);
    assert_eq!(used[0].members["access_token"], "FAKE-LONG-TOKEN-2");

    let other = archive.connect(Uuid::now_v7()).await;
    assert!(matches!(other, Err(ConnectionError::AnotherUser)));
    archive.fake.switch_account("17841400000000002", "second");
    let second = archive.connect(archive.owner).await;
    assert!(matches!(second, Err(ConnectionError::AnotherAccount)));
    let stored = archive
        .text("select count(*)::text from threads_archive.credentials")
        .await;
    assert_eq!(stored, "1");
    archive.drop().await;
}

#[tokio::test]
async fn a_disconnection_deletes_the_token_and_keeps_the_posts() {
    let archive = Archive::connected(posts(1)).await;
    archive.run().await;
    let ended = oauth::disconnect(&archive.test.database, archive.owner).await;
    assert_eq!(ended.expect("ok").as_deref(), Some("author"));
    let again = oauth::disconnect(&archive.test.database, archive.owner).await;
    assert_eq!(again.expect("ok"), None);

    assert_eq!(archive.status().await, "disconnected");
    assert_eq!(archive.run().await, None);
    let left = archive
        .text(
            "select (select count(*) from threads_archive.credentials) || ' ' || \
             (select count(*) from threads_archive.library_posts)",
        )
        .await;
    assert_eq!(left, "0 1");
    assert_eq!(archive.queued(REMOVED).await, [] as [Value; 0]);

    // Another account may follow now.
    archive.fake.switch_account("17841400000000002", "second");
    archive.connect(archive.owner).await.expect("a connection");
    archive.drop().await;
}

#[tokio::test]
async fn the_deletion_of_a_connection_removes_everything_that_its_token_brought() {
    let archive = Archive::new().await;
    archive.capture(Some("What the page showed")).await;
    archive.fake.set_posts(vec![
        text_post(CAPTURED_CODE, "2026-08-02T06:30:00", "SECRET ONE"),
        text_post("Alone", "2026-08-01T06:30:00", "SECRET TWO"),
    ]);
    archive.connect(archive.owner).await.expect("a connection");
    archive.run().await;
    archive.delete_connection().await;

    let all = archive.everything().await;
    for word in ["SECRET ONE", "SECRET TWO", "17841400000000001"] {
        assert!(!all.contains(word), "{word}");
    }
    assert_eq!(archive.queued(REMOVED).await.len(), 2);
    let facts = archive.queued(CAPTURED).await;
    assert_eq!(facts.len(), 1, "the captured post starts again");
    assert_eq!(facts[0]["source"]["text"], "What the page showed");
    let left = archive
        .text(
            "select (select count(*) from threads_archive.library_posts) || ' ' || \
             (select count(*) from threads_archive.posts) || ' ' || \
             (select count(*) from threads_archive.raw_objects) || ' ' || \
             (select count(*) from threads_archive.blob_deletion_tasks)",
        )
        .await;
    assert_eq!(left, "1 1 0 2", "the files of both answers go");
    archive.drop().await;
}

/// The capture goes, and the post stays because its author published it.
#[tokio::test]
async fn the_deletion_of_a_capture_keeps_an_own_post() {
    let archive = Archive::new().await;
    archive.capture(Some("What the page showed")).await;
    archive.fake.set_posts(vec![text_post(
        CAPTURED_CODE,
        "2026-08-02T06:30:00",
        "Own words",
    )]);
    archive.connect(archive.owner).await.expect("a connection");
    archive.run().await;
    let capture: Uuid = sqlx::query_scalar("select capture_id from threads_archive.captures")
        .fetch_one(archive.test.database.pool())
        .await
        .expect("a capture");
    DeletionStore::new(&archive.test.database)
        .apply(DeletionRequest {
            operation_id: Uuid::now_v7(),
            user_ref: archive.owner,
            target: DeletionTarget::Capture(capture),
        })
        .await
        .expect("the capture is deleted");

    assert!(!archive.everything().await.contains("What the page showed"));
    let kept = archive
        .text("select official_text from threads_archive.library_posts")
        .await;
    assert_eq!(kept, "Own words");
    let facts = [
        archive.queued(UPDATED).await,
        archive.queued(CAPTURED).await,
    ]
    .concat();
    assert_eq!(facts.last().expect("a fact")["source"]["text"], "Own words");
    archive.drop().await;
}
