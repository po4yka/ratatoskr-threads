# Threads Capability Matrix

Status: authoritative for this repository. Records what `ratatoskr-threads` can acquire from Threads, what each acquisition mode is allowed to prove about saved state, and how the model aligns with the published social contracts.

Threads' API surface is limited and evolving, and the monolith captured Threads permalinks without a capability model, so gaps were silent: records existed whose provenance nobody could explain, and absence was indistinguishable from deletion. This matrix exists so that cannot recur. The executable form of everything below lives in `crates/threads-archive/src/capability.rs`, `crates/threads-archive/src/relation.rs`, and their tests; the behavior contracts live in [`specs/capability-model.md`](specs/capability-model.md) and [`specs/relation-contract.md`](specs/relation-contract.md).

## The matrix

Explicit capture, public resolution, own-account synchronization, and Data Export are implemented.
`Supported` speaks of the code, not of the product: the product offers `ExplicitCapture` with
`PublicResolution`. `DataExport` is library code that a user cannot start, and its entry point waits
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
| `PublicResolution` | Supported | `public_resolution` | `explicit_user_capture` |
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

- `ExplicitCapture` and `PublicResolution` may never exceed `explicit_user_capture`. Public resolution observes upstream content; it does not observe the user's saved state, so resolving a capture raises availability knowledge only, never authority.
- `OwnAccountSync` may reach `authoritative_platform_state`, but only for the connected user's own posts and replies that the official API actually exposes. A connected account never widens the authority of captures about other accounts' content.
- `DataExport` may never exceed `export_observation`: exports show past state without live authority.
- `LegacyImport` may never exceed `legacy_observation`: migrated records are worth exactly what the monolith proved.

Nothing in the module offers a conversion that raises authority above a mode's ceiling. Downstream events preserve these values unchanged (`ratatoskr-knowledge` and clients must be able to trust the label).

## Upstream status versus preservation

Two questions stay two vocabularies because they have different owners:

- **Upstream** — what Threads last reported, tracked over time in `tombstones.availability` and collapsed onto the post row as `posts.upstream_status`: `active`, `deleted`, `private_or_inaccessible`, `author_unavailable`, `temporarily_unavailable`, `unknown`.
- **Local** — what Ratatoskr holds (`PreservationState`: content preserved, metadata only, user artifact only, nothing beyond the capture record).

Unlike Instagram, this context needs no collapse function between observation and status vocabularies: both levels deliberately share one six-value CHECK vocabulary, so the mapping is identity by construction and nothing can be lost in translation between tombstone and post.

Preservation is independent of every observation. `retention_after_observation` is identity on purpose: observing deletion upstream keeps whatever was captured before, absence from a later export deletes nothing, and demotion happens only through explicit user action. A metadata-only capture is never reported as a complete backup.

Missing partial API/resolver output is not deletion evidence: only an observed tombstone records deleted or unavailable state, and `unknown` exists precisely so "we looked at nothing yet" is never written as a stronger claim than that.

## Relation contract

Relations are directed edges from the referencing post (reply, quote, or repost) to its target, with targets named by stable provider external id — mirroring the published `SocialRelation` shape. Three decisions define it:

1. **Open kind grammar.** The published `SocialRelationKind` token is open on purpose, and the local contract matches it value for value: lowercase letters, digits, and underscores, starting with a letter, at most 32 characters. `reply`, `quote`, and `repost` are modelled today; a well-formed provider edge kind beyond them is preserved as itself, and the `post_relations.relation_kind` CHECK accepts exactly the same grammar so storage cannot force a choice between data loss and misfiling.
2. **Provider-id targeting.** Targets are always named by the target's stable provider external id, whether or not the target has been resolved into a local source record.
3. **Unresolved targets survive.** An unavailable parent does not invalidate the captured child: `RelationTarget::Unresolved` carries whatever evidence the referencing post exposed (provider id, permalink) and synthesizes nothing.

Storage: `post_relations` names an unresolved target by `target_provider_post_id` and, where the evidence has one, `target_permalink`, so an edge survives without a local `posts` row for its target.

## Alignment review: `ratatoskr-social-contracts`

Published social contracts are consumed directly from the exact revision that `Cargo.toml` pins, including the envelope and identifier types. Publication never mirrors wire payload structs locally.

| Contract concept | Local counterpart | Verdict |
|---|---|---|
| `AcquisitionMethod` (7 closed variants) | one wire method per variant, owned by exactly one `AcquisitionMode`; plus `telegram_capture` | aligned + documented extension |
| `SavedAuthority` (4 closed variants) | `SavedAuthority` mirror; reachable set equals the vocabulary via mode ceilings; schema CHECKs accept exactly these four | aligned, exhaustive |
| `SocialRelationKind` (open token grammar) | `RelationKind` validated token; `post_relations.relation_kind` CHECK widened to the same regex | aligned by widening the schema in place |
| `SocialRelation` (kind + target external id) | `PostRelation` (explicit referencing side + kind + target) | aligned; direction made explicit data |
| `UpstreamAvailability` (`available`, `unavailable`, `deleted_upstream`) | `active -> available`; `deleted -> deleted_upstream`; observed inaccessible/unavailable states -> `unavailable` | aligned for published resolved sources |
| `CaptureCompleteness` (`complete`, `partial`) | a fact without a text is `partial` with the warning `social.source.text_not_available`, which is every fact that only public resolution describes; a fact with a text is `complete` | aligned |
| `SocialFolderMembership` | not applicable | Threads exposes no provider-native saved-folder membership through a supported surface |

Gaps found and their disposition:

1. The local acquisition grammar extends the contract grammar with `telegram_capture` — Telegram is a first-class explicit-capture client lane named in AGENTS.md, so dropping or misfiling it would be dishonest. Disposition: propose `TelegramCapture` upstream to `ratatoskr-contracts`, or map it explicitly at event publication (plan item 5); until then the extension stays recorded here and every contract variant remains produced locally by exactly one mode.
2. The contract's three-value `UpstreamAvailability` cannot express a never-observed local `unknown`; unavailable-only captures therefore do not publish a source fact. Once a preserved post has an observed tombstone, the mapping above is emitted in `social.source.updated.v1`.
3. `telegram_capture` remains a local explicit-capture lane absent from the current closed published `AcquisitionMethod` vocabulary. It is not silently relabeled in a social fact; publication for that lane requires an additive contract decision.
4. Media preservation is now explicit: `metadata_only` is the default; `explicit_archive` and
   `policy_archive` require complete blob reference, digest, and length evidence. It does not add
   native Saved authority.
5. Unresolved relation targets are stored explicitly by provider id and optional permalink; item 4 owns their normalization.

## Item 9 capability limits

| Capability | Implemented guarantee | Limit |
|---|---|---|
| Media bytes | fail-closed eligibility, bounded verified storage, reference-safe expiry | no automatic all-media download; user uploads remain separate provenance |
| Privacy deletion | owner-bound capture/connection preview and replay-safe apply; typed Knowledge removal propagation | local removal never implies provider deletion or native unsave |
| Re-resolution | due/live selection and finite item/request/byte/deadline/concurrency/provider guards | private, deleted, unsupported, and locally removed captures are terminal |
| Export parser reprocessing | exact parser registry, dry-run/apply fidelity, checkpoints and replay | synthetic/redacted CI fixtures do not prove compatibility with a real protected export |
