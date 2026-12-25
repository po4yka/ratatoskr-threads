-- The Threads Archive database, in one file.
--
-- `ratatoskr-threads-archive` applies this at startup, to a fresh database. There is no migration
-- ledger and no incremental history: no database holds data that has to survive a schema change. A
-- schema change edits this file in place; the next fresh database has it.
--
-- One schema: `threads_archive` — everything the Threads bounded context owns. The table
-- inventory follows AGENTS.md's persistence vocabulary, which is the binding in-repo statement of
-- what this context owns.
--
-- Conventions, applied uniformly and stated once here:
--
--   * Identifiers are UUIDv7 minted by the application, never by the database. A database default
--     would produce v4, so there is deliberately no DEFAULT on any id column: a missing id is an
--     insert error rather than a silently wrong version.
--
--   * Closed vocabularies are `text` with a named CHECK, not a PostgreSQL enum: adding a value to
--     an enum cannot run inside one transaction and removing one is a table rewrite; a CHECK is
--     altered by one statement.
--
--   * Every timestamp is `timestamptz`. `timestamp` would silently record the server's local time.
--
--   * Hashes are stored in `bytea` and the column is named `*_hash`. No column here holds a
--     credential in a readable form: token material lives only as ciphertext produced inside this
--     bounded context (SECURITY.md).
--
--   * References to identifiers owned by other services (`*_ref`) or other schemas are plain uuid
--     columns with no REFERENCES clause. No foreign key crosses the schema boundary.
create schema threads_archive;

comment on schema threads_archive is
    'State owned exclusively by ratatoskr-threads. Accounts, own posts and replies, captures, '
    'Data Export imports, raw evidence, and the event machinery.';

-- ---------------------------------------------------------------------------------------------
-- accounts
-- ---------------------------------------------------------------------------------------------
--
-- A connected Threads account. One row per provider account; the provider identity is stable while
-- usernames and display attributes are mutable display data.

create table threads_archive.accounts (
    account_id          uuid        primary key,
    user_ref            uuid        not null,
    provider_account_id text        not null,
    username            text        not null,
    connection_status   text        not null,
    scopes              text        not null,
    connected_at        timestamptz not null,
    updated_at          timestamptz not null default now(),
    constraint accounts_provider_account_id_key unique (provider_account_id),
    constraint accounts_connection_status_check
        check (connection_status in ('connected', 'reauthorization_required', 'disconnected'))
);

-- A user has one connection at a time, so a command names only the user.
create unique index accounts_one_connection_idx on threads_archive.accounts (user_ref)
    where connection_status <> 'disconnected';

comment on table threads_archive.accounts is
    'Connected Threads accounts. user_ref names the Ratatoskr owner and crosses no schema.';

-- ---------------------------------------------------------------------------------------------
-- credentials
-- ---------------------------------------------------------------------------------------------
--
-- The provider token of a connection, encrypted inside this bounded context. No column holds
-- plaintext. Threads has no second token for the refresh: the token refreshes itself.

create table threads_archive.credentials (
    credential_id           uuid        primary key,
    account_id              uuid        not null,
    access_token_ciphertext bytea       not null,
    expires_at              timestamptz not null,
    refresh_after           timestamptz not null,
    created_at              timestamptz not null default now(),
    constraint credentials_account_id_key unique (account_id),
    constraint credentials_account_id_fkey foreign key (account_id)
        references threads_archive.accounts (account_id)
);

comment on table threads_archive.credentials is
    'The encrypted OAuth token of one account. A new token gets a new credential_id, so an answer '
    'about an earlier token changes nothing.';
comment on column threads_archive.credentials.refresh_after is
    'When the next refresh is tried. A failed try moves it, and expires_at is the end.';

