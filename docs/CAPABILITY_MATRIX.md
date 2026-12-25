# Threads Capability Matrix

Status: authoritative for this repository. Records what `ratatoskr-threads` can acquire from Threads, what each acquisition mode is allowed to prove about saved state, and how the model aligns with the published social contracts.

Threads' API surface is limited and evolving, and the monolith captured Threads permalinks without a capability model, so gaps were silent: records existed whose provenance nobody could explain, and absence was indistinguishable from deletion. This matrix exists so that cannot recur. The executable form of everything below lives in `crates/threads-archive/src/capability.rs` and its tests; the behavior contract lives in [`specs/capability-model.md`](specs/capability-model.md).

## The matrix

Explicit capture, own-account synchronization, and Data Export are implemented.
`Supported` speaks of the code, not of the product: the product offers `ExplicitCapture`. A capture
asks the provider nothing (decision of the owner, 2026-12-25), so `PublicResolution` is not supported and
stays only because the contract has its method. `DataExport` is library code that a user cannot start, and its entry point waits
for a decision of the owner. The product does not offer `OwnAccountSync`, which nothing in the service
starts either.
Own-account synchronization runs only when current official capability evaluation allows it, records
an opaque completed-page checkpoint, and never treats limited provider pages as account-history or
native-Saved completeness. Data Export is a bounded, raw-first `threads-export-v1` observation,
not an assertion that a supplied archive enumerates native Saved state. Legacy import remains
unavailable until its implementation item flips it with a reviewed test change.

| Mode | Status | Wire acquisition methods | Authority ceiling |
|---|---|---|---|
| `ExplicitCapture` | Supported | `share_extension`, `browser_extension`, `sent_link`, `telegram_capture` | `explicit_user_capture` |
| `PublicResolution` | NotSupported | `public_resolution` | `explicit_user_capture` |
| `OwnAccountSync` | Supported | `official_api` | `authoritative_platform_state` |
| `DataExport` | Supported | `data_export` | `export_observation` |
| `LegacyImport` | Planned | `legacy_import` | `legacy_observation` |

## Stated non-capabilities

| Capability | Status | Reason |
|---|---|---|
| Native Saved-list synchronization (personal account) | NotSupported | no supported provider surface exposes the personal Saved list |

Threads provides Ratatoskr with no API that reads a personal account's native Saved list. No mode may synthesize that claim: an explicit capture proves the user saved the item to Ratatoskr at `captured_at`, an export proves it was saved at some point in the past, and neither proves current native membership. Deleting a Ratatoskr capture likewise never implies a native unsave.

## Authority rules

The authority ceiling is data on the mode, not caller discipline:

- `ExplicitCapture` and `PublicResolution` may never exceed `explicit_user_capture`. A text that the browser of the user showed proves the content at that time; it does not observe the native saved state.
- `OwnAccountSync` may reach `authoritative_platform_state`, but only for the connected user's own posts and replies that the official API actually exposes. A connected account never widens the authority of captures about other accounts' content.
- `DataExport` may never exceed `export_observation`: exports show past state without live authority.
- `LegacyImport` may never exceed `legacy_observation`: migrated records are worth exactly what the monolith proved.

Nothing in the module offers a conversion that raises authority above a mode's ceiling. Downstream events preserve these values unchanged (`ratatoskr-knowledge` and clients must be able to trust the label).

## Upstream status versus preservation

Two questions stay two vocabularies because they have different owners:

- **Upstream** — what Threads last reported, on the post row as `posts.upstream_status`: `active`, `deleted`, `private_or_inaccessible`, `author_unavailable`, `temporarily_unavailable`, `unknown`.
- **Local** — what Ratatoskr holds (`PreservationState`: content preserved, metadata only, user artifact only, nothing beyond the capture record).

Preservation is independent of every observation. `retention_after_observation` is identity on purpose: observing deletion upstream keeps whatever was captured before, absence from a later export deletes nothing, and demotion happens only through explicit user action. A metadata-only capture is never reported as a complete backup.

