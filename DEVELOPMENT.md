# Developing Ratatoskr Threads

> Status: Active development
> Last reviewed: 2026-12-23

Implementation plan items 1 through 9 are implemented. Item 8 provides owner-scoped immutable
archive receipts, safe bounded ZIP inspection/extraction, deterministic `threads-export-v1`
projection and relations, unknown-section retention, replay-safe reconciliation, and persisted
owner-scoped completeness evidence. An export's absence never changes a capture or becomes a
deletion/native-Saved assertion. Item 9 adds fail-closed media retention, owner deletion and
Knowledge removal propagation, finite public re-resolution, and restartable parser reprocessing.
`README.md` (Project status) says which of these the service binary runs.

## Toolchain

Rust/Tokio (pinned by `rust-toolchain.toml` at 1.97.0), SQLx/PostgreSQL, axum, Reqwest/Rustls,
`zip` with only its `deflate` feature, tracing, Prometheus, NATS, and media policy. The
tests use a local fake oEmbed server and recorded fixtures, and the containers of `compose.yaml`.

`RATATOSKR__BUS__URL` is required. Production supplies an nkey through
`RATATOSKR__BUS__NKEY_SEED_PATH`; the local unauthenticated NATS test broker may omit it.

With the bus configured the surface that completes its work must be configured too:
`RATATOSKR__PUBLIC_RESOLUTION__RAW_OBJECT_ROOT` (an absolute directory for content-addressed raw
evidence) is required, and the process refuses to start (exit 78) without it. This is a breaking change
of XR-021: a bus-only configuration used to boot and now does not. The same change edited
`schema.sql` in place (`captures.operation_id`, `command_id`, `resolution_attempts`,
`operation_reported_at`, `outbox_events.last_error`, the `event_type` CHECK and the `operation` value of the `aggregate_type` CHECK); there is no migration,
so recreate a development database from the current schema.

