# Relation graph normalization

How the relations in a public observation become stored edges between posts. The kinds and the target shape
are in [`relation-contract`](relation-contract.md). The current oEmbed parser finds no relations, so these
rules act on observations that supply them.

- Each reply or quote is one directed record from the referencing post to a target that a stable provider
  post ID names. A relation is never written into post text, author fields or a copied parent body.
- A well-formed provider relation kind is stored as it is.
- When the target has no local post, the relation stays, marked unresolved, with the target provider ID and
  the observed permalink, if any. The service creates no placeholder text and does not drop the relation.
- A reply that would close a cycle in the resolved reply edges is refused with a cycle error. The whole
  transaction rolls back: no post, revision or relation of that observation is stored.
- Relations are stored and returned in one order: referencing provider ID, kind, target provider ID. The
  input order does not matter.
- An advisory lock serializes the recording of relations. No other Ratatoskr service uses its key in the
  shared database, so a lock that another service holds never blocks it.
