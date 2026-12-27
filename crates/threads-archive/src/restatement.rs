//! States one unchanged source again.
//!
//! An observation that says the same as the last fact publishes nothing. Knowledge deletes what it
//! holds when the owner deletes the item from the library, so it needs the present snapshot again
//! when the owner brings the item back. No request goes to Threads, and no source changes.

use uuid::Uuid;

use crate::database::Database;
use crate::library;
use crate::publishing;

/// What came of a request to state one source again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restatement {
    /// One `social.source.updated.v1` with the present snapshot is queued.
    Stated,
    /// The post waits for its first portion, so Knowledge never had it, or nothing but an account
    /// that the owner disconnected holds it.
    Unavailable,
    /// The source is unknown, of another owner, or was removed.
    NotFound,
}

/// Why a source could not be stated again. Nothing is queued then.
#[derive(Debug, thiserror::Error)]
pub enum RestatementError {
    /// A query failed.
    #[error("the source could not be read")]
    Persistence(#[from] sqlx::Error),
    /// The fact could not be built or queued.
    #[error("the fact of the source could not be queued")]
    Fact(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl Database {
    /// Queues the present snapshot of one source of `owner` again. The fact names no operation,
    /// because no operation waits for it.
    ///
    /// # Errors
    ///
    /// [`RestatementError`] when the database fails or a stored value does not fit the contracts.
    pub async fn restate_source(
        &self,
        owner: Uuid,
        source_id: Uuid,
    ) -> Result<Restatement, RestatementError> {
        let mut transaction = self.pool().begin().await?;
        // The account first, in the order of every other writer. Only a disconnected account is
        // locked, so it is neither deleted nor connected again until the transaction ends. A
        // disconnection at the same time is not held off: the fact is then one from just before.
        let disconnected: Option<Uuid> = sqlx::query_scalar(
            "select account_id from threads_archive.accounts \
             where connection_status = 'disconnected' and account_id = ( \
               select account_id from threads_archive.library_posts \
               where source_id = $1 and user_ref = $2) for share",
        )
        .bind(source_id)
        .bind(owner)
        .fetch_optional(&mut *transaction)
        .await?;
        let listed: Option<(Uuid, bool)> = sqlx::query_as(
            "select post.post_id, exists ( \
               select 1 from threads_archive.social_sources source \
               join threads_archive.social_source_revisions using (social_source_id) \
               where source.user_ref = listed.user_ref and source.post_id = post.post_id) \
             from threads_archive.library_posts listed \
             join threads_archive.posts post using (provider_post_id) \
             where listed.source_id = $1 and listed.user_ref = $2 for update of listed",
        )
        .bind(source_id)
        .bind(owner)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((post_id, published)) = listed else {
            return Ok(Restatement::NotFound);
        };
        let given_back = match disconnected {
            Some(account) => {
                !library::held_elsewhere(&mut transaction, owner, post_id, None, Some(account))
                    .await
                    .map_err(|error| RestatementError::Fact(error.into()))?
            }
            None => false,
        };
        if !published || given_back {
            return Ok(Restatement::Unavailable);
        }
        publishing::publish_again(&mut transaction, owner, post_id)
            .await
            .map_err(|error| RestatementError::Fact(error.into()))?;
        transaction.commit().await?;
        Ok(Restatement::Stated)
    }
}
