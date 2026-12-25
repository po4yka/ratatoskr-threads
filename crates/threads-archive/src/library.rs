//! What one owner collected: the captured, imported and own posts, and the data exports.
//!
//! Every query names the owner, reads at most one page plus one row, and starts from an index on
//! the page key. A page key never changes after its row is written, so a walk from page to page
//! meets a row once, also while an import writes.

use chrono::{DateTime, Utc};
use ratatoskr_identifiers::WireTimestamp;
use serde::Serialize;
use sqlx::PgConnection;
use sqlx::types::Json;
use uuid::Uuid;

use crate::data_export::CompletenessReport;
use crate::data_export::saved_posts::SavedPost;
use crate::database::{Database, PersistenceError};
use crate::permalink::CanonicalizedUrl;
use crate::publishing::{source_identity, timestamp};

/// How many characters of a text a list shows.
pub const EXCERPT_CHARACTERS: i32 = 280;

const EXPORT_DISCLAIMER: &str = "An export is one observation. It does not prove the complete \
     account history or membership in the native Saved list, and absence from it does not prove \
     deletion.";

/// The page key of a row: its instant, then its identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageKey {
    /// The instant that orders the list.
    pub at: DateTime<Utc>,
    /// The identifier that separates equal instants.
    pub id: Uuid,
}

/// One page of a list, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    /// The rows of this page.
    pub items: Vec<T>,
    /// The key of the last row when at least one more row follows.
    pub next: Option<PageKey>,
}

/// How a post came into the archive, and what that proves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Acquisition {
    /// `official_api` for an own post, else the method of the newest capture, or `data_export`
    /// without one.
    pub method: String,
    /// The authority that this method proves.
    pub saved_authority: String,
    /// The first data export that named the post.
    pub data_export_id: Option<Uuid>,
}

/// Whether the official API or the browser of the owner showed the post at Threads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Availability {
    /// `available` for an own post or when a capture brought the text, else `unknown`.
    pub state: &'static str,
    /// When it was observed.
    pub observed_at: Option<WireTimestamp>,
}

/// The members that a listed post and a single post share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PostFacts {
    /// The `social_source_id` of the published facts.
    pub source_id: Uuid,
    /// The permalink.
    pub permalink: String,
    /// The handle in the permalink. No provider answer confirmed it.
    pub author: Option<String>,
    /// When the post first came into the library of the owner.
    pub collected_at: WireTimestamp,
    /// Always empty: no lane records media facts yet.
    pub media: [(); 0],
    /// How the post came into the archive.
    pub acquisition: Acquisition,
    /// The state of the post at Threads.
    pub availability: Availability,
}

/// A post in a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedPost {
    /// The shared members.
    #[serde(flatten)]
    pub facts: PostFacts,
    /// The first [`EXCERPT_CHARACTERS`] characters of the text.
    pub excerpt: Option<String>,
}

/// One post.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Post {
    /// The shared members.
    #[serde(flatten)]
    pub facts: PostFacts,
    /// The whole text, as plain text.
    pub text: Option<String>,
    /// Always empty: no lane records relations yet.
    pub relations: [(); 0],
}

/// What an import stored from one data export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportRecords {
    /// Distinct posts.
    pub posts: usize,
    /// All records: posts, and what gave no post or no text.
    pub processed: i64,
}

/// How one data export compares with the captures of the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportCompleteness {
    /// Posts in the export and in the captures.
    pub matched: usize,
    /// Posts only in the export.
    pub export_only: usize,
    /// Captured posts that the export does not name.
    pub capture_only: usize,
    /// Captures without an identity to compare.
    pub not_comparable: usize,
    /// The closed warning codes of the import.
    pub warnings: Vec<String>,
    /// What the comparison does not prove.
    pub disclaimer: &'static str,
}

/// One data export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DataExport {
    /// The identifier of the import run.
    pub data_export_id: Uuid,
    /// The state of the import run.
    pub state: String,
    /// When the archive was received.
    pub received_at: WireTimestamp,
    /// The size of the archive.
    pub size_bytes: i64,
    /// The closed failure class of a failed run.
    pub failure: Option<String>,
    /// What the import stored; empty until it completed.
    pub records: Option<ExportRecords>,
    /// The completeness report; empty until the import completed.
    pub completeness: Option<ExportCompleteness>,
}