-- Non-secret credential lifecycle evidence. It outlives the credential row, so that an operator can
-- explain the account state without the token.
create table threads_archive.credential_audit (
    audit_id    uuid        primary key,
    account_id  uuid        not null,
    event_kind  text        not null,
    occurred_at timestamptz not null default now(),
    constraint credential_audit_account_id_fkey foreign key (account_id)
        references threads_archive.accounts (account_id),
    constraint credential_audit_event_kind_check
        check (event_kind in
            ('connected', 'refreshed', 'disconnected', 'reauthorization_required'))
);

comment on table threads_archive.credential_audit is
    'Non-secret official OAuth lifecycle evidence. Never contains token values or ciphertext.';

create table threads_archive.account_sync_checkpoints (
    account_id  uuid        primary key,
    listed_at   timestamptz,
    next_run_at timestamptz not null default now(),
    constraint account_sync_checkpoints_account_id_fkey foreign key (account_id)
        references threads_archive.accounts (account_id)
);

comment on table threads_archive.account_sync_checkpoints is
    'When the last complete listing of the own posts of an account began, null before the first one, '
    'and when the next run is due. A listing that stops half-way does not change listed_at.';

-- ---------------------------------------------------------------------------------------------
-- raw_objects
-- ---------------------------------------------------------------------------------------------
--
-- Raw evidence before normalization: API payloads, export sections, unknown
-- records preserved for future parser versions, and separately-provenanced user uploads.

create table threads_archive.raw_objects (
    raw_object_id uuid        primary key,
    object_kind   text        not null,
    blob_ref      text        not null,
    content_hash  bytea       not null,
    byte_size     bigint      not null,
    media_type    text        not null,
    observed_at   timestamptz not null,
    account_id    uuid,
    constraint raw_objects_account_id_fkey foreign key (account_id)
        references threads_archive.accounts (account_id),
    constraint raw_objects_object_kind_check
        check (object_kind in
            ('api_response', 'export_archive', 'export_section', 'unknown_export_record',
             'user_upload'))
);

comment on table threads_archive.raw_objects is
    'Content-addressed raw evidence. Bodies live in the BlobStore; rows reference them.';
comment on column threads_archive.raw_objects.account_id is
    'The account whose token got an answer of the official API. The answer goes with the account.';

create index raw_objects_account_idx on threads_archive.raw_objects (account_id, content_hash)
    where account_id is not null;

-- ---------------------------------------------------------------------------------------------
-- posts
-- ---------------------------------------------------------------------------------------------
--
-- One row for each provider post, shared by every owner who holds it: own posts from the official
-- lane, posts of a Data Export, and posts that somebody captured. No text is here, because each text
-- is the evidence of one owner. The provenance is that of the first observation.

create table threads_archive.posts (
    post_id            uuid        primary key,
    provider_post_id   text,
    permalink          text        not null,
    post_kind          text        not null,
    acquisition_method text        not null,
    saved_authority    text        not null,
    upstream_status    text        not null,
    created_at         timestamptz not null default now(),
    updated_at         timestamptz not null default now(),
    constraint posts_provider_post_id_key unique (provider_post_id),
    constraint posts_permalink_key unique (permalink),
    constraint posts_post_kind_check
        check (post_kind in ('post', 'reply', 'repost', 'quote')),
    constraint posts_acquisition_method_check
        check (acquisition_method in
            ('official_api', 'share_extension', 'browser_extension', 'sent_link',
             'telegram_capture', 'public_resolution', 'data_export', 'legacy_import')),
    constraint posts_saved_authority_check
        check (saved_authority in
            ('explicit_user_capture', 'export_observation', 'authoritative_platform_state',
             'legacy_observation')),
    constraint posts_upstream_status_check
        check (upstream_status in
            ('active', 'deleted', 'private_or_inaccessible', 'author_unavailable',
             'temporarily_unavailable', 'unknown'))
);

comment on table threads_archive.posts is
    'Normalized post sources with mandatory acquisition and saved-authority provenance.';

