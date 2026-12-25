# Ratatoskr Threads

`ratatoskr-threads` is the Threads account and capture bounded context for Ratatoskr. A user can capture a post by its link. A capture keeps the link, the author in it and the time. A capture with the browser extension also keeps the text that the browser showed, which Knowledge analyses. A capture causes no request to Threads or Meta. The import of a Threads Data Export is library code: a user cannot start it, and its entry point waits for a decision of the owner. An operator can connect the Threads account of a user, and the service then reads the own posts of that user through the official API ([`docs/specs/own-account-sync.md`](docs/specs/own-account-sync.md)).

> **Status:** implementation plan items 1 through 9 are complete. Item 9 adds complete owner-deletion enumeration and downstream removal facts, and parser-version reprocessing with read-only dry-run fidelity. Not every capability runs in the service yet; see Project status.

> [!IMPORTANT]
> **Ratatoskr is in development.** No database holds data that has to survive a schema change.
> While this status holds, these two rules replace what the documents below plan:
>
> - the API and the database keep their first version. There is no `v2` and no later major
>   version.
> - the database has no migrations. One schema definition exists, and a schema change edits it in
>   place.
>
> Only the repository owner changes this status.

## Role in Ratatoskr

Threads does not currently provide Ratatoskr with an authoritative API for enumerating a personal user's complete native Saved list. This repository therefore keeps official account data and explicit Ratatoskr captures as separate ingestion lanes.

### Official account lane

An operator connects the account of a user with a command. The service then reads, with the permission `threads_basic`:

- the identity of the account;
- the own posts of the user.

It refreshes the token, and tells the user when a new grant is needed. Replies, interactions, insights and publishing need other permissions, and nothing asks for them.

### Explicit capture lane

A public Threads post is archived through a deliberate action:

```text
Threads
  -> Share
  -> Ratatoskr mobile Share Extension
  -> canonical permalink
  -> ratatoskr-threads
  -> saved link
```

Capture with `ratatoskr-browser-extension` also brings the text of the post, on a click of the user:

```text
Threads page
  -> click in the browser extension
  -> canonical permalink and text
  -> ratatoskr-threads
  -> normalized SocialSource
  -> analysis by Knowledge
```

## Core responsibilities

- explicit public-post captures;
- canonical permalinks;
- the text that the browser extension sends with a capture;
- user notes and capture provenance;
- versioned Threads Data Export imports, as library code without an entry point;
- normalized social-source events;
- preservation of raw provider records;
- read routes for the captured, imported and own posts and the data exports of a user ([`docs/specs/read-routes.md`](docs/specs/read-routes.md));
- the connection of a Threads account by an operator, its token, and the reading of its own posts.

The service does not use user passwords, server-side browser cookies, hidden bookmark APIs, or stealth automation.

## Authority and provenance

Every source records how it was acquired and what it proves:

```text
acquisition = OfficialApi | ShareExtension | BrowserExtension | SentLink | TelegramCapture | PublicResolution | DataExport | LegacyImport
saved_authority = ExplicitUserCapture | AuthoritativePlatformState | ExportObservation | LegacyObservation
```

The saved-authority vocabulary equals the published `ratatoskr-social-contracts` grammar value for value; `TelegramCapture` is the documented Threads extension (see `docs/CAPABILITY_MATRIX.md`). What each acquisition mode may prove is fixed by its authority ceiling in the capability matrix.

A typical captured post is represented as:

```text
platform = Threads
acquisition = ShareExtension
saved_authority = ExplicitUserCapture
native_saved_state = Unknown
```

This means Ratatoskr can reliably state that the user captured the post locally at a known time. It cannot claim that the post remains in the native Threads Saved list unless an official authoritative surface later provides that evidence.

## Owned data model

The service owns a `threads_archive.*` PostgreSQL schema, created from `schema.sql` and applied at
startup. The first version declares:

```text
accounts
credentials
credential_audit
account_sync_checkpoints
raw_objects
posts
post_revisions
post_relations
captures
social_sources
social_source_revisions
social_analysis_links
export_runs
export_records
library_posts
outbox
inbox
deletion_operations
deletion_effects
local_source_removals
blob_deletion_tasks
export_reprocessing_runs
export_reprocessing_items
```

The schema vocabulary is already enforced: acquisition methods (`official_api | share_extension | browser_extension |
sent_link | telegram_capture | public_resolution | data_export | legacy_import`) and saved authorities
(`explicit_user_capture | export_observation | authoritative_platform_state | legacy_observation`)
are closed CHECK constraints aligned with the published social-contract grammar, so a capture
cannot be stored as native Saved-list state. Large export archives, raw API
responses, and unknown provider records are stored in the content-addressed BlobStore.

