# Threads connector data model

## Owned schema: `threads_archive.*`

- `accounts` with their status, and `credentials` with the encrypted token and its expiry.
- `posts`, shared between owners: canonical permalinks and the revisions of the raw answers. They hold no text.
- `post_relations` with type, direction, source/target provider ID, resolution status.
- `captures`, acquisition, saved authority, captured time, the text that the browser showed, notes.
- `export_runs` and `export_records`: schema/parser version, archive hash/blob, import runs, warnings, unknown records.
- `library_posts`: each captured, imported or own post of an owner once, with the evidence of that owner; the read routes list it.
- `credential_audit`, outbox/inbox. Publishing audits arrive with provider writes.

## Constraints

Owner scope is mandatory. Provider IDs are stable identities. Relations are unique and cycle-safe without deleting graph evidence. Raw blobs are immutable. Authority cannot be silently upgraded. Missing data is not deletion. Credentials/private text are excluded from logs/events. Cross-schema writes/foreign keys are forbidden.

## Item 9 lifecycle state

- `deletion_operations` and `deletion_effects` retain only identifiers, closed actions, and counts;
  `local_source_removals` prevents resurrection; `blob_deletion_tasks` makes external cleanup retryable.
- `export_reprocessing_runs/items` bind one retained receipt and exact parser to plan/state
  fingerprints and committed checkpoints. They are operational history, not schema migrations.

The current schema definition is edited in place during development. Rollback creates a fresh test
database from the prior definition and disables new workers; no database migration file or version
negotiation exists.
