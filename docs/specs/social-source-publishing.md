# Social-source publishing

Which facts Ratatoskr publishes about a stored Threads post, when it publishes them, and how a Knowledge
result links back to the exact version that Knowledge analysed.

## Captured and updated facts

- The first published version of a post for an owner is one `social.source.captured.v1`. Each later fact about
  it is a `social.source.updated.v1`.
- A capture publishes at once. An [own post](own-account-sync.md) that the official API listed and a post of a
  [Data Export](data-export-import.md#facts-in-portions) publish in small portions.
- When an operation waits and a text is known, a fact is always published, also when nothing changed: Knowledge
  ends the operation with the analysis that exists. Otherwise an unchanged state publishes nothing, except for a [restatement](#restatement).
- A state is unchanged when the last fact says the same about the post. The capture time and the raw reference
  do not count.
- A post can go back to an earlier text. The digest of a revision is stored once for each source, and the
  newest use of it counts as the current revision.
- Each fact, a removal included, has a new `event_id`: a UUIDv7 made when the fact is recorded. It never
  comes from `captured_at` or from the command, because Knowledge orders a removal against a capture by the
  time in it.
- A fact with a waiting operation carries `operation_id` and has the command as its cause. Every other fact has
  none, because [the service ends that operation itself](explicit-capture-intake.md#answer-to-a-command).

## Restatement

`POST /internal/library/restatements` on the product listener states one unchanged source again. Edge calls it on
the same host when the owner brings a deleted item back to the library, after `POST /internal/library/returns` of Knowledge.
Knowledge kept nothing of the item and only consumes the fact. The body is
`{"owner": "<user id>", "family": "social", "source_id": "<social_source_id>"}`, and an unknown member is refused.

| Answer | Meaning |
|---|---|
| `200` `{"state":"stated"}` | One `social.source.updated.v1` with the present snapshot is in the outbox |
| `200` `{"state":"unavailable"}` | The post waits for its first portion, or nothing but an account that the owner [disconnected](official-oauth.md#commands) holds it |
| `404` `threads.library.source_not_found` | The source is unknown, of another owner, or was removed. The three look the same |
| `400` `threads.library.invalid_request` | The body, or the family |
| `503` `threads.archive.unavailable` | The database failed. The caller tries again |

- The fact is the ordinary one with a new event id. It names no operation and no cause. A link without a text goes out as
  the `partial` snapshot that it always has.
- A second call states the source a second time. No source and no revision changes, so the next observation publishes what
  it would have published anyway.
- An account that needs a new grant lets its posts go out, because the owner took nothing back. No request goes to Threads.
- The route answers only a peer on this host. Any other peer gets the answer of an unknown route, and Edge does not proxy
  the path.

## The snapshot

The snapshot is the published social contract with platform `threads`. It is computed from the evidence of the
owner alone: their captures, their Data Exports, and the official API for a post of their own account. The post
record is shared between owners, so nothing of it is evidence. What another owner captured, imported or
connected never reaches the fact.

| Text | Wins when |
|---|---|
| Official API | the API gave a text for the post of an account of the owner |
| Data Export | there is no text of the official API, and [the time of the export](data-export-import.md#the-time-of-an-export) is not before the time at which Platform accepted the current text of the browser |
| Browser | there is no text of the official API, and none of a newer export. The text that Platform [accepted last](explicit-capture-intake.md#provenance) wins, and an older one is history |

- A capture without a text never removes a known text. The snapshot then has the known text.
- `captured_at` is the time of the evidence that the snapshot shows: the answer of the official API, the time of the
  export, or the capture time that the device stated. It can be before the one of an earlier fact. Knowledge takes the
  fact with the latest `event_id` as the current one.
- A snapshot with a text is `complete`. One without a text is `partial`, with the warning
  `social.source.text_not_available`, and gives a consumer a saved link and nothing to analyse.
- The content digest covers the text. A change of the provenance alone gives the same digest,
  so Knowledge makes no second analysis for it.
- `raw_blob` names the answer of the official API or the export archive of the owner. A capture has none.
- `upstream_availability` is `available` when the evidence shows the post: a text of the browser or of an
  export, or an answer of the official API. It is `unavailable` for a link without a text. That means that nobody has shown the post, not
  that it is gone: nobody asks Threads. No fact says `deleted_upstream`.
- The provenance follows the text or, without one, the holding. No fact claims native Saved-list membership.

| Holding | Acquisition method | Saved authority |
|---|---|---|
| Official observation | `official_api` | `authoritative_platform_state` |
| Data Export | `data_export` | `export_observation` |
| Explicit capture | the method of the capture | `explicit_user_capture` |

## Local removal

- When a capture or connection deletion removes the owner's last live holding of a source, one
  `social.source.removed.v1` commits in the same transaction as the removal and its audit. See
  [`privacy-deletion`](privacy-deletion.md).
- The fact carries only the source identity, the owner, the reason `user_requested` and the removal time.
  It holds no removed content and claims neither a provider deletion nor a native unsave. It tells Knowledge
  to delete or tombstone the derived analyses, embeddings and index entries
  (`docs/specs/social-analysis-intake.md` of `ratatoskr-workspace`).
- While another capture, an official connection or a Data Export of the owner still holds the source, no removal is sent.
- After a removal, a late Knowledge completion never brings the source or a link back. Only a new explicit,
  authorized acquisition creates a live source.
- One removal does not end the source: the deletion of one capture whose text is published, while the post
  stays, sends the removal and then a new `social.source.captured.v1` without that text. See
  [`privacy-deletion`](privacy-deletion.md#capture).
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
  `social.source.updated.v1`, `social.source.removed.v1` and `platform.notification.raised.v1` to `evt.` plus
  the event type. The database
  refuses any other subject in the outbox.
- A failed publication records an attempt count, a failure class and the time of the next attempt. The wait
  starts at 2 seconds, doubles and stops at 5 minutes. Later rows are still published. The relay keeps running, and its readiness check
  fails when a message keeps failing, as [`service-runtime`](service-runtime.md) describes.
- A message that is larger than the broker accepts is never tried again. It stays in the outbox with
  `undeliverable_at`, and `threads_outbox_undeliverable` counts it.
- A published row is deleted after 7 days, except a
  [removal without an acknowledgement](removal-acknowledgement.md#deletion-of-old-rows).

Tests: `crates/threads-archive/tests/social_publishing.rs`, `services/threads-archive/tests/library_restatements.rs`.