## Lifecycle operations

Owner deletion schedules digest-verified BlobStore cleanup only after a database-wide reference
check; failure stays durable and retryable.

Capture and connection deletion are owner-bound, replay-safe operations. Preview and apply share a
complete table/blob classification and content-free counts. The final local holding publishes one
`social.source.removed.v1`; Knowledge owns deletion of derived analysis and late completion cannot
resurrect the local source.

`reprocess-export dry-run|apply` reinterprets a retained export under an explicitly registered
parser version. Dry-run is read-only and produces the same ordered report and fingerprints as
apply. This is operational parser reprocessing, not database migration tooling; development
databases still initialize only from the current `schema.sql`. Normal tests use synthetic/redacted
exports, so compatibility with a real protected export remains unverified until an authorized
fixture is exercised outside CI.

## Capture flow

Clients submit a capture through Platform with an idempotency key. Threads then:

1. validates and canonicalizes the URL;
2. deduplicates the explicit capture;
3. stores the link and, from the browser extension, the text of the post;
4. transactionally appends a contract-conformant `social.source.captured.v1` or `social.source.updated.v1` fact;
5. lets Knowledge analyse the text and end the operation, or ends the operation itself when no text is known.

A replay of the same capture converges on the same local source record while preserving new notes or collection links according to their owning context.

### Browser captures routed by Platform

A capture arrives as a `social.capture.requested.v1` command on `cmd.threads.capture.requested.v1`. One transaction stores the inbox marker, the capture, the fact and the operation reports, and every operation gets an end: from Knowledge when a text is known, and from this service when none is. [`docs/specs/explicit-capture-intake.md`](docs/specs/explicit-capture-intake.md) has the rules.

The outbox relay of `ratatoskr-service-runtime` publishes `platform.operation.reported.v1`, `social.source.captured.v1`, `social.source.updated.v1`, `social.source.removed.v1` and `platform.notification.raised.v1` to `evt.` plus the event type. `outbox.subject` carries a CHECK listing exactly those five, a failed publication records `attempt_count`, `last_error` and a backoff `next_attempt_at` so one failing row never starves the rows behind it, and an acknowledgement timeout is indistinguishable from a permission denial: check the NATS server log for a `Publish Violation`.

A supervised task that stops (the relay, a consumer or the outbox upkeep) makes `/health/ready` 503 with the check of its name and starts again in the same process. Without the broker the process still starts, serves the read routes and connects when the broker is up. See [`docs/specs/service-runtime.md`](docs/specs/service-runtime.md).

## Normalized post representation

The common social projection may include:

- local source ID and provider external ID;
- canonical URL;
- author identity and handle;
- post text;
- publication and edit timestamps;
- reply, quote, and repost relationships where exposed;
- capture time and client source;
- user note and local linkage metadata;
- raw provider record reference;
- upstream availability state.

Unknown fields remain available in raw records so parser upgrades do not require reacquiring the post.

## Unavailable and private content

Ratatoskr does not bypass account privacy, login requirements, regional restrictions, removal, or other provider controls.

When a post cannot be read, the service may retain:

- canonical URL;
- capture timestamp and source client;
- user note and local collection references;
- text that the browser extension sent on a click of the user;
- an optional user-uploaded screenshot or file with separate provenance.

A user upload is never relabeled as an official provider response.

## Data Export imports

Threads exports are immutable, versioned observations rather than one permanent schema. An
authenticated caller supplies its `user_ref`; receipt streaming hashes and stores the exact bytes
before any inspection, bounded to 64 MiB. The run is unique per owner and archive digest, so a
retry returns the existing receipt rather than replacing raw bytes or creating a second import.

The current parser accepts the synthetic/redacted `threads-export-v1` layout: a safe ZIP with
`threads_export.json`, sorted `posts` and directed `relations`. Inspection rejects path traversal,
absolute/backslash paths, more than 1,000 entries, path depth over 16, cumulative compressed bytes
over 64 MiB, declared decompressed bytes over 256 MiB, and a ratio above 100:1. Optional extraction
uses a caller-owned isolated directory and never writes an archive-supplied path outside it.

Each import reads the retained digest-verified blob, persists parser/version/run evidence, creates
normalized posts and relations transactionally, and publishes Data Export observations with
`export_observation` authority. Unknown ZIP sections remain linked to the immutable archive in
`export_records` and make the run `completed_with_warnings`; they are never guessed as a newer
schema or native Saved state.