/// Reads each field of a row type from the column of the same name.
macro_rules! from_row {
    ($row:ident { $($field:ident),+ $(,)? }) => {
        impl sqlx::FromRow<'_, sqlx::postgres::PgRow> for $row {
            fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
                use sqlx::Row as _;
                Ok(Self { $($field: row.try_get(stringify!($field))?),+ })
            }
        }
    };
}

/// What the evidence of one owner says about one post.
#[derive(Debug)]
pub(crate) struct OwnerEvidence {
    pub(crate) source_id: Uuid,
    pub(crate) permalink: String,
    /// The time of the data export that gave the text, else of the newest one that named the post.
    pub(crate) exported_at: Option<DateTime<Utc>>,
    pub(crate) export_text: Option<String>,
    /// The text that a browser of the owner showed, from the capture that Platform accepted last.
    /// Its first time is the clock of the browser and orders nothing. The second is Platform's.
    pub(crate) shown_text: Option<String>,
    pub(crate) shown_at: Option<DateTime<Utc>>,
    pub(crate) shown_accepted_at: Option<DateTime<Utc>>,
    /// When the official API gave the text of the own post, that text, and when it was published.
    pub(crate) official_at: Option<DateTime<Utc>>,
    pub(crate) official_text: Option<String>,
    pub(crate) published_at: Option<DateTime<Utc>>,
    /// The method and the time of the capture that Platform accepted last.
    pub(crate) saved_method: Option<String>,
    pub(crate) saved_at: Option<DateTime<Utc>>,
}

from_row!(OwnerEvidence {
    source_id,
    permalink,
    exported_at,
    export_text,
    shown_text,
    shown_at,
    shown_accepted_at,
    official_at,
    official_text,
    published_at,
    saved_method,
    saved_at
});

/// The shared record of the saved post at `permalink`. A new one says only that somebody saved the
/// post: no text, no state, and never who.
pub(crate) async fn ensure_post(
    connection: &mut PgConnection,
    permalink: &str,
    acquisition_method: &str,
    saved_authority: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query(
        "insert into threads_archive.posts \
         (post_id, provider_post_id, permalink, post_kind, acquisition_method, saved_authority, \
          upstream_status) \
         values ($1, split_part($2, '/', -1), $2, 'post', $3, $4, 'unknown') \
         on conflict do nothing",
    )
    .bind(Uuid::now_v7())
    .bind(permalink)
    .bind(acquisition_method)
    .bind(saved_authority)
    .execute(&mut *connection)
    .await?;
    // An author can take a new handle, so the code of the post decides, not the whole address.
    sqlx::query_scalar(
        "select post_id from threads_archive.posts \
         where provider_post_id = split_part($1, '/', -1) or permalink = $1 \
         order by provider_post_id = split_part($1, '/', -1) desc limit 1",
    )
    .bind(permalink)
    .fetch_one(connection)
    .await
}

/// Adds a new capture to the posts of its owner. A post that is already there keeps its place, and
/// an address with the handle replaces one without it.
pub(crate) async fn insert_captured(
    connection: &mut PgConnection,
    capture_id: Uuid,
) -> Result<(), sqlx::Error> {
    let (owner, permalink): (Uuid, String) = sqlx::query_as(
        "select user_ref, canonical_url from threads_archive.captures where capture_id = $1",
    )
    .bind(capture_id)
    .fetch_one(&mut *connection)
    .await?;
    sqlx::query(
        "insert into threads_archive.library_posts as known \
         (source_id, user_ref, provider_post_id, permalink, collected_at) \
         select $1, user_ref, split_part(canonical_url, '/', -1), canonical_url, accepted_at \
         from threads_archive.captures where capture_id = $2 \
         on conflict (user_ref, provider_post_id) do update set permalink = excluded.permalink \
         where split_part(known.permalink, '/', 4) = 't'",
    )
    .bind(source_identity(owner, &permalink))
    .bind(capture_id)
    .execute(connection)
    .await?;
    Ok(())
}

