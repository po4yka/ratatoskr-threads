//! The own posts of a connected account, read through the official API.
//!
//! A run refreshes the token when that is due, lists what is new, and publishes a small portion of
//! what is stored. The listing is quick and costs nothing. Each published post costs one analysis in
//! Knowledge, so the portion and the interval bound what a long history can cost for each day.

use std::time::Duration;

use chrono::{DateTime, Utc};
use ratatoskr_service_runtime::{Attempt, BoxError};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::Database;
use crate::oauth::{AccountStore, ConnectionError, Grant, StoredGrant};
use crate::publishing::{self, Cause, PublishError};
use crate::raw_objects::{RawObjectError, RawObjectStore};
use crate::threads_api::{ApiError, OwnPost, PostsPage, ThreadsApi, parse_page};

/// The time between two runs of one account.
pub const RUN_INTERVAL: Duration = Duration::from_hours(1);

/// How many posts one run publishes: at most 240 on a day, the newest first.
pub const PORTION: u8 = 10;

/// How often the service looks for a run that is due.
const POLL_INTERVAL: Duration = Duration::from_secs(30);

/// How far a listing goes back before the last complete one. Threads lets an author edit a post for
/// a few minutes after its publication, so a day finds every edit.
const OVERLAP: Duration = Duration::from_hours(24);

/// The most pages of one listing. It ends a listing whose cursors never end.
const PAGE_LIMIT: usize = 1000;

/// The parser revision that read an answer.
const PARSER_VERSION: &str = "threads-official-own-posts-v1";

const RUNS_METRIC: &str = "threads_own_posts_runs_total";

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    /// The listing is complete and a portion was published.
    Completed {
        /// The posts whose fact was queued or already said the same.
        published: usize,
    },
    /// The listing got no usable answer. A portion of the stored posts was published all the same.
    Postponed(ApiError),
    /// The account needs a new grant, and its user was told.
    NeedsNewGrant,
    /// The connection ended in the meantime.
    Disconnected,
}

impl RunOutcome {
    const fn label(self) -> &'static str {
        match self {
            Self::Completed { .. } => "completed",
            Self::Postponed(_) => "postponed",
            Self::NeedsNewGrant => "needs_new_grant",
            Self::Disconnected => "disconnected",
        }
    }
}