create table threads_archive.post_revisions (
    revision_id    uuid        primary key,
    post_id        uuid        not null,
    raw_object_id  uuid        not null,
    parser_version text        not null,
    observed_at    timestamptz not null,
    constraint post_revisions_post_id_fkey foreign key (post_id)
        references threads_archive.posts (post_id),
    constraint post_revisions_raw_object_id_fkey foreign key (raw_object_id)
        references threads_archive.raw_objects (raw_object_id)
);

comment on table threads_archive.post_revisions is
    'Append-only normalized projections of immutable provider raw evidence.';

comment on constraint posts_acquisition_method_check on threads_archive.posts is
    'How this record was obtained. Closed vocabulary; never silently upgraded. The values equal '
    'the published social-contract grammar plus telegram_capture, the documented Threads '
    'capture-client lane.';
comment on constraint posts_saved_authority_check on threads_archive.posts is
    'What the acquisition proves about saved state, equal to the published social-contract '
    'grammar value for value: records of a capture may never exceed '
    'explicit_user_capture; official_api own-account records may carry '
    'authoritative_platform_state; exports prove export_observation; monolith migrations prove '
    'legacy_observation. Threads exposes no native Saved surface, so no value asserts '
    'membership in one.';

-- ---------------------------------------------------------------------------------------------
-- captures
-- ---------------------------------------------------------------------------------------------
--
-- An explicit Ratatoskr capture proves the user saved an item TO Ratatoskr at captured_at. It does
-- not prove membership in any native list — Threads exposes none. The saved-authority CHECK makes
-- the misrepresentation physically unstorable.

create table threads_archive.captures (
    capture_id         uuid        primary key,
    user_ref           uuid        not null,
    post_id            uuid        not null,
    idempotency_key    text        not null,
    canonical_url      text        not null,
    original_url       text        not null,
    acquisition_method text        not null,
    saved_authority    text        not null,
    client_source      text        not null,
    note               text,
    post_text          text,
    captured_at        timestamptz not null,
    accepted_at        timestamptz not null,
    created_at         timestamptz not null default now(),
    constraint captures_post_id_fkey foreign key (post_id)
        references threads_archive.posts (post_id),
    constraint captures_user_ref_idempotency_key_key unique (user_ref, idempotency_key),
    constraint captures_acquisition_method_check
        check (acquisition_method in
            ('official_api', 'share_extension', 'browser_extension', 'sent_link',
             'telegram_capture', 'public_resolution', 'data_export', 'legacy_import')),
    constraint captures_saved_authority_check
        check (saved_authority in
            ('explicit_user_capture', 'export_observation', 'authoritative_platform_state',
             'legacy_observation')),
    constraint captures_client_source_check
        check (client_source in
            ('ios_share_extension', 'android_share_target', 'browser_extension', 'sent_link',
             'telegram')),
    constraint captures_only_the_extension_gives_a_text_check
        check (post_text is null or acquisition_method = 'browser_extension')
);

comment on table threads_archive.captures is
    'Explicit user captures. original_url preserves the submitted URL text byte-for-byte beside the '
    'canonical permalink.';

comment on column threads_archive.captures.captured_at is
    'The time that the device of the user states. Its clock can be wrong, so it orders nothing.';
comment on column threads_archive.captures.accepted_at is
    'When Platform accepted the capture: the issued_at of its command. The newest one is current, '
    'also when the bus delivers the commands in another order.';
comment on column threads_archive.captures.post_text is
    'The text of the post as the browser of this owner showed it at captured_at. The device states '
    'it, not the provider, so it counts for this owner only. Null when the capture had none.';

-- The captures of one post of one owner. The last part of a canonical URL is the post code, which
-- is the provider identity of a captured post.
create index captures_owner_post_idx
    on threads_archive.captures (user_ref, split_part(canonical_url, '/', -1), accepted_at desc);

-- The texts among them, so that the newest one is found without a sort.
create index captures_owner_text_idx
    on threads_archive.captures (user_ref, split_part(canonical_url, '/', -1), accepted_at desc)
    where post_text is not null;

