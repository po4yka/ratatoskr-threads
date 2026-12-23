# Relation contract

The shape of a reply, quote or repost edge between Threads posts.

## Kind

- A kind is a token with the grammar of the published `SocialRelationKind`: 1 to 32 lowercase letters, digits
  and underscores, starting with a letter. It keeps the same text on the wire.
- `reply`, `quote` and `repost` are the documented kinds. Another well-formed kind, such as `mention`, is kept as
  it is and stays distinct from them. It is never refused or rewritten.
- A malformed kind fails with an error that names the broken rule: an uppercase letter, an empty string, a
  leading digit or underscore, or 33 characters.

## Direction and target

- A relation goes from the referencing post to its target, and the stable provider ID of the target names it.
- A target that has no local source is marked unresolved and keeps the provider ID or the permalink that is
  known. A missing parent never invalidates the child, and no target content is invented.

## No reply cycles

A resolved `reply` edge that would close a cycle is refused with a cycle error, also when two resolutions run at
the same time: only an acyclic set commits, and a valid stored edge is never dropped. Today this check covers
public resolution only. Planned: own-account synchronization and Data Export import check it too.
