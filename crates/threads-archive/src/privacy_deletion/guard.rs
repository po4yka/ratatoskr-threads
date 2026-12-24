//! The removal guard of a capture that has no source yet.

use uuid::Uuid;

use super::PrivacyDeletionError;
use crate::database::PersistenceError;
use crate::library;

/// Records the removal of a capture that never became a source, so that a late command does not bring
/// it back. Nothing was published for it, so no removal fact is due.
pub(super) async fn guard_unresolved(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    operation_id: Uuid,
    capture_id: Uuid,
) -> Result<(), PrivacyDeletionError> {
    if library::holding_of_capture(transaction, capture_id).await? != Some(false) {
        return Ok(());
    }
    sqlx::query(
        "insert into threads_archive.local_source_removals \
         (user_ref, social_source_id, operation_id, reason, removed_at) \
         select listed.user_ref, listed.source_id, $2, 'user_requested', now() \
         from threads_archive.captures target \
         join threads_archive.library_posts listed on listed.user_ref = target.user_ref \
           and listed.provider_post_id = split_part(target.canonical_url, '/', 6) \
         where target.capture_id = $1 and not exists ( \
           select 1 from threads_archive.social_sources live \
           where live.social_source_id = listed.source_id) \
         on conflict (user_ref, social_source_id) do update set post_id = null, \
         operation_id = excluded.operation_id, removed_at = excluded.removed_at",
    )
    .bind(capture_id)
    .bind(operation_id)
    .execute(&mut **transaction)
    .await
    .map_err(PersistenceError::Query)?;
    Ok(())
}
