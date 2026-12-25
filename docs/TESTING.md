# Threads connector testing strategy

Required tests:

- The connection of an account, its token, the refresh, a refusal, and the portions of the own posts, against the local fake in `test_support::threads_fake`.
- Permalink classification/canonicalization and malicious URLs.
- Post/reply/quote/repost/thread-root normalization, missing nodes, duplicate edges, and cycles.
- Explicit capture idempotency/provenance, its text, and the end of every operation.
- Safe Data Export import: schema versions, zip/path/decompression limits, unknown records, duplicates, partial assets.
- Optional publishing/reply idempotency and error/audit matrix.
- Missing-data versus deletion semantics, privacy deletion, schema initialization, outbox/inbox replay, no-secret/content logging.
- Planned workspace capture -> Threads -> Knowledge flow.

Fixtures are synthetic or authorized; no personal account is required in CI.

## Test-first

`AGENTS.md` carries the rule: work on one behaviour at a time, add a failing test, then make it pass.

The loop:

1. Write the test that states the behaviour. Run it. Confirm it fails, and read the failure — a test that
   fails because it does not compile has proved nothing about the behaviour.
2. Write the smallest change that makes it pass. Run it again.
3. Refactor only once it is green, adding no test and changing no behaviour.

One check stands behind this, and it cannot see the order: a step in `.github/workflows/fleet.yml`
fails when this repository holds a manifest and a `ci.yml` that never runs a test.

`ratatoskr-workspace/docs/QUALITY_GATES.md` records why the order itself is not checkable, rather
than leaving the gap to be discovered.

## Item 9 suites

- `blob_deletion`: retryable digest-bound deletion.
- `privacy_deletion` plus `social_publishing`: exact storage enumeration, owner refusal, preview/apply
  fidelity, duplicate/final/connection behavior, replay, and late Knowledge completion guard.
- `data_export_reprocessing` and service `reprocess_export`: receipt/parser refusal, dry-run/apply
  fidelity and zero mutation, resume/replay, omission preservation, stdout/stderr/exits/broken pipe.

Fixtures contain no credentials, personal exports, real URLs with private content, or user notes.
Passing them is local synthetic evidence, not proof against a real protected export. Compiler-backed
tests and the full workspace gate run through `build-gate` on development Macs.
