## Why

`PublicResolutionStore::record` holds the advisory lock `RELATION_LOCK = 0x7261_7461_736b_7204` while it checks and writes a relation graph. `ratatoskr-knowledge` holds the same key for its schema application. All services share one PostgreSQL database
(`ratatoskr-workspace/docs/DEPLOYMENT_TARGET.md`), and an advisory lock is scoped to a database, so
the two services can wait for each other. The constant had no comment; the key is the next value of the `rataskr` counter, which knowledge had already taken. Knowledge held the key first (commit `3ade0aa`, 2026-08-21); this service copied it on 2026-08-26 (commit `1afe6a7`).

## What Changes

- `RELATION_LOCK` becomes `0x7261_7461_7468_7202`, the ASCII of `ratathr` followed by `02`, in the
  same form as the keys of Vault, Sites, Notes and Telegram. No fixed key in the fleet survey equals it.
- The comment states the real guarantee: the key differs from the keys the fleet held on
  2026-12-04, and a test checks that.
- The schema lock `0x7261_7461_736b_7206` stays. Claude held the same key; `ratatoskr-claude` moves to its own key in the same changeset, so the threads key is unique once both land. The comment on the threads schema lock now says this.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `relation-graph-normalization`: the service does not wait on an advisory lock that another service holds in the
  shared database.

## Impact

- `crates/threads-archive/src/public_resolution.rs`: the constant and its comment.
- New test `another_services_advisory_lock_does_not_block_relations` in `crates/threads-archive/tests/public_resolution.rs`.
- No schema, contract, configuration, or provider change. No change in `ratatoskr-knowledge`.
- During one rollout, an old process and a new one hold different relation keys, so two relation
  observations can run at the same time for a few seconds. The graph checks still run in each
  transaction; a concurrent pair can at worst commit two edges that a serial order would have
  rejected as a cycle, and only while both processes record relations in the same seconds.