comment on constraint captures_acquisition_method_check on threads_archive.captures is
    'How the capture reached this service. Closed vocabulary; enforced by the database. The '
    'values equal the published social-contract grammar plus telegram_capture, the documented '
    'Threads capture-client lane.';
comment on constraint captures_saved_authority_check on threads_archive.captures is
    'The authority the capture proves, equal to the published social-contract grammar value for '
    'value. ExplicitUserCapture is the honest ceiling for a share; no value here may claim '
    'membership in a native platform Saved list.';

-- ---------------------------------------------------------------------------------------------
-- social-source projections
-- ---------------------------------------------------------------------------------------------
--
-- One tenant can hold a provider post through several capture intents. The projection keeps that
-- library identity stable. It has one revision for each content that was published, so that the
-- linkage of Knowledge names an exact fact.

create table threads_archive.social_sources (
    social_source_id uuid        primary key,
    user_ref         uuid        not null,
    post_id          uuid        not null,
    first_capture_id uuid,
    created_at       timestamptz not null default now(),
    constraint social_sources_user_post_key unique (user_ref, post_id),
    constraint social_sources_post_id_fkey foreign key (post_id)
        references threads_archive.posts (post_id),
    constraint social_sources_first_capture_id_fkey foreign key (first_capture_id)
        references threads_archive.captures (capture_id)
);

comment on table threads_archive.social_sources is
    'Tenant-scoped stable identities for normalized Threads posts published as SocialSource facts; first_capture_id is null for official account observations.';

create table threads_archive.social_source_revisions (
    source_revision_id uuid        primary key,
    social_source_id   uuid        not null,
    content_digest     text        not null,
    snapshot           jsonb       not null,
    observed_at        timestamptz not null,
    constraint social_source_revisions_source_digest_key
        unique (social_source_id, content_digest),
    constraint social_source_revisions_social_source_id_fkey foreign key (social_source_id)
        references threads_archive.social_sources (social_source_id)
);

comment on table threads_archive.social_source_revisions is
    'Published source revisions, keyed by the digest Knowledge uses for linkage. observed_at is the '
    'last time that this content was published, and snapshot is what that fact said.';

create table threads_archive.social_analysis_links (
    completion_event_id uuid        primary key,
    user_ref            uuid        not null,
    social_source_id    uuid        not null,
    content_digest      text        not null,
    completed_at        timestamptz not null,
    linked_at           timestamptz not null default now(),
    constraint social_analysis_links_social_source_id_fkey foreign key (social_source_id)
        references threads_archive.social_sources (social_source_id),
    constraint social_analysis_links_source_digest_fkey foreign key (social_source_id, content_digest)
        references threads_archive.social_source_revisions (social_source_id, content_digest)
);

comment on table threads_archive.social_analysis_links is
    'Privacy-safe Knowledge completion linkage for an exact published source revision; no result body or Knowledge run identity is stored.';

-- ---------------------------------------------------------------------------------------------
-- export_runs
-- ---------------------------------------------------------------------------------------------
--
-- One immutable Data Export archive per run: its hash, its BlobStore reference, and who parsed it.
-- Absence of a category in one export never proves deletion downstream.

create table threads_archive.export_runs (
    run_id              uuid        primary key,
    user_ref            uuid        not null,
    archive_hash        bytea       not null,
    archive_blob_ref    text        not null,
    archive_byte_size   bigint      not null,
    detected_version    text,
    parser_version      text        not null,
    outcome             text        not null,
    records_processed   bigint      not null default 0,
    warnings            text[]      not null default '{}',
    failure             text,
    completeness_report jsonb,
    started_at          timestamptz not null default now(),
    finished_at         timestamptz,
    next_portion_at     timestamptz,
    constraint export_runs_user_archive_hash_key unique (user_ref, archive_hash),
    constraint export_runs_outcome_check
        check (outcome in ('running', 'completed', 'completed_with_warnings', 'failed')),
    constraint export_runs_a_failure_names_its_reason_check
        check ((outcome = 'failed') = (failure is not null))
);

