# Social-source publishing

Which facts Ratatoskr publishes about a stored Threads post, when it publishes them, and how a Knowledge
result links back to the exact version that Knowledge analysed.

## Captured and updated facts

- The first preserved version of a post for an owner appends one `social.source.captured.v1`. Each later
  change of the published state appends one `social.source.updated.v1`. An unchanged digest appends nothing.
- Planned: publish a change back to an earlier version. The schema stores a digest once for each source, so
  today that transaction fails and stores nothing.
- A fact comes from a resolved explicit capture, an official own-account observation or a completed Data
  Export observation. A capture that ended without preserved content publishes no source fact.
- The snapshot is the published social contract with platform `threads`: stable source and provider
  identity, canonical permalink, acquisition method, saved authority, capture and publication times where
  known, relations, the raw-evidence reference where retained, content digest and upstream availability.
- A post without a text gives a snapshot without `text`. Its completeness is `partial`, with the warning
  `social.source.text_not_available`. This is every post that only public resolution describes, so a consumer
  gets a saved link and nothing to analyse. A snapshot with a text is `complete`.
- A capture by link never replaces a text that a Data Export of the owner gave. The post row keeps it, and the
  fact of the capture carries it with the provenance of the capture.
- Each fact, a removal included, has a new `event_id`: a UUIDv7 made when the fact is recorded. It never
  comes from `captured_at` or from the command, because Knowledge orders a removal against a capture by the
  time in it.
- No fact carries `operation_id`, because this service ends each operation itself. See
  [capture resolution](capture-resolution.md#outcomes).
- The archive shares its post records between owners. The text and the relations of a fact come from the
  captures and Data Exports of its owner, or from the official API for a post of the owner's own account. An
  export archive is evidence only for the owner who supplied it. What another owner imported or connected
  never reaches the fact.
- The provenance follows the holding, and no fact claims native Saved-list membership. One gap exists: see
  [`data-export-import`](data-export-import.md#parsing) for a post that already has another holding.

| Holding | Acquisition method | Saved authority |
|---|---|---|
| Explicit capture | the method of the capture | `explicit_user_capture` |
| Official observation only | `official_api` | `authoritative_platform_state` |
| Data Export only | `data_export` | `export_observation` |

- The published contract has no value for `telegram_capture`. A capture with that method fails at
  publication; the service never relabels it.

## Upstream deletion

When a tombstone shows that a published post was deleted upstream, the service appends
`social.source.updated.v1` with `upstream_availability = deleted_upstream`. The snapshot keeps the
text, if the post has one, the provenance and the raw reference. The service never sends `social.source.removed.v1` for a
provider observation, because that event means a removal from the local library.

## Local removal

- When a capture or connection deletion removes the owner's last live holding of a source, one
  `social.source.removed.v1` commits in the same transaction as the removal and its audit. See
  [`privacy-deletion`](privacy-deletion.md).
- The fact carries only the source identity, the owner, the reason `user_requested` and the removal time.
  It holds no removed content and claims neither a provider deletion nor a native unsave. It tells Knowledge
  to delete or tombstone the derived analyses, embeddings and index entries
  (`docs/specs/social-analysis-intake.md` of `ratatoskr-workspace`).
- While another capture, an official connection or a Data Export of the owner still holds the source, no removal is sent.
- After a removal, a late Knowledge completion or a queued re-resolution never brings the source or a link
  back. Only a new explicit, authorized acquisition creates a live source.
- Planned: expiry under a retention policy sends the same fact with the reason `retention_policy`.

## Knowledge completion

The library stores the link; no consumer in the service reads `knowledge.analysis.completed.v1` yet.

- A completion links only when its owner, `social_source_id` and `content_digest` match a published source
  revision. Otherwise it creates no link and changes nothing.
- The link holds no Knowledge run ID and no result body. Links to older revisions stay as superseded
  evidence.
- A redelivery adds no second link.

## Outbox relay

- The relay publishes `platform.operation.reported.v1`, `social.source.captured.v1`,
  `social.source.updated.v1` and `social.source.removed.v1` to `evt.` plus the event type. The database
  refuses any other subject in the outbox.
- A failed publication records an attempt count, a failure class and the time of the next attempt. The wait
  starts at 2 seconds, doubles and stops at 5 minutes. Later rows are still published. The relay keeps running, and its readiness check
  fails when a message keeps failing, as [`service-runtime`](service-runtime.md) describes.
- A message that is larger than the broker accepts is never tried again. It stays in the outbox with
  `undeliverable_at`, and `threads_outbox_undeliverable` counts it.
- A published row is deleted after 7 days, except a
  [removal without an acknowledgement](removal-acknowledgement.md#deletion-of-old-rows).