/// Adds a post of a data export to the posts of its owner, and marks it for publication when it says
/// something new. `exported_at` is the time of that export.
///
/// A post that is already there keeps its place and its first data export. A text replaces that of
/// an older export and never that of a newer one, and nothing that this export leaves out is removed.
/// Returns whether the post now has the time of this export, which then stands behind its fact.
pub(crate) async fn insert_imported(
    connection: &mut PgConnection,
    owner: Uuid,
    run_id: Uuid,
    exported_at: DateTime<Utc>,
    post: &SavedPost,
) -> Result<bool, sqlx::Error> {
    // `known` is the row that is there, and `newer` says whether this export gives its text.
    let shown: bool = sqlx::query_scalar(
        "insert into threads_archive.library_posts as known \
         (source_id, user_ref, provider_post_id, permalink, collected_at, data_export_id, \
          export_text, exported_at, export_saved_at, publish_due) \
         select $1, $2, $3, $4, started_at, run_id, $5, $6, $7, true \
         from threads_archive.export_runs where run_id = $8 \
         on conflict (user_ref, provider_post_id) do update set \
         permalink = case when split_part(known.permalink, '/', 4) = 't' \
           then excluded.permalink else known.permalink end, \
         data_export_id = coalesce(known.data_export_id, excluded.data_export_id), \
         export_saved_at = greatest(known.export_saved_at, excluded.export_saved_at), \
         (export_text, exported_at, publish_due) = ( \
           select case when newer then excluded.export_text else known.export_text end, \
             case when newer then excluded.exported_at \
                  when known.export_text is not null then known.exported_at \
                  else greatest(known.exported_at, excluded.exported_at) end, \
             known.publish_due \
               or (newer and known.export_text is distinct from excluded.export_text) \
           from (select excluded.export_text is not null \
             and (known.export_text is null or excluded.exported_at >= known.exported_at) \
             as newer) judged) \
         returning exported_at = $6",
    )
    .bind(source_identity(owner, &post.permalink))
    .bind(owner)
    .bind(&post.code)
    .bind(&post.permalink)
    .bind(&post.text)
    .bind(exported_at)
    .bind(post.saved_at)
    .bind(run_id)
    .fetch_one(connection)
    .await?;
    Ok(shown)
}

/// Reads what the evidence of `owner` says about a post. The lock on the row makes two
/// publications of one post follow each other.
pub(crate) async fn owner_evidence(
    connection: &mut PgConnection,
    owner: Uuid,
    provider_post_id: &str,
) -> Result<Option<OwnerEvidence>, sqlx::Error> {
    sqlx::query_as(
        "select p.source_id, p.permalink, p.exported_at, p.export_text, \
                p.official_at, p.official_text, p.published_at, \
                shown.post_text as shown_text, shown.captured_at as shown_at, \
                shown.accepted_at as shown_accepted_at, \
                saved.acquisition_method as saved_method, saved.captured_at as saved_at \
         from threads_archive.library_posts p \
         left join lateral ( \
           select post_text, captured_at, accepted_at from threads_archive.captures \
           where user_ref = p.user_ref \
             and split_part(canonical_url, '/', -1) = p.provider_post_id \
             and post_text is not null \
           order by accepted_at desc, capture_id desc limit 1) shown on true \
         left join lateral ( \
           select acquisition_method, captured_at from threads_archive.captures \
           where user_ref = p.user_ref \
             and split_part(canonical_url, '/', -1) = p.provider_post_id \
           order by accepted_at desc, capture_id desc limit 1) saved on true \
         where p.user_ref = $1 and p.provider_post_id = $2 for update of p",
    )
    .bind(owner)
    .bind(provider_post_id)
    .fetch_optional(connection)
    .await
}

/// Whether the owner holds an archived post through anything but the excluded capture or account:
/// another capture, a data export, or an official account of theirs.
pub(crate) async fn held_elsewhere(
    connection: &mut PgConnection,
    owner: Uuid,
    post_id: Uuid,
    capture_id: Option<Uuid>,
    account_id: Option<Uuid>,
) -> Result<bool, PersistenceError> {
    sqlx::query_scalar(
        "select exists (select 1 from threads_archive.captures \
             where user_ref = $1 and post_id = $2 and capture_id is distinct from $3) \
           or exists (select 1 from threads_archive.library_posts \
             join threads_archive.posts using (provider_post_id) \
             where user_ref = $1 and post_id = $2 \
               and (data_export_id is not null \
                    or (account_id is not null and account_id is distinct from $4)))",
    )
    .bind(owner)
    .bind(post_id)
    .bind(capture_id)
    .bind(account_id)
    .fetch_one(connection)
    .await
    .map_err(PersistenceError::Query)
}