The report counts distinct export identities, captured identities that match, export-only
identities, capture-only comparable identities, and captures lacking a stable identity. It is
owner-scoped evidence of overlap, not a deletion signal or a claim that the archive is a complete
native Saved list. A refused archive remains retained and its run is marked `failed` without a
normalized projection.

## Official account connection

`ratatoskr-threads-archive connect <user-uuid>` connects an account, and `disconnect <user-uuid>` ends the connection. No route takes part. [`docs/specs/official-oauth.md`](docs/specs/official-oauth.md) says what Meta needs, and [`docs/specs/operator-example.md`](docs/specs/operator-example.md#the-connection-of-a-threads-account) has the steps on the host.

The service publishes at most 10 own posts each hour, because Knowledge analyses each one for money.

Account synchronization and explicit captures are related by provider identity but remain distinct sources of authority.

## Linked content

External URLs from a post belong to `ratatoskr-extractor`; this service does not send those requests yet. `ratatoskr-knowledge` may then create a composite analysis that separates:

- what the Threads post states;
- what the linked document contains;
- how the sources relate;
- which claims map to which provenance.

The Threads service itself does not run LLM analysis or own the search index.

## Commands and events

The service exchanges these contracts today:

```text
consumes   social.capture.requested.v1
consumes   knowledge.deletion.acknowledged.v1
publishes  platform.operation.reported.v1
publishes  social.source.captured.v1
publishes  social.source.updated.v1
publishes  social.source.removed.v1   # local-library deletion, never a provider tombstone
```

The library links `knowledge.analysis.completed.v1` to a source, but the service binary does not consume it yet.

Handlers are idempotent under at-least-once delivery. Capture, import, and account-sync results retain separate provenance.

### Platform capture consumer

Threads requires a NATS endpoint at startup and reads the durable pull consumer
`threads_browser_capture` on `ratatoskr_commands`, filtered to
`cmd.threads.capture.requested.v1`. Platform preprovisions that consumer; the
Threads identity can only open it and cannot create broker topology. It accepts only a canonical
`SocialCaptureRequested` envelope whose provider is `threads`, acquisition is
`browser_extension` or `sent_link`, and saved authority is `explicit_user_capture`. The
consumer writes its inbox marker, capture record, and a queued
`platform.operation.reported.v1` outbox fact in one transaction; a duplicate
command ID has no additional effect.

For a command that it accepts, the consumer does not manufacture terminal unavailable, deleted, or
linked-article partial outcomes. A command that it cannot map gets one terminal report.

### Knowledge's acknowledgement of a removal

The `ratatoskr_events` stream drops its oldest message after 7 days or at 1 GiB, so a `social.source.removed.v1` fact that Knowledge has not consumed in time would be lost. Threads therefore keeps every removal until Knowledge answers with `knowledge.deletion.acknowledged.v1` and publishes the stored bytes again, with the same `event_id` as `Nats-Msg-Id`, while it is silent: the first copy follows `RATATOSKR__TOMBSTONE__RESEND_AFTER_SECONDS` (default 600, accepted 30 to 86400) after the first publication, each later wait doubles up to `RATATOSKR__TOMBSTONE__RESEND_CAP_SECONDS` (default 21600, at least the delay, at most 604800) and the resend never stops by count. The events stream collapses a repeated `Nats-Msg-Id` inside its 120 second duplicate window, which is why the default is 600 and the minimum of 30 exists for tests; a native smoke that wants to see a second copy in the stream must set at least 150.

The service owns the Edge-provisioned durable `ratatoskr_threads_deletion_acks` on `ratatoskr_events` (filter `evt.knowledge.deletion.acknowledged.v1`, explicit acknowledgements, 30 second ack wait). It verifies the durable at each start of the consumer, stays unready while the durable is missing or differs, and never creates one. A valid acknowledgement from `ratatoskr-knowledge` of family `social` sets `outbox.acknowledged_at` and `ack_outcome` on the removal with that `event_id` and tenant, which ends the resend. `refused` also ends it, raises an ERROR log line naming ids and the refusal class only and increments `threads_tombstone_refused_total`: the data stays in Knowledge and an operator must look. An acknowledgement that names no row of this service, another tenant's row or another family is acknowledged and ignored; a message that is not a valid acknowledgement from Knowledge is terminated.

`threads_unacknowledged_tombstones` and `threads_oldest_unacknowledged_tombstone_age_seconds` are on the operator listener. Readiness does not depend on them: a Knowledge outage must not make Threads unready. A removal that is not acknowledged is never deleted by privacy deletion.

### Deployment

The host runs one PostgreSQL database, `ratatoskr`, and every service connects to it as its own role. Provision this service in this order: Platform's `01-database-and-roles.sql`, the first Edge start, Platform's `02-grants.sql`, then `deploy/postgres/role.sql` of this repository as a PostgreSQL administrator (it creates `ratatoskr_threads` without a password, with `connect` and `create` on `ratatoskr`; set the password with `\password ratatoskr_threads`). The service creates its `threads_archive` schema from `schema.sql` at start. Then place the nkey seed at `/etc/ratatoskr/threads.nkey`, `/etc/ratatoskr/threads.conf` from `deploy/systemd/threads.conf.example`, the unit `deploy/systemd/ratatoskr-threads.service`, and the public key of the Threads stanza (`deploy/nats/identity.conf` is this service's copy of it) in the NATS `authorization.users` list. The stanza lets the identity subscribe only to `_INBOX_threads.>`, so `nats::connect` sets the inbox prefix `_INBOX_threads`; a build without the prefix cannot complete a JetStream request under that ACL, so reload NATS and deploy the services of one snapshot together. The development `compose.yaml` keeps its own database, `threads`, as a laptop convenience.

## Security invariants

1. No Threads password or user browser cookie is collected.
2. Official OAuth and supported public representations are the primary provider surfaces.
3. A capture requires an explicit user action or user-provided export.
4. Private-content controls are never bypassed.
5. Write scopes require a distinct consent flow.
6. Unknown export records are retained losslessly.
7. Absence from an export does not delete a local capture.
8. User-uploaded artifacts have separate provenance.
9. Other services never receive Threads credentials.

## Observability

The code defines these metrics:

```text
threads_blob_deletion_attempts_total
threads_build_info
threads_deletion_operations_total
threads_export_reprocessing_duration_seconds
threads_export_reprocessing_total
threads_oldest_unacknowledged_tombstone_age_seconds
threads_tombstone_refused_total
threads_unacknowledged_tombstones
```

Every operation records acquisition method, authority, parser version, warnings, and correlation identifiers.

## Non-goals

- Automatic authoritative mirroring of native Saved items without an official API.
- Server-side login or stealth browser scraping.
- Bypassing private or unavailable content restrictions.
- LLM analysis or search ownership.
- Treating local captures as provider-native saved state.
- Writing Ratatoskr tags and collections back to Threads.
- Claiming export completeness without validated evidence.

## Initial milestones

1. Define account, post, capture, export, and provenance schemas. ✓
2. Implement URL recognition and canonicalization. ✓
3. Add explicit capture, and the text of a post from the browser extension. ✓
4. Publish normalized social-source events. ✓
5. Integrate mobile Share Extensions and browser extension.
6. Connect an official account and keep its token. ✓
7. Read the own posts of a connected account. ✓ (without replies)
8. Add safe versioned Data Export imports. ✓ (library)
9. Integrate linked documents with Extractor and analysis with Knowledge.

## Workspace integration

`ratatoskr-workspace` pins this service (`workspace.toml` entry `threads` in the `social` profile, with the commit in `workspace.lock`) and its harness checks it against the rest of the fleet: the operator listener `9084` in the port allocation table, the Threads stanza and the Edge-provisioned durables `threads_browser_capture` and `ratatoskr_threads_deletion_acks` in the bus ACL and durable checks. No composed Compose profile starts this service, and no cross-service run covering it has been recorded: the social-capture flow of the native smoke of changeset XR-021 is not reported as run, so the hops from the browser extension through Platform to this service, and from its facts to Knowledge, rest on this repository's own broker and database tests. Those include the authorized-broker test `crates/threads-archive/tests/nats_inbox_prefix.rs`, which runs the shipped `deploy/nats/identity.conf` stanza on a private broker. The connection of an account and the reading of its own posts are covered only by a local fake of the API, and the Data Export import only by synthetic archives.

## Project status

Implementation plan items 1 through 9 exist: the service owns schema/provenance, explicit capture
with the text of the browser extension, social-source publication, the connection of an official account,
the reading of its own posts, safe raw-first Data Export reconciliation,
privacy deletion and parser reprocessing.

The service binary runs the capture consumer, the outbox relay, the deletion-acknowledgement
consumer and, when a Threads app is configured, the reader of the own posts, and serves the read routes on the product listener. The operator
command `reprocess-export` runs parser
reprocessing, and `connect` and `disconnect` change the connection of an account. No test calls the real API. Data Export receipt and import,
privacy deletion and Knowledge completion linkage are tested library capabilities
that nothing in the service starts yet. The entry point of the Data Export import waits for a
decision of the owner, so `/v1/threads/data-exports` answers an empty list until then. Provider writes (item 10) remain planned.