create index export_runs_owner_idx
    on threads_archive.export_runs (user_ref, started_at desc, run_id desc);

-- The archives that still have to be imported, the oldest first.
create index export_runs_running_idx on threads_archive.export_runs (started_at, run_id)
    where outcome = 'running';

comment on table threads_archive.export_runs is
    'One archive of one owner, and the import of it with its completeness evidence. The same archive '
    'again is the same run.';
comment on column threads_archive.export_runs.failure is
    'The closed code of a failed import. Each one has a message that tells the user what to do.';
comment on column threads_archive.export_runs.next_portion_at is
    'When the next few posts of this owner may be published. Every finished run of an owner has the '
    'same time, so a second export does not double the cost.';

-- ---------------------------------------------------------------------------------------------
-- export_operations
-- ---------------------------------------------------------------------------------------------
--
-- The Platform operations that delivered an archive. Each one gets one terminal report, also when
-- the archive was already there.

create table threads_archive.export_operations (
    operation_id uuid        primary key,
    run_id       uuid        not null,
    received_at  timestamptz not null default now(),
    reported_at  timestamptz,
    constraint export_operations_run_id_fkey foreign key (run_id)
        references threads_archive.export_runs (run_id)
);

create index export_operations_unreported_idx on threads_archive.export_operations (run_id)
    where reported_at is null;

comment on table threads_archive.export_operations is
    'Which import each Platform operation waits for, and when its end was reported.';

-- ---------------------------------------------------------------------------------------------
-- export_records
-- ---------------------------------------------------------------------------------------------
--
-- Per-record outcomes of an export run: normalized records, unknown records and sections retained
-- losslessly, conflicts left unresolved rather than merged, and warnings.

create table threads_archive.export_records (
    record_id          uuid        primary key,
    run_id             uuid        not null,
    record_kind        text        not null,
    category           text,
    provider_record_id text,
    raw_object_id      uuid,
    payload            jsonb,
    processed_at       timestamptz not null default now(),
    constraint export_records_run_id_fkey foreign key (run_id)
        references threads_archive.export_runs (run_id),
    constraint export_records_raw_object_id_fkey foreign key (raw_object_id)
        references threads_archive.raw_objects (raw_object_id),
    constraint export_records_record_kind_check
        check (record_kind in
            ('normalized', 'unknown_record', 'unknown_section', 'conflict', 'warning'))
);

comment on table threads_archive.export_records is
    'What one export run did per record, including every unknown record it refused to drop.';

-- ---------------------------------------------------------------------------------------------
-- library_posts
-- ---------------------------------------------------------------------------------------------
--
-- The posts that the read routes list for one owner. `posts` is shared between owners, so neither
-- the list, its order nor an owner's own evidence can come from there.

create table threads_archive.library_posts (
    source_id        uuid        primary key,
    user_ref         uuid        not null,
    provider_post_id text        not null,
    permalink        text        not null,
    collected_at     timestamptz not null,
    data_export_id   uuid,
    export_text      text,
    exported_at      timestamptz,
    export_saved_at  timestamptz,
    account_id       uuid,
    official_text    text,
    official_at      timestamptz,
    published_at     timestamptz,
    publish_due      boolean     not null default false,
    constraint library_posts_user_post_key unique (user_ref, provider_post_id),
    constraint library_posts_data_export_id_fkey foreign key (data_export_id)
        references threads_archive.export_runs (run_id),
    constraint library_posts_account_id_fkey foreign key (account_id)
        references threads_archive.accounts (account_id),
    constraint library_posts_official_evidence_names_its_account
        check ((account_id is null) = (official_at is null)
               and (account_id is not null
                    or (official_text is null and published_at is null))),
    constraint library_posts_only_an_observation_waits_for_publication
        check (not publish_due or account_id is not null or data_export_id is not null)
);

create index library_posts_account_idx on threads_archive.library_posts (account_id)
    where account_id is not null;

