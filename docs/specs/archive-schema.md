# Archive schema

The PostgreSQL schema `threads_archive`, which only this service owns. The database enforces the vocabularies
and identities below, whatever the calling code does.

## Definition

- `schema.sql` is the only definition. An empty database gets exactly the tables in that file, all inside
  `threads_archive`: accounts and credentials, posts and relations, captures, export runs and records, raw
  objects, the posts that each owner collected, the outbox and inbox, and the lifecycle tables for deletion,
  blob work and reprocessing.
- The service applies it at startup in one transaction under an advisory lock. A second application changes
  nothing, two concurrent ones both succeed with the file applied once, and a failure leaves no object.
- There is no migration file, migration ledger, runner, SQLx `migrate` feature, schema-version negotiation or
  later major version. A schema change edits `schema.sql` in place.
- No foreign key crosses the schema boundary. An identifier that another service owns is a plain column.
- A provider identity that must be unique has a database constraint.

## Provenance

- Acquisition: `official_api`, `share_extension`, `browser_extension`, `sent_link`,
  `telegram_capture`, `public_resolution`, `data_export`, `legacy_import`.
- Saved authority: `explicit_user_capture`, `export_observation`, `authoritative_platform_state`,
  `legacy_observation`.
- Named CHECK constraints on captures and posts refuse every other value, `unknown` included. No value means
  membership in a native Threads Saved list, because no supported provider surface shows one.

## Captures

- Every capture names its post.
- `post_text` holds the text that the browser of the owner showed. Only a `browser_extension` capture can have
  one.

## Posts and relations

- `posts` is shared between owners and holds no text. Each text is in a row of its owner.
- A post revision references one post and one immutable raw object, with the parser version and the
  observation time.
- A relation has a referencing post, a required target provider ID, an optional permalink and an optional
  local target post, so an unresolved target needs no placeholder post.
- The relation kind has 1 to 32 characters: lowercase letters, digits and underscores, starting with a
  letter. `mention` is accepted. An uppercase letter, an empty string and a 33-character token are refused.

## Collected posts

- `library_posts` holds each captured, imported or own post of an owner once, by provider identity, under its
  `social_source_id`. The capture, the import or the listing of the own posts writes it in its own transaction.
- `collected_at` and `source_id` order the list and never change after the insert.
- The official text, the export text and the relations of the row are the evidence of that owner alone. A row
  with an official text names its account.

## Export runs

- A run holds the owner, the archive digest and blob reference, the byte length, the detected and parser
  versions, the outcome (`running`, `completed`, `completed_with_warnings` or `failed`), the record count, the
  warnings and the completeness report.
- One owner has at most one run per archive digest. Two owners can hold runs for identical bytes.
- Unknown sections link to the raw archive. A failed run needs no post, relation or capture.

## Lifecycle state

- A deletion or reprocessing operation is unique per owner and operation ID, so two attempts share one
  stored operation.
- Blob deletion work is `pending` or `complete`.
- Deletion audit rows hold classes, actions and counts, and have no column for content. A reprocessing run
  must name one export receipt and one parser version.
- Audit and report rows hold no secret and no large body.

## Outbox and inbox

- `outbox` and `inbox` have the columns, constraints and indexes that `ratatoskr-service-runtime` defines. A
  test compares them with the definition in the pinned crate.
- `outbox` adds `acknowledged_at`, `ack_outcome` (`applied` or `refused`) and `resend_count`. A new row has a
  `resend_count` of 0 and null in the other two. Only a removal can have another value.
- The database refuses an outbox subject other than the four of
  [`social-source-publishing`](social-source-publishing.md#outbox-relay).
- The owner, the event type, the aggregate and the correlation of a message are in its stored envelope and in
  no column.

## Test databases

- Each test creates its own uniquely named database from the same embedded `schema.sql` and drops it
  afterwards, so writes do not collide.
- The server address comes from `THREADS_ARCHIVE_TEST_DATABASE_URL`, with the `compose.yaml` address as the
  default. A missing server fails the test; it does not skip it.
