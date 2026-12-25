# Data Export import

How Ratatoskr takes in a Threads Data Export that its owner supplies, and what the import may claim. The
library implements this. A user cannot start it: the service has no route or command for it, and its entry
point waits for a decision of the owner.

## Receipt

- The exact archive goes to immutable content-addressed storage before anything parses it. An import run
  records the owner, the SHA-256 digest, the byte length and the raw reference.
- An archive of more than 64 MiB is refused here and leaves no run.
- The same owner and digest return the existing run. The same bytes from another owner create a separate run.
- The receipt supports later [reprocessing](data-export-reprocessing.md). Its digest, blob reference,
  detected version and first import report never change; each reprocessing operation keeps its own parser
  version, result and completeness evidence.

## Inspection

- The import refuses traversal, absolute and backslash paths, and these excesses, before it normalizes any
  record:

| Limit | Value |
|---|---|
| Entries | 1000 |
| Path depth | 16 |
| Compressed bytes | 64 MiB |
| Decompressed bytes | 256 MiB |
| Compression ratio | 100:1 |

- A refusal keeps the receipt, marks the run `failed` with a warning that names the limit, and stores no
  post and no relation.

## Parsing

- One parser exists, for the `threads-export-v1` layout. It sorts posts and directed relations, so the order
  of the archive entries never changes the result.
- Each post gets `data_export` acquisition and `export_observation` authority.
- The text of an import belongs to its owner and is never written to the shared post record. For a post that the
  owner also captured, [the publication rules](social-source-publishing.md#the-snapshot) choose the text.
- An imported post joins [the posts of its owner](read-routes.md). A post that is already there keeps its
  place. A text of the newer export replaces the older one, an empty text counts as absent, and nothing that
  the newer export leaves out is removed.
- Unknown ZIP sections stay linked to the raw archive, and the run finishes with a warning.

## Reconciliation

- Records match by stable provider identity. A completed import that is repeated publishes no duplicate
  fact.
- The stored report counts, per owner: export identities, matches, export-only identities, capture-only
  comparable identities and captures that cannot be compared.
- Absence from an export never deletes or changes a capture.