-- The own posts whose fact still has to go, newest first.
create index library_posts_publish_due_idx
    on threads_archive.library_posts (account_id, published_at desc nulls last, source_id)
    where publish_due;

-- The posts of data exports whose fact still has to go, the last saved first.
create index library_posts_export_due_idx
    on threads_archive.library_posts (user_ref, export_saved_at desc nulls last, source_id)
    where publish_due and data_export_id is not null;

create index library_posts_owner_idx
    on threads_archive.library_posts (user_ref, collected_at desc, source_id desc);

comment on table threads_archive.library_posts is
    'Each captured, imported or own post of an owner once, under its social_source_id. collected_at and '
    'source_id order the list and never change.';
comment on column threads_archive.library_posts.data_export_id is
    'The first data export of this owner that named the post; null without one.';
comment on column threads_archive.library_posts.export_text is
    'The text from the data exports of this owner. Between it and the text of a capture, the newer one wins.';
comment on column threads_archive.library_posts.exported_at is
    'The time of the export that gave export_text, else of the newest one that named the post. It is the '
    'time of the last save in that export, because the file does not say when it was made.';
comment on column threads_archive.library_posts.export_saved_at is
    'When the owner saved the post at Threads, as the newest data export says.';
comment on column threads_archive.library_posts.account_id is
    'The connected account of this owner that published the post, as the official API said.';
comment on column threads_archive.library_posts.official_text is
    'The text from the official API. It wins over every other text.';
comment on column threads_archive.library_posts.official_at is
    'When the official API first gave this text and this publication time.';
comment on column threads_archive.library_posts.publish_due is
    'Evidence of the official API or of a data export is stored and its fact was not queued yet: each '
    'hour queues a few.';

-- ---------------------------------------------------------------------------------------------
-- outbox
-- ---------------------------------------------------------------------------------------------
--
-- The columns up to undeliverable_at, their constraints and outbox_unpublished_idx are the
-- definition of ratatoskr-service-runtime (crates/service-runtime/sql/messaging.sql in
-- ratatoskr-contracts); crates/threads-archive/tests/messaging_tables.rs compares them. The other
-- columns, constraints and the second index belong to this service.

create table threads_archive.outbox (
    message_id       uuid        primary key,
    position         bigint      generated always as identity,
    subject          text        not null,
    payload          jsonb       not null,
    enqueued_at      timestamptz not null default clock_timestamp(),
    attempt_count    integer     not null default 0,
    next_attempt_at  timestamptz not null default clock_timestamp(),
    claimed_by       uuid,
    claimed_until    timestamptz,
    published_at     timestamptz,
    stream_sequence  bigint,
    last_error       text,
    undeliverable_at timestamptz,
    acknowledged_at  timestamptz,
    ack_outcome      text,
    resend_count     integer     not null default 0,

    constraint outbox_subject_is_a_message_subject
        check (subject ~ '^(cmd|evt)(\.[a-z][a-z0-9_-]*){2,}\.v[1-9][0-9]*$'),
    constraint outbox_payload_is_an_object
        check (jsonb_typeof(payload) = 'object'),
    constraint outbox_attempt_count_is_not_negative
        check (attempt_count >= 0),
    constraint outbox_claim_is_whole
        check ((claimed_by is null) = (claimed_until is null)),
    constraint outbox_last_error_is_a_class
        check (last_error ~ '^[a-z][a-z0-9_]{0,63}$'),
    constraint outbox_has_one_final_state
        check (published_at is null or undeliverable_at is null),
    constraint outbox_subject_is_known
        check (subject in ('evt.platform.operation.reported.v1',
                           'evt.social.source.captured.v1',
                           'evt.social.source.updated.v1',
                           'evt.social.source.removed.v1',
                           'evt.platform.notification.raised.v1')),
    constraint outbox_ack_outcome_check
        check (ack_outcome in ('applied', 'refused')),
    constraint outbox_resend_count_is_not_negative
        check (resend_count >= 0),
    constraint outbox_only_removals_are_acknowledged
        check (subject = 'evt.social.source.removed.v1'
               or (acknowledged_at is null and ack_outcome is null and resend_count = 0))
);

