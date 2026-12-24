# Removal acknowledgement

How a `social.source.removed.v1` fact is sent again until Knowledge acknowledges it, so that the events
stream, which drops its oldest messages, cannot lose a deletion.

## Resend

- Once a second the task `outbox_upkeep` selects each removal that is published, not acknowledged and due. It
  sets `published_at` back to null and adds 1 to `resend_count`. The relay then publishes the stored bytes
  again with the same `event_id` as `Nats-Msg-Id`.
- A removal is due when the wait has passed since its last publication. The wait is the resend delay before the
  first and the second copy. It doubles after each later copy, up to the cap. The resend never stops by count.
- No other subject is published again.
- A copy that fails is an unpublished row like any other: the relay tries it again with its own backoff, and
  `resend_count` stays.

| Key | Default | Range |
|---|---|---|
| `RATATOSKR__TOMBSTONE__RESEND_AFTER_SECONDS` | 600 | 30 to 86400 |
| `RATATOSKR__TOMBSTONE__RESEND_CAP_SECONDS` | 21600 | the resend delay to 604800 |

A value outside its range stops the start, and all violations are reported together.

## Deletion of old rows

`outbox_upkeep` deletes the rows that were published more than 7 days ago, 100 at a time, at the start and then
once an hour. A removal without an acknowledgement stays, whatever its age. Seven days is how long the events
stream keeps a message.

## Acknowledgement

The service reads `knowledge.deletion.acknowledged.v1` from the durable `ratatoskr_threads_deletion_acks`, which
Edge provisions. The consumer stays down, and `/health/ready` is 503, while the durable has another filter or ack
wait. The Threads identity can read its own durable and no other service's.

| Message | Effect |
|---|---|
| Family `social`, same tenant, `acknowledged_event_id` equal to the `event_id` of a removal row | Sets `acknowledged_at` and `ack_outcome` once. The resend ends, and a copy that still waits for the relay is not published. |
| Unknown ID, a row of another tenant, an already acknowledged row, another family | Acknowledged to the broker, with the inbox outcome `skipped`, and no outbox row changes |
| Undecodable, another event type, a producer other than `ratatoskr-knowledge`, an invalid payload | Terminated, with the inbox outcome `rejected` when the message has an `event_id`, and no outbox row changes |

- The outcome is `applied` or `refused`. A `refused` outcome also writes an ERROR log line without content and
  increases `threads_tombstone_refused_total` by 1.
- The inbox row and the change commit in one transaction. A repeated message changes nothing.

## What operators see

- Readiness does not depend on acknowledgements. When Knowledge never answers, `/health/ready` stays ready.
- `threads_unacknowledged_tombstones` counts the removals without an acknowledgement, and
  `threads_oldest_unacknowledged_tombstone_age_seconds` gives the age of the oldest, from its `occurred_at`.
- `threads_outbox_undeliverable` counts the messages of every subject that the relay gave up, because the broker
  accepts none of that size. Such a removal is not published again. A person must look at the row.