/// Whether the listed post of a capture is there, and whether something else still holds it.
pub(crate) async fn holding_of_capture(
    connection: &mut PgConnection,
    capture_id: Uuid,
) -> Result<Option<bool>, PersistenceError> {
    sqlx::query_scalar(
        "select listed.data_export_id is not null or listed.account_id is not null or exists ( \
           select 1 from threads_archive.captures other \
           where other.user_ref = target.user_ref and other.capture_id <> target.capture_id \
             and split_part(other.canonical_url, '/', -1) = listed.provider_post_id) \
         from threads_archive.captures target \
         join threads_archive.library_posts listed on listed.user_ref = target.user_ref \
           and listed.provider_post_id = split_part(target.canonical_url, '/', -1) \
         where target.capture_id = $1",
    )
    .bind(capture_id)
    .fetch_optional(connection)
    .await
    .map_err(PersistenceError::Query)
}

/// Removes the listed post of a capture that is about to go, unless something else holds it.
pub(crate) async fn remove_captured(
    connection: &mut PgConnection,
    capture_id: Uuid,
) -> Result<(), PersistenceError> {
    if holding_of_capture(connection, capture_id).await? == Some(false) {
        sqlx::query(
            "delete from threads_archive.library_posts listed using threads_archive.captures target \
             where target.capture_id = $1 and listed.user_ref = target.user_ref \
               and listed.provider_post_id = split_part(target.canonical_url, '/', -1)",
        )
        .bind(capture_id)
        .execute(connection)
        .await
        .map_err(PersistenceError::Query)?;
    }
    Ok(())
}

/// Stores the own post that the official API gave for an account of `owner`. Returns whether it said
/// something new: a post, a text or a publication time. An answer without a text never erases one.
pub(crate) async fn insert_official(
    connection: &mut PgConnection,
    owner: Uuid,
    account_id: Uuid,
    post: &crate::threads_api::OwnPost,
) -> Result<bool, sqlx::Error> {
    let stored = sqlx::query(
        "insert into threads_archive.library_posts as known \
         (source_id, user_ref, provider_post_id, permalink, collected_at, account_id, official_text, \
          official_at, published_at, publish_due) \
         values ($1, $2, $3, $4, now(), $5, $6, now(), $7, true) \
         on conflict (user_ref, provider_post_id) do update set \
         account_id = excluded.account_id, permalink = excluded.permalink, \
         official_text = coalesce(excluded.official_text, known.official_text), \
         official_at = excluded.official_at, published_at = excluded.published_at, \
         publish_due = true \
         where known.account_id is distinct from excluded.account_id \
            or known.official_text is distinct from \
               coalesce(excluded.official_text, known.official_text) \
            or known.published_at is distinct from excluded.published_at \
            or split_part(known.permalink, '/', 4) = 't'",
    )
    .bind(source_identity(owner, post.permalink.as_str()))
    .bind(owner)
    .bind(&post.code)
    .bind(post.permalink.as_str())
    .bind(account_id)
    .bind(&post.text)
    .bind(post.published_at)
    .execute(connection)
    .await?;
    Ok(stored.rows_affected() > 0)
}

