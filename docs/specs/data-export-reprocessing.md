# Data Export reprocessing

How an operator interprets a retained Threads Data Export again under an explicit parser version, first as a
dry run and then for real.

## Command

`ratatoskr-threads-archive reprocess-export dry-run|apply --owner <uuid> --run-id <uuid> --parser <version>`.
Apply also requires `--operation-id <uuid>`, and dry run refuses it. The JSON report goes to standard output and
diagnostics go to standard error. The exit code is 0 for success, 2 for wrong usage or an unregistered parser,
78 for invalid configuration and 1 for any other failure.

## Input

- The run must be an existing export receipt of the named owner. The original archive is never fetched again,
  replaced or silently reinterpreted.
- The caller names a parser version. A version that is not registered for the detected export version is
  refused before any work, with no fallback to another parser.
- Planned: the command also checks that the stored archive still matches the digest and length of the receipt,
  and stops both modes before parsing when it does not. The library has the check, but the command plans from
  the stored export records and does not call it.

## Dry run

- For the same receipt, parser and database state, a dry run gives the report that apply gives: ordered
  classifications, counts, warnings, conflicts, and fingerprints of the plan and the state. Only the run
  identity and the times differ.
- It changes no table, blob, outbox row or checkpoint, and sends no network request.
- The report holds stable IDs and short diagnostics. It never holds post bodies, notes, credentials, archive
  bytes or full private paths.

## Apply

- An operation is bound to the owner, the receipt, the export and parser versions and the operation ID. The
  same operation ID with another receipt, plan or state is refused.
- Items run in one fixed order. After an interruption the same operation continues at the next item without a
  committed checkpoint, and the result equals an uninterrupted run.
- A repeat of a completed operation returns its report and adds nothing: no revision, evidence row or outbox
  event.
- Planned: apply writes the projections and the source facts of each item together with its checkpoint, and
  the report lists their content digests. Today it stores the classifications and the checkpoints only.

## Limits of the evidence

- The [import](data-export-import.md) rules stay in force for every parser version: archive limits, path
  checks, unknown sections, owner scope and the `export_observation` ceiling. No result claims native Saved
  membership.
- Absence never deletes. When a newer parser omits a category that an earlier run had, the report shows the
  difference, and no capture, source, post or media record goes.
- A parser can add or refine records only from the retained bytes. An ambiguous match stays a conflict.