Missing or partial API output is not deletion evidence. A captured post has the status `unknown`, because nobody asks the provider about it.

## Relations

Relations are directed edges from the referencing post (reply, quote, or repost) to its target, with targets named by stable provider external id — mirroring the published `SocialRelation` shape. Three decisions define it:

1. **Open kind grammar.** The published `SocialRelationKind` token is open on purpose, and the local contract matches it value for value: lowercase letters, digits, and underscores, starting with a letter, at most 32 characters. `reply`, `quote`, and `repost` are modelled today; a well-formed provider edge kind beyond them is preserved as itself, and the `post_relations.relation_kind` CHECK accepts exactly the same grammar so storage cannot force a choice between data loss and misfiling.
2. **Provider-id targeting.** Targets are always named by the target's stable provider external id, whether or not the target has been resolved into a local source record.
3. **Unresolved targets survive.** An unavailable parent does not invalidate the child: the edge keeps the provider id and the permalink that the referencing post exposed, and nothing is synthesized.

Storage: `post_relations` names an unresolved target by `target_provider_post_id` and, where the evidence has one, `target_permalink`, so an edge survives without a local `posts` row for its target.

## Alignment review: `ratatoskr-social-contracts`

Published social contracts are consumed directly from the exact revision that `Cargo.toml` pins, including the envelope and identifier types. Publication never mirrors wire payload structs locally.

| Contract concept | Local counterpart | Verdict |
|---|---|---|
| `AcquisitionMethod` (7 closed variants) | one wire method per variant, owned by exactly one `AcquisitionMode`; plus `telegram_capture` | aligned + documented extension |
| `SavedAuthority` (4 closed variants) | `SavedAuthority` mirror; reachable set equals the vocabulary via mode ceilings; schema CHECKs accept exactly these four | aligned, exhaustive |
| `SocialRelationKind` (open token grammar) | `post_relations.relation_kind` CHECK with the same grammar | aligned by widening the schema in place |
| `SocialRelation` (kind + target external id) | `post_relations` (explicit referencing side + kind + target) | aligned; direction made explicit data |
| `UpstreamAvailability` (`available`, `unavailable`, `deleted_upstream`) | `available` when a text of the browser, the official API or an export shows the post; `unavailable` for a link without a text | aligned; `unavailable` means not shown to us, and `deleted_upstream` is never sent |
| `CaptureCompleteness` (`complete`, `partial`) | a fact without a text is `partial` with the warning `social.source.text_not_available`, which is every link that the archive knows no text for; a fact with a text is `complete` | aligned |
| `SocialFolderMembership` | not applicable | Threads exposes no provider-native saved-folder membership through a supported surface |

Gaps found and their disposition:

1. The local acquisition grammar extends the contract grammar with `telegram_capture` — Telegram is a first-class explicit-capture client lane named in AGENTS.md, so dropping or misfiling it would be dishonest. Disposition: propose `TelegramCapture` upstream to `ratatoskr-contracts`, or map it explicitly at event publication (plan item 5); until then the extension stays recorded here and every contract variant remains produced locally by exactly one mode.
2. The contract's three-value `UpstreamAvailability` cannot express a never-observed local `unknown`. A link without a text is published as `unavailable`, the one value that does not claim that the post can be read or was deleted.
3. `telegram_capture` remains a local explicit-capture lane absent from the current closed published `AcquisitionMethod` vocabulary. It is not silently relabeled in a social fact; publication for that lane requires an additive contract decision.
4. Unresolved relation targets are stored explicitly by provider id and optional permalink.

## Item 9 capability limits

| Capability | Implemented guarantee | Limit |
|---|---|---|
| Privacy deletion | owner-bound capture/connection preview and replay-safe apply; typed Knowledge removal propagation | local removal never implies provider deletion or native unsave |
| Export parser reprocessing | exact parser registry, dry-run/apply fidelity, checkpoints and replay | synthetic/redacted CI fixtures do not prove compatibility with a real protected export |