/// Takes the evidence of an account out of the posts of its owner. A post that no capture and no
/// data export holds leaves the list.
pub(crate) async fn remove_official(
    connection: &mut PgConnection,
    account_id: Uuid,
) -> Result<(), sqlx::Error> {
    for statement in [
        "delete from threads_archive.library_posts listed \
         where account_id = $1 and data_export_id is null and not exists ( \
           select 1 from threads_archive.captures \
           where user_ref = listed.user_ref \
             and split_part(canonical_url, '/', -1) = listed.provider_post_id)",
        "update threads_archive.library_posts set account_id = null, official_text = null, \
         official_at = null, published_at = null, \
         publish_due = publish_due and data_export_id is not null where account_id = $1",
    ] {
        sqlx::query(statement)
            .bind(account_id)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

struct PostRow {
    source_id: Uuid,
    permalink: String,
    collected_at: DateTime<Utc>,
    data_export_id: Option<Uuid>,
    method: String,
    saved_authority: String,
    text: Option<String>,
    shown_at: Option<DateTime<Utc>>,
}

from_row!(PostRow {
    source_id,
    permalink,
    collected_at,
    data_export_id,
    method,
    saved_authority,
    text,
    shown_at
});

struct ExportRow {
    run_id: Uuid,
    outcome: String,
    started_at: DateTime<Utc>,
    archive_byte_size: i64,
    records_processed: i64,
    warnings: Vec<String>,
    failure: Option<String>,
    completeness_report: Option<Json<CompletenessReport>>,
}

from_row!(ExportRow {
    run_id,
    outcome,
    started_at,
    archive_byte_size,
    records_processed,
    warnings,
    failure,
    completeness_report
});

// The text comes from the owner's own row, never from the shared posts table.
macro_rules! post_query {
    ($text:literal, $rest:literal) => {
        concat!(
            "select p.source_id, p.permalink, p.collected_at, p.data_export_id,
                    case when p.account_id is not null then 'official_api'
                         else coalesce(c.acquisition_method, 'data_export') end as method,
                    case when p.account_id is not null then 'authoritative_platform_state'
                         else coalesce(c.saved_authority, 'export_observation') end
                      as saved_authority, ",
            $text,
            " as text, coalesce(p.official_at, shown.captured_at) as shown_at
             from threads_archive.library_posts p
             left join lateral (
                 select acquisition_method, saved_authority
                 from threads_archive.captures
                 where user_ref = p.user_ref
                   and split_part(canonical_url, '/', -1) = p.provider_post_id
                 order by accepted_at desc, capture_id desc limit 1) c on true
             left join lateral (
                 select post_text, captured_at, accepted_at
                 from threads_archive.captures
                 where user_ref = p.user_ref
                   and split_part(canonical_url, '/', -1) = p.provider_post_id
                   and post_text is not null
                 order by accepted_at desc, capture_id desc limit 1) shown on true ",
            $rest
        )
    };
}

macro_rules! export_query {
    ($rest:literal) => {
        concat!(
            "select run_id, outcome, started_at, archive_byte_size, records_processed,
                    warnings, failure, completeness_report
             from threads_archive.export_runs ",
            $rest
        )
    };
}

/// One page of posts: owner, instant and identifier of the last key, row limit, excerpt length.
/// The coalesced bounds keep the row comparison an index condition on the first page too.
pub const POSTS_PAGE_QUERY: &str = post_query!(
    "left(coalesce(p.official_text,
                   case when shown.accepted_at > p.exported_at then shown.post_text end,
                   p.export_text, shown.post_text), $5)",
    "where p.user_ref = $1
       and (p.collected_at, p.source_id)
           < (coalesce($2, 'infinity'::timestamptz),
              coalesce($3, 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid))
     order by p.collected_at desc, p.source_id desc limit $4"
);

/// One page of data exports: owner, instant and identifier of the last key, row limit.
pub const EXPORTS_PAGE_QUERY: &str = export_query!(
    "where user_ref = $1
       and (started_at, run_id)
           < (coalesce($2, 'infinity'::timestamptz),
              coalesce($3, 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid))
     order by started_at desc, run_id desc limit $4"
);

impl Database {
    /// Reads one page of the captured, imported and own posts of `owner`, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`PersistenceError`] when the query fails.
    pub async fn posts_page(
        &self,
        owner: Uuid,
        after: Option<PageKey>,
        limit: u8,
    ) -> Result<Page<ListedPost>, PersistenceError> {
        let rows: Vec<PostRow> = sqlx::query_as(POSTS_PAGE_QUERY)
            .bind(owner)
            .bind(after.map(|key| key.at))
            .bind(after.map(|key| key.id))
            .bind(i64::from(limit) + 1)
            .bind(EXCERPT_CHARACTERS)
            .fetch_all(self.pool())
            .await
            .map_err(PersistenceError::Query)?;
        page(rows, limit, PostRow::key, |row| {
            let (facts, excerpt) = row.into_parts()?;
            Ok(ListedPost { facts, excerpt })
        })
    }

