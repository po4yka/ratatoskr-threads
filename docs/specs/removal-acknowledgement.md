# Removal acknowledgement

How a `social.source.removed.v1` fact is sent again until Knowledge acknowledges it, so that the events
stream, which drops its oldest messages, cannot lose a deletion.

## Resend

- When the relay marks a removal published, it sets `next_resend_at` to the publish time plus the resend delay.
  No other event type gets a `next_resend_at` or is resent.
- A pass selects each removal that is published and not acknowledged, and whose `next_resend_at` and
  `next_attempt_at` are due. It publishes the stored bytes again with the row's `event_id` as `Nats-Msg-Id`.
- After the broker accepts the copy, `resend_count` grows by 1, and `next_resend_at` becomes now plus the delay
  times 2^(previous `resend_count`), at most the cap. The resend never stops by count.
- A failed copy uses the backoff of a failed publication and changes `next_attempt_at` only. `published_at`,
  `resend_count` and `next_resend_at` stay.

| Key | Default | Range |
|---|---|---|
| `RATATOSKR__TOMBSTONE__RESEND_AFTER_SECONDS` | 600 | 30 to 86400 |
| `RATATOSKR__TOMBSTONE__RESEND_CAP_SECONDS` | 21600 | the resend delay to 604800 |

A value outside its range stops the start, and all violations are reported together.

## Acknowledgement

The service reads `knowledge.deletion.acknowledged.v1` from the durable `ratatoskr_threads_deletion_acks`, which
Edge provisions. It does not start when the durable has another filter or ack wait. The Threads identity can
read its own durable and no other service's.

| Message | Effect |
|---|---|
| Family `social`, same tenant, `acknowledged_event_id` equal to the `event_id` of a removal row | Sets `acknowledged_at` and `ack_outcome` once. The resend ends. |
| Unknown ID, a row of another tenant, an already acknowledged row, another family | Acknowledged to the broker, and no row changes |
| Undecodable, another event type, a producer other than `ratatoskr-knowledge`, an invalid payload | Terminated, and no row changes |

- The outcome is `applied` or `refused`. A `refused` outcome also writes an ERROR log line without content and
  increases `threads_tombstone_refused_total` by 1.

## What operators see

- Readiness does not depend on acknowledgements. When Knowledge never answers, `/health/ready` stays ready.
- `threads_unacknowledged_tombstones` counts the removals without an acknowledgement, and
  `threads_oldest_unacknowledged_tombstone_age_seconds` gives the age of the oldest.