comment on table threads_archive.outbox is
    'Transactional outbox. Rows become at-least-once publications; replay converges. subject is a '
    'closed list, one entry per subject the relay publishes to; last_error is a content-free '
    'failure class. Only evt.social.source.removed.v1 rows use acknowledged_at, ack_outcome and '
    'resend_count: Knowledge acknowledges every applied or refused removal, and the service sets '
    'published_at back to null until it does, so the relay publishes the stored bytes again '
    '(XR-021 CONTRACTS.md R5-11).';

create index outbox_unpublished_idx on threads_archive.outbox (position)
    where published_at is null and undeliverable_at is null;

create index outbox_unacknowledged_idx on threads_archive.outbox (published_at)
    where acknowledged_at is null and subject = 'evt.social.source.removed.v1';

-- ---------------------------------------------------------------------------------------------
-- inbox
-- ---------------------------------------------------------------------------------------------

create table threads_archive.inbox (
    consumer    text        not null,
    message_id  uuid        not null,
    subject     text        not null,
    outcome     text        not null,
    consumed_at timestamptz not null default clock_timestamp(),

    constraint inbox_message_is_consumed_once
        primary key (consumer, message_id),
    constraint inbox_outcome_is_known
        check (outcome in ('applied', 'skipped', 'rejected'))
);

comment on table threads_archive.inbox is
    'Consumer inbox deduplication under at-least-once delivery, as ratatoskr-service-runtime '
    'defines it. Rows older than 8 days are deleted.';

-- ---------------------------------------------------------------------------------------------
-- item-9 lifecycle operations
-- ---------------------------------------------------------------------------------------------
--
-- These are first-version definitions, not a migration ledger. Deletion audit is deliberately
-- structural: it contains identifiers, closed classes and counts, never content-bearing JSON.

create table threads_archive.deletion_operations (
    operation_id uuid        primary key,
    user_ref     uuid        not null,
    target_kind  text        not null,
    target_id    uuid        not null,
    reason       text        not null,
    state        text        not null,
    requested_at timestamptz not null,
    updated_at   timestamptz not null default now(),
    finished_at  timestamptz,
    constraint deletion_operations_target_check
        check (target_kind in ('capture', 'connection')),
    constraint deletion_operations_reason_check
        check (reason in ('user_requested', 'retention_policy')),
    constraint deletion_operations_state_check
        check (state in ('planned', 'database_committed', 'pending_blob_deletion', 'complete', 'failed')),
    constraint deletion_operations_owner_operation_key unique (user_ref, operation_id)
);

comment on table threads_archive.deletion_operations is
    'Content-free owner deletion audit and idempotency identity; target rows may be physically gone.';

create table threads_archive.deletion_effects (
    operation_id   uuid   not null,
    data_class     text   not null,
    action         text   not null,
    affected_count bigint not null,
    primary key (operation_id, data_class, action),
    constraint deletion_effects_operation_id_fkey foreign key (operation_id)
        references threads_archive.deletion_operations (operation_id),
    constraint deletion_effects_data_class_check
        check (data_class ~ '^[a-z][a-z0-9_]{0,63}$'),
    constraint deletion_effects_action_check
        check (action in ('delete', 'detach', 'retain_audit', 'retain_shared', 'not_applicable')),
    constraint deletion_effects_count_check check (affected_count >= 0)
);

comment on table threads_archive.deletion_effects is
    'Bounded per-class row/blob counts for one deletion; no payload, URL, note, token, or body.';

create table threads_archive.local_source_removals (
    user_ref         uuid        not null,
    social_source_id uuid        not null,
    post_id          uuid        not null,
    operation_id     uuid        not null,
    reason           text        not null,
    removed_at       timestamptz not null,
    primary key (user_ref, social_source_id),
    constraint local_source_removals_operation_id_fkey foreign key (operation_id)
        references threads_archive.deletion_operations (operation_id),
    constraint local_source_removals_reason_check
        check (reason in ('user_requested', 'retention_policy'))
);