    /// Reads one post of `owner`. A post of another owner is as absent as a missing one.
    ///
    /// # Errors
    ///
    /// Returns [`PersistenceError`] when the query fails.
    pub async fn post(
        &self,
        owner: Uuid,
        source_id: Uuid,
    ) -> Result<Option<Post>, PersistenceError> {
        let row: Option<PostRow> = sqlx::query_as(post_query!(
            "coalesce(p.official_text,
                      case when shown.accepted_at > p.exported_at then shown.post_text end,
                      p.export_text, shown.post_text)",
            "where p.source_id = $1 and p.user_ref = $2"
        ))
        .bind(source_id)
        .bind(owner)
        .fetch_optional(self.pool())
        .await
        .map_err(PersistenceError::Query)?;
        row.map(|row| {
            let (facts, text) = row.into_parts()?;
            Ok(Post {
                facts,
                text,
                relations: [],
            })
        })
        .transpose()
    }

    /// Reads one page of the data exports of `owner`, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`PersistenceError`] when the query fails.
    pub async fn data_exports_page(
        &self,
        owner: Uuid,
        after: Option<PageKey>,
        limit: u8,
    ) -> Result<Page<DataExport>, PersistenceError> {
        let rows: Vec<ExportRow> = sqlx::query_as(EXPORTS_PAGE_QUERY)
            .bind(owner)
            .bind(after.map(|key| key.at))
            .bind(after.map(|key| key.id))
            .bind(i64::from(limit) + 1)
            .fetch_all(self.pool())
            .await
            .map_err(PersistenceError::Query)?;
        page(rows, limit, ExportRow::key, ExportRow::into_export)
    }

    /// Reads one data export of `owner`. One of another owner is as absent as a missing one.
    ///
    /// # Errors
    ///
    /// Returns [`PersistenceError`] when the query fails.
    pub async fn data_export(
        &self,
        owner: Uuid,
        run_id: Uuid,
    ) -> Result<Option<DataExport>, PersistenceError> {
        let row: Option<ExportRow> =
            sqlx::query_as(export_query!("where run_id = $1 and user_ref = $2"))
                .bind(run_id)
                .bind(owner)
                .fetch_optional(self.pool())
                .await
                .map_err(PersistenceError::Query)?;
        row.map(ExportRow::into_export).transpose()
    }
}

/// Cuts the row that only proves a next page, and keys the page by its last row.
fn page<R, T>(
    mut rows: Vec<R>,
    limit: u8,
    key: impl Fn(&R) -> PageKey,
    render: impl Fn(R) -> Result<T, PersistenceError>,
) -> Result<Page<T>, PersistenceError> {
    let more = rows.len() > usize::from(limit);
    rows.truncate(usize::from(limit));
    let next = if more { rows.last().map(key) } else { None };
    let items = rows.into_iter().map(render).collect::<Result<_, _>>()?;
    Ok(Page { items, next })
}

fn wire(value: DateTime<Utc>) -> Result<WireTimestamp, PersistenceError> {
    timestamp(value, Uuid::nil())
        .map_err(|error| PersistenceError::Query(sqlx::Error::Decode(Box::new(error))))
}

/// The handle that a permalink of the supported form names.
fn author(permalink: &str) -> Option<String> {
    let canonical = CanonicalizedUrl::try_from(permalink).ok()?;
    let handle = canonical.permalink().as_str().split('/').nth(3)?;
    handle.strip_prefix('@').map(str::to_owned)
}

impl PostRow {
    const fn key(&self) -> PageKey {
        PageKey {
            at: self.collected_at,
            id: self.source_id,
        }
    }

    fn into_parts(self) -> Result<(PostFacts, Option<String>), PersistenceError> {
        let facts = PostFacts {
            source_id: self.source_id,
            author: author(&self.permalink),
            permalink: self.permalink,
            collected_at: wire(self.collected_at)?,
            media: [],
            acquisition: Acquisition {
                method: self.method,
                saved_authority: self.saved_authority,
                data_export_id: self.data_export_id,
            },
            availability: Availability {
                state: match self.shown_at {
                    Some(_) => "available",
                    None => "unknown",
                },
                observed_at: self.shown_at.map(wire).transpose()?,
            },
        };
        Ok((facts, self.text))
    }
}

impl ExportRow {
    const fn key(&self) -> PageKey {
        PageKey {
            at: self.started_at,
            id: self.run_id,
        }
    }

    fn into_export(self) -> Result<DataExport, PersistenceError> {
        let report = self.completeness_report.map(|report| report.0);
        Ok(DataExport {
            data_export_id: self.run_id,
            state: self.outcome,
            received_at: wire(self.started_at)?,
            size_bytes: self.archive_byte_size,
            failure: self.failure,
            records: report.as_ref().map(|report| ExportRecords {
                posts: report.export_identities,
                processed: self.records_processed,
            }),
            completeness: report.map(|report| ExportCompleteness {
                matched: report.matched_captures,
                export_only: report.export_only,
                capture_only: report.capture_only,
                not_comparable: report.non_comparable_captures,
                warnings: self.warnings,
                disclaimer: EXPORT_DISCLAIMER,
            }),
        })
    }
}
