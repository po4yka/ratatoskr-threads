//! The list queries of the read routes start from the index on their page key.
//!
//! The behaviour of the routes is tested through the real handlers in
//! `services/threads-archive/tests/read_routes.rs`.

use chrono::{DateTime, Utc};
use sqlx::AssertSqlSafe;
use sqlx::postgres::PgArguments;
use uuid::Uuid;

use ratatoskr_threads_archive::library::{EXPORTS_PAGE_QUERY, POSTS_PAGE_QUERY};
use ratatoskr_threads_archive::test_support::TestDatabase;

const FILL: &str = "
    insert into threads_archive.captures
        (capture_id, user_ref, canonical_url, original_url, idempotency_key, acquisition_method,
         saved_authority, client_source, status, captured_at)
    select md5('capture' || n)::uuid, md5('owner' || n % 4)::uuid,
           'https://www.threads.net/@author/post/Plan' || n, 'https://www.threads.net/', n::text,
           'browser_extension', 'explicit_user_capture', 'browser_extension', 'accepted',
           timestamptz '2026-01-01Z' + n * interval '1 minute'
    from generate_series(1, 4000) n;
    insert into threads_archive.library_posts
        (source_id, user_ref, provider_post_id, permalink, collected_at)
    select md5('source' || capture_id::text)::uuid, user_ref,
           split_part(canonical_url, '/', 6), canonical_url, captured_at
    from threads_archive.captures;
    insert into threads_archive.capture_resolutions
        (resolution_id, capture_id, resolver_version, outcome, observed_at)
    select md5('resolution' || capture_id::text)::uuid, capture_id, 'test', 'resolved', captured_at
    from threads_archive.captures;
    insert into threads_archive.tombstones (tombstone_id, capture_id, availability, observed_at)
    select md5('tombstone' || capture_id::text)::uuid, capture_id, 'deleted', captured_at
    from threads_archive.captures;
    insert into threads_archive.export_runs
        (run_id, user_ref, archive_hash, archive_blob_ref, archive_byte_size, parser_version,
         outcome, started_at)
    select md5('run' || n)::uuid, md5('owner' || n % 4)::uuid, sha256(n::text::bytea),
           'synthetic/' || n, 1, 'test', 'running', timestamptz '2026-01-01Z' + n * interval '1 minute'
    from generate_series(1, 4000) n;
    analyze;";

async fn plan(
    pool: &sqlx::PgPool,
    query: &str,
    bind: impl Fn(
        sqlx::query::Query<'_, sqlx::Postgres, PgArguments>,
    ) -> sqlx::query::Query<'_, sqlx::Postgres, PgArguments>,
) -> Result<String, sqlx::Error> {
    use sqlx::Row as _;
    let explained = format!("explain {query}");
    let rows = bind(sqlx::query(AssertSqlSafe(explained)))
        .fetch_all(pool)
        .await?;
    let lines: Vec<String> = rows
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?;
    Ok(lines.join("\n"))
}

#[tokio::test]
async fn a_page_walks_the_index_of_its_key_without_a_sort() {
    let test = TestDatabase::create().await.expect("a test database");
    let pool = test.database.pool();
    sqlx::raw_sql(FILL)
        .execute(pool)
        .await
        .expect("synthetic rows");
    let owner: Uuid = sqlx::query_scalar("select md5('owner1')::uuid")
        .fetch_one(pool)
        .await
        .expect("an owner");
    let middle = DateTime::<Utc>::from_timestamp(1_767_300_000, 0).expect("an instant");

    for at in [None, Some(middle)] {
        let id = at.map(|_| Uuid::max());
        let posts = plan(pool, POSTS_PAGE_QUERY, |query| {
            query.bind(owner).bind(at).bind(id).bind(26_i64).bind(280)
        })
        .await
        .expect("a readable plan");
        let exports = plan(pool, EXPORTS_PAGE_QUERY, |query| {
            query.bind(owner).bind(at).bind(id).bind(26_i64)
        })
        .await
        .expect("a readable plan");
        for (text, index) in [
            (&posts, "library_posts_owner_idx"),
            (&posts, "captures_owner_post_idx"),
            (&posts, "capture_resolutions_capture_idx"),
            (&posts, "tombstones_capture_idx"),
            (&exports, "export_runs_owner_idx"),
        ] {
            assert!(text.contains(index), "{index} is not used:\n{text}");
        }
        for text in [&posts, &exports] {
            // The laterals may sort the few observations of one post, never the page itself.
            assert!(
                text.lines()
                    .take_while(|line| !line.contains("_owner_idx"))
                    .all(|line| !line.contains("Sort")),
                "a page is sorted:\n{text}"
            );
            assert!(
                text.contains("Index Cond: ((user_ref = ") && text.contains("ROW("),
                "the page key is not an index condition:\n{text}"
            );
        }
    }
    test.cleanup().await.expect("cleanup must drop");
}