comment on table threads_archive.local_source_removals is
    'Content-free local-library removal guard; distinct from a deletion at the provider. '
    'removed_at is the last removal, and a capture command that Platform issued before it is refused.';

create table threads_archive.blob_deletion_tasks (
    task_id            uuid        primary key,
    operation_id       uuid,
    blob_ref           text        not null,
    content_hash       bytea       not null,
    state              text        not null,
    attempt_count      integer     not null default 0,
    last_failure_class text,
    created_at         timestamptz not null default now(),
    updated_at         timestamptz not null default now(),
    completed_at       timestamptz,
    constraint blob_deletion_tasks_operation_id_fkey foreign key (operation_id)
        references threads_archive.deletion_operations (operation_id),
    constraint blob_deletion_tasks_blob_key unique (blob_ref, content_hash),
    constraint blob_deletion_tasks_state_check
        check (state in ('pending', 'complete')),
    constraint blob_deletion_tasks_attempt_count_check check (attempt_count >= 0),
    constraint blob_deletion_tasks_failure_class_check
        check (last_failure_class is null or last_failure_class in
            ('storage_unavailable', 'digest_mismatch', 'still_referenced'))
);

comment on table threads_archive.blob_deletion_tasks is
    'Durable idempotent deletion of an unreferenced service-owned content-addressed object.';

create table threads_archive.export_reprocessing_runs (
    reprocessing_run_id uuid        primary key,
    operation_id       uuid        not null,
    export_run_id      uuid        not null,
    user_ref           uuid        not null,
    detected_version   text        not null,
    parser_version     text        not null,
    state              text        not null,
    plan_fingerprint   text        not null,
    state_fingerprint  text        not null,
    checkpoint_item_key text,
    report             jsonb,
    started_at         timestamptz not null default now(),
    updated_at         timestamptz not null default now(),
    finished_at        timestamptz,
    constraint export_reprocessing_runs_export_run_id_fkey foreign key (export_run_id)
        references threads_archive.export_runs (run_id),
    constraint export_reprocessing_runs_owner_operation_key unique (user_ref, operation_id),
    constraint export_reprocessing_runs_state_check
        check (state in ('running', 'completed', 'completed_with_warnings', 'failed')),
    constraint export_reprocessing_runs_version_check
        check (length(detected_version) between 1 and 128 and length(parser_version) between 1 and 128),
    constraint export_reprocessing_runs_fingerprint_check
        check (length(plan_fingerprint) = 64 and length(state_fingerprint) = 64)
);

comment on table threads_archive.export_reprocessing_runs is
    'Separate parser-version operation over one immutable original export receipt; never a schema migration.';

create table threads_archive.export_reprocessing_items (
    reprocessing_run_id uuid   not null,
    item_key            text   not null,
    classification      text   not null,
    state               text   not null,
    prospective_digest  text,
    applied_digest      text,
    primary key (reprocessing_run_id, item_key),
    constraint export_reprocessing_items_run_id_fkey foreign key (reprocessing_run_id)
        references threads_archive.export_reprocessing_runs (reprocessing_run_id),
    constraint export_reprocessing_items_item_key_check check (length(item_key) between 1 and 512),
    constraint export_reprocessing_items_classification_check
        check (classification in
            ('normalized', 'unknown_record', 'unknown_section', 'conflict', 'warning', 'omitted')),
    constraint export_reprocessing_items_state_check
        check (state in ('planned', 'applied', 'skipped', 'conflict', 'warning')),
    constraint export_reprocessing_items_digest_check check (
        (prospective_digest is null or length(prospective_digest) = 64)
        and (applied_digest is null or length(applied_digest) = 64)
    )
);

comment on table threads_archive.export_reprocessing_items is
    'Content-free deterministic checkpoint and digest outcome for one retained-export item.';