/// A run could not be carried out.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The database failed.
    #[error("the own posts could not be stored")]
    Storage(#[from] sqlx::Error),
    /// The raw answer could not be stored.
    #[error(transparent)]
    Raw(#[from] RawObjectError),
    /// The refreshed token could not be stored.
    #[error(transparent)]
    Grant(#[from] ConnectionError),
}

/// Why a listing stopped before its end.
enum ListingStop {
    Provider(ApiError),
    Disconnected,
    Failed(RunError),
}

impl<E: Into<RunError>> From<E> for ListingStop {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

/// The scheduled reading of the own posts.
#[derive(Debug)]
pub struct OwnPosts {
    database: Database,
    accounts: AccountStore,
    api: ThreadsApi,
    raw_objects: RawObjectStore,
}

impl OwnPosts {
    /// Reads with `api`, takes the tokens from `accounts` and stores in `database` and
    /// `raw_objects`.
    #[must_use]
    pub const fn new(
        database: Database,
        accounts: AccountStore,
        api: ThreadsApi,
        raw_objects: RawObjectStore,
    ) -> Self {
        Self {
            database,
            accounts,
            api,
            raw_objects,
        }
    }

    /// Carries out every run that is due, until the shutdown. Without a connected account it does
    /// nothing. A refusal or a silence of the provider never stops it.
    ///
    /// # Errors
    ///
    /// [`RunError`] when the database or the raw evidence fails. The supervisor starts the task
    /// again.
    pub async fn keep_reading(&self, attempt: Attempt) -> Result<(), BoxError> {
        let work = async {
            loop {
                attempt.component.ready();
                if self.run_due().await?.is_none() {
                    tokio::time::sleep(POLL_INTERVAL).await;
                }
            }
        };
        // Each step is a transaction of its own, and a listing starts again from its beginning.
        attempt
            .shutdown
            .run_until_cancelled(work)
            .await
            .unwrap_or(Ok(()))
    }

    /// Carries out the run of one account that is due, or returns `None` when no run is.
    ///
    /// # Errors
    ///
    /// [`RunError`] when the database or the raw evidence fails.
    pub async fn run_due(&self) -> Result<Option<RunOutcome>, RunError> {
        // The next run is planned first, so that neither a failure nor a restart shortens the
        // interval that bounds the cost.
        let due: Option<(Uuid, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            "update threads_archive.account_sync_checkpoints \
             set next_run_at = now() + make_interval(secs => $1) \
             where account_id = ( \
               select account_id from threads_archive.account_sync_checkpoints checkpoint \
               join threads_archive.accounts using (account_id) \
               where connection_status = 'connected' and next_run_at <= now() \
               order by next_run_at limit 1 for update of checkpoint skip locked) \
             returning account_id, now(), listed_at",
        )
        .bind(RUN_INTERVAL.as_secs_f64())
        .fetch_optional(self.database.pool())
        .await?;
        let Some((account_id, began, listed_at)) = due else {
            return Ok(None);
        };
        let outcome = self.run(account_id, began, listed_at).await?;
        metrics::counter!(RUNS_METRIC, "outcome" => outcome.label()).increment(1);
        match outcome {
            RunOutcome::Completed { published } => {
                tracing::info!(published, "a run of the own posts ended");
            }
            RunOutcome::Postponed(error) => {
                tracing::warn!(class = error.class(), %error, "the own posts were not listed");
            }
            RunOutcome::NeedsNewGrant => {
                tracing::warn!("the Threads account needs a new grant");
            }
            RunOutcome::Disconnected => {}
        }
        Ok(Some(outcome))
    }

    async fn run(
        &self,
        account_id: Uuid,
        began: DateTime<Utc>,
        listed_at: Option<DateTime<Utc>>,
    ) -> Result<RunOutcome, RunError> {
        let grant = match self.accounts.grant(account_id).await? {
            StoredGrant::Usable(grant) => grant,
            StoredGrant::Unusable { credential_id } => {
                return self.refused(account_id, credential_id).await;
            }
            StoredGrant::None => return Ok(RunOutcome::Disconnected),
        };
        let grant = if grant.refresh_due {
            if !self.refresh(&grant).await? {
                return self.refused(account_id, grant.credential_id).await;
            }
            let StoredGrant::Usable(grant) = self.accounts.grant(account_id).await? else {
                return Ok(RunOutcome::Disconnected);
            };
            grant
        } else {
            grant
        };
        let since = listed_at
            .and_then(|at| at.checked_sub_signed(chrono::TimeDelta::from_std(OVERLAP).ok()?));
        let listing = self.list(&grant, since).await;
        let provider_error = match listing {
            Ok(()) => {
                self.listed(account_id, began).await?;
                None
            }
            Err(ListingStop::Provider(ApiError::Refused { code })) => {
                tracing::warn!(code, "Threads refused the token");
                return self.refused(account_id, grant.credential_id).await;
            }
            Err(ListingStop::Provider(error)) => Some(error),
            Err(ListingStop::Disconnected) => return Ok(RunOutcome::Disconnected),
            Err(ListingStop::Failed(error)) => return Err(error),
        };
        let published = self.publish_portion(account_id).await?;
        Ok(provider_error.map_or(RunOutcome::Completed { published }, RunOutcome::Postponed))
    }

    async fn refused(&self, account_id: Uuid, credential_id: Uuid) -> Result<RunOutcome, RunError> {
        self.accounts
            .needs_new_grant(account_id, credential_id)
            .await?;
        Ok(RunOutcome::NeedsNewGrant)
    }

    /// Refreshes the token, and returns `false` when the provider refuses it. After a silence the
    /// stored token stays, and a later run tries again.
    async fn refresh(&self, grant: &Grant) -> Result<bool, RunError> {
        match self.api.refresh(&grant.token).await {
            Ok(token) => {
                self.accounts.refreshed(grant, &token).await?;
                tracing::info!("the Threads token was refreshed");
                Ok(true)
            }
            Err(ApiError::Refused { code }) => {
                tracing::warn!(code, "Threads refused to refresh the token");
                Ok(false)
            }
            Err(error) => {
                tracing::warn!(class = error.class(), %error, "the token was not refreshed");
                self.accounts.refresh_later(grant).await?;
                Ok(true)
            }
        }
    }

    /// Walks the listing from its newest page to its end and stores each page.
    async fn list(&self, grant: &Grant, since: Option<DateTime<Utc>>) -> Result<(), ListingStop> {
        let mut after = None;
        for _ in 0..PAGE_LIMIT {
            let answer = self
                .api
                .own_posts(&grant.token, since, after.as_deref())
                .await
                .map_err(ListingStop::Provider)?;
            let Some(raw_object_id) = self.store_raw(grant.account_id, &answer).await? else {
                return Err(ListingStop::Disconnected);
            };
            let page = parse_page(&answer).map_err(ListingStop::Provider)?;
            if page.unreadable > 0 {
                tracing::warn!(
                    items = page.unreadable,
                    "some items of a listing could not be read"
                );
            }
            if !self
                .store_page(grant.account_id, raw_object_id, &page)
                .await?
            {
                return Err(ListingStop::Disconnected);
            }
            if page.next.is_none() {
                return Ok(());
            }
            if page.next == after {
                break;
            }
            after = page.next;
        }
        Err(ListingStop::Provider(ApiError::Malformed))
    }

    /// Stores an answer before anything reads it. The same bytes are stored once for an account.
    /// Returns `None` when the connection has ended.
    async fn store_raw(&self, account_id: Uuid, answer: &[u8]) -> Result<Option<Uuid>, RunError> {
        let raw = self.raw_objects.store(answer).await?;
        let mut transaction = self.database.pool().begin().await?;
        if connected_owner(&mut transaction, account_id)
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let known: Option<Uuid> = sqlx::query_scalar(
            "select raw_object_id from threads_archive.raw_objects \
             where account_id = $1 and content_hash = $2",
        )
        .bind(account_id)
        .bind(&raw.content_hash)
        .fetch_optional(&mut *transaction)
        .await?;
        if known.is_some() {
            return Ok(known);
        }
        let raw_object_id = Uuid::now_v7();
        sqlx::query(
            "insert into threads_archive.raw_objects \
             (raw_object_id, object_kind, blob_ref, content_hash, byte_size, media_type, \
              observed_at, account_id) values ($1, 'api_response', $2, $3, $4, $5, now(), $6)",
        )
        .bind(raw_object_id)
        .bind(raw.blob_ref)
        .bind(raw.content_hash)
        .bind(raw.byte_size)
        .bind(raw.media_type)
        .bind(account_id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Some(raw_object_id))
    }

    /// Stores what a page says that is new, and marks it for publication. Returns `false` when the
    /// connection has ended.
    async fn store_page(
        &self,
        account_id: Uuid,
        raw_object_id: Uuid,
        page: &PostsPage,
    ) -> Result<bool, RunError> {
        let mut transaction = self.database.pool().begin().await?;
        let Some(owner) = connected_owner(&mut transaction, account_id).await? else {
            return Ok(false);
        };
        for post in &page.posts {
            if crate::library::insert_official(&mut transaction, owner, account_id, post).await? {
                record_observation(&mut transaction, post, raw_object_id).await?;
            }
        }
        transaction.commit().await?;
        Ok(true)
    }

    async fn listed(&self, account_id: Uuid, began: DateTime<Utc>) -> Result<(), sqlx::Error> {
        sqlx::query(
            "update threads_archive.account_sync_checkpoints set listed_at = $2 \
             where account_id = $1",
        )
        .bind(account_id)
        .bind(began)
        .execute(self.database.pool())
        .await?;
        Ok(())
    }

    /// Publishes the newest stored posts whose fact still has to go, at most [`PORTION`].
    async fn publish_portion(&self, account_id: Uuid) -> Result<usize, RunError> {
        let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "select listed.source_id, post.post_id \
             from threads_archive.library_posts listed \
             join threads_archive.posts post using (provider_post_id) \
             where listed.account_id = $1 and listed.publish_due \
             order by listed.published_at desc nulls last, listed.source_id limit $2",
        )
        .bind(account_id)
        .bind(i64::from(PORTION))
        .fetch_all(self.database.pool())
        .await?;
        let mut published = 0;
        for (listed, post_id) in due {
            if self.publish_one(account_id, listed, post_id).await? {
                published += 1;
            }
        }
        Ok(published)
    }

    async fn publish_one(
        &self,
        account_id: Uuid,
        listed: Uuid,
        post_id: Uuid,
    ) -> Result<bool, RunError> {
        let mut transaction = self.database.pool().begin().await?;
        let Some(owner) = connected_owner(&mut transaction, account_id).await? else {
            return Ok(false);
        };
        let said = publishing::publish(&mut transaction, owner, post_id, Cause::Post, None).await;
        match said {
            Ok(_) => {
                published(&mut transaction, listed).await?;
                transaction.commit().await?;
                Ok(true)
            }
            Err(PublishError::Persistence(error)) => Err(error.into()),
            // A post that no fact can carry would otherwise take a place in every portion.
            Err(error) => {
                tracing::error!(%error, "an own post cannot be published");
                transaction.rollback().await?;
                published(&mut *self.database.pool().acquire().await?, listed).await?;
                Ok(false)
            }
        }
    }
}

async fn published(connection: &mut PgConnection, listed: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "update threads_archive.library_posts set publish_due = false where source_id = $1",
    )
    .bind(listed)
    .execute(connection)
    .await?;
    Ok(())
}

/// The owner of an account that is still connected. The lock holds off its deletion and its
/// disconnection until the transaction ends.
async fn connected_owner(
    connection: &mut PgConnection,
    account_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "select user_ref from threads_archive.accounts \
         where account_id = $1 and connection_status = 'connected' for share",
    )
    .bind(account_id)
    .fetch_optional(connection)
    .await
}

/// Links the shared record of a post, which gets no text, to the answer that named it.
async fn record_observation(
    connection: &mut PgConnection,
    post: &OwnPost,
    raw_object_id: Uuid,
) -> Result<(), sqlx::Error> {
    let post_id: Uuid = sqlx::query_scalar(
        "insert into threads_archive.posts \
         (post_id, provider_post_id, permalink, post_kind, acquisition_method, saved_authority, \
          upstream_status) \
         values ($1, $2, $3, $4, 'official_api', 'authoritative_platform_state', 'active') \
         on conflict (provider_post_id) do update set upstream_status = excluded.upstream_status \
         returning post_id",
    )
    .bind(Uuid::now_v7())
    .bind(&post.code)
    .bind(post.permalink.as_str())
    .bind(if post.quote { "quote" } else { "post" })
    .fetch_one(&mut *connection)
    .await?;
    sqlx::query(
        "insert into threads_archive.post_revisions \
         (revision_id, post_id, raw_object_id, parser_version, observed_at) \
         values ($1, $2, $3, $4, now())",
    )
    .bind(Uuid::now_v7())
    .bind(post_id)
    .bind(raw_object_id)
    .bind(PARSER_VERSION)
    .execute(connection)
    .await?;
    Ok(())
}