The service also consumes the Edge-provisioned durable `ratatoskr_threads_deletion_acks`
(Knowledge's acknowledgement of a removal fact, XR-021 CONTRACTS.md R5-11) and refuses to start when
it is missing or differs. `RATATOSKR__TOMBSTONE__RESEND_AFTER_SECONDS` (600) and
`RATATOSKR__TOMBSTONE__RESEND_CAP_SECONDS` (21600) schedule the republication of an unacknowledged
removal. This round changed `schema.sql` in place again (`outbox_events.acknowledged_at`,
`ack_outcome`, `resend_count`, `next_resend_at`), `nats::run` takes a `ResendPolicy`, and a
development database must be recreated.

## Code size limits

`clippy.toml` beside the root `Cargo.toml` carries the limits: functions at most 100 lines of code, signatures at most 7 arguments, block nesting at most 5 deep, plus `allow-unwrap-in-tests` and the disallowed direct environment reads outside the config module. The numbers are the fresh-tree baseline, not an ambition; an exception is a site-level `#[expect]` with a reason. The gate also enforces the one limit clippy cannot express: no tracked `.rs` file may exceed 850 lines.

## Current validation

The repository has two gates. The docs-only/OpenSpec gate stays unchanged:

```bash
git diff --check
openspec validate --all --strict
openspec validate --archived
```

`.github/workflows/openspec.yml` runs the two OpenSpec commands in CI; `.github/workflows/fleet.yml`
keeps checking its invariants now that a manifest exists.

### Rust — also the CI gate

```bash
cargo fetch --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --locked
cargo test --workspace --locked
cargo test --workspace --locked --doc
cargo build --workspace --locked --release
```

`cargo deny --locked check` runs in its own `deny` job in `.github/workflows/ci.yml`, separate from
the gate above, so a new RustSec advisory cannot hide a clippy or test failure behind it.

`.github/workflows/ci.yml` runs this list against PostgreSQL 17 (service container in CI,
`compose.yaml` on a laptop: user/password/database `threads`, published on `127.0.0.1:5437`) and a
JetStream-enabled NATS broker (an explicit `docker run ... -js` step in CI, since a `services:`
container cannot be given a command; `compose.yaml` on a laptop, published on `127.0.0.1:5422`). The
tests default to the `compose.yaml` addresses; `THREADS_ARCHIVE_TEST_DATABASE_URL` and
`THREADS_ARCHIVE_TEST_NATS_URL` override them. The suite creates disposable databases from the embedded schema per test; without the server the suite
fails rather than skips. CI additionally runs the 850-line file ratchet and a guard asserting this
command list is byte-identical to `.github/workflows/ci.yml`.

`crates/threads-archive/tests/nats_inbox_prefix.rs` and `nats_deletion_acks.rs` start their own
authorization-enabled broker from the shipped stanza `deploy/nats/identity.conf` (the service
connects under the inbox prefix `_INBOX_threads`, XR-021 CONTRACTS.md section R3-01), and
`services/threads-archive/tests/deletion_acks.rs` starts a private anonymous one, so `nats-server`
must be on `PATH`. CI copies
it out of the NATS container it starts (the "Put nats-server on PATH" step); locally, install it or
put the binary from `nats:2.15.3-alpine` on `PATH`. A missing binary fails the test.

## Local run

```bash
docker compose up -d
cargo run -p ratatoskr-threads-archive-service
# operator plane on 127.0.0.1:9084: /health/live /health/ready /metrics /version
```

`RATATOSKR__STORAGE__DATABASE_URL=postgres://threads:threads@127.0.0.1:5437/threads` is
required to start; `<binary> check-config` validates configuration without binding (exit 78 when
invalid).

A deployment starts from `deploy/systemd/threads.conf.example`, a systemd `EnvironmentFile` that states the operator listener, the database, the bus URL and nkey seed path, and the public-resolution keys. `services/threads-archive/tests/boot.rs::the_shipped_example_loads` loads it through the configuration loader, so it cannot drift from the keys the service accepts.

Parser reprocessing is an explicit operator command:

```bash
ratatoskr-threads-archive reprocess-export dry-run --owner UUID --run-id UUID --parser threads-export-v1-parser-1
ratatoskr-threads-archive reprocess-export apply --owner UUID --run-id UUID --parser threads-export-v1-parser-1 --operation-id UUID
```

The command writes one newline-terminated JSON document to stdout, diagnostics only to stderr, and
uses exits `0` success, `1` operational/output failure, `2` grammar failure, and `78` configuration
failure. Dry-run writes no run, item, checkpoint, outbox, or blob state. Apply validates plan/state
fingerprints and resumes committed chunks. It never changes `schema.sql` and is not database
migration tooling.

## Workflow

1. Verify the capability exists for the connected account type and current granted scopes.
2. Record acquisition method and saved authority explicitly.
3. Resolve only public content through supported official mechanisms; preserve unavailable/private state.
4. Store raw export/capture evidence before normalization and preserve unknown records.
5. Test privacy, expiry, replay, importer limits, media policy, and no-cookie/no-hidden-API invariants.
6. Treat `social.source.captured.v1` and `social.source.updated.v1` as facts that request downstream analysis; preserve only digest-scoped completion linkage locally.

Default tests use synthetic exports and no personal account credentials.

## What a clone needs before you plan a change

A change is planned with OpenSpec, which is a CLI a clone installs for itself. Use the version
`.github/workflows/openspec.yml` pins, so your terminal and the gate answer the same:

```bash
npm install --global @fission-ai/openspec@1.10.0
```

Cross-repository behaviour lives in a store, and registering one is per-machine state that no
repository can turn on for you — the same kind of step as `git config core.hooksPath .githooks`:

```bash
git clone git@github.com:po4yka/ratatoskr-workspace.git <path>
openspec store register <path> --id ratatoskr-workspace
```

`openspec doctor` reports whether both are in place.

## The Rust skills in this repository

`.agents/skills/` holds eighteen Rust skills vendored from `po4yka/rust-skills`, and
`.claude/skills/` symlinks to them. Unlike the steps above this needs nothing from your machine: the
files are in the tree, so a fresh clone already has them.

Update them with the catalogue and never by hand:

```bash
npx skills update
```

That rewrites `.agents/skills/` and `skills-lock.json` from the catalogue. Run it in one repository,
read the diff, then apply the same change to every Ratatoskr repository whose stack is Rust.
`ratatoskr-workspace/.github/workflows/drift.yml` fails when one copy differs from the others.
