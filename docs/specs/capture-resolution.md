# Capture resolution

How an accepted capture is resolved through the public oEmbed endpoint, which failures are retried,
and how each Platform operation gets exactly one terminal report.

## Intake

- One transaction writes the inbox row, the capture and a queued operation report. The report equals the
  contracts `capture_report` queued envelope and has the stage `capture_queued`.
- The capture holds the operation ID, zero resolution attempts, a null `operation_reported_at` and a
  `next_resolution_at` equal to the delivery time.

| Delivery | Result |
|---|---|
| A Threads command with a known owner and operation that this service cannot map: a permalink outside the Threads policy, an acquisition other than `browser_extension` or `sent_link`, another authority, an unusable capture time or idempotency digest | One transaction writes the inbox marker `rejected` and one `failed` report `social.source.unavailable`, not retryable, owned by the command's tenant and caused by the command. The delivery is terminated after the commit. No capture exists, and a redelivery adds nothing. |
| A Threads command that Platform issued before the owner deleted the post, and that arrives after it | The same: one `failed` report `social.source.unavailable`, and no capture. |
| A payload that does not decode as a Threads capture command, a command of another provider, or a Threads command without a tenant | Terminated at the broker, with no report and no capture |
| The inbox transaction fails | Negative acknowledgement with a 2-second delay. The consumer keeps running, and the command completes on redelivery. |

## Failure classes

| Class | Evidence |
|---|---|
| Deleted | status 404 or 410 |
| Inaccessible | status 403 and every other 4xx, invalid JSON, a missing field, a wrong provider, a permalink mismatch, an unexpected content type, a relation that the archive refuses |
| Transient | status 408, 429 or 5xx, a redirect, a network failure, an oversized response |

## Outcomes

| Outcome | Capture | Terminal report |
|---|---|---|
| Valid observation | `resolved`, with one `social.source.captured.v1` for the tenant | `succeeded`, with one `social.post` result that targets `social_source:<id>` |
| Deleted | `unavailable`, with a `deleted` tombstone | `failed`, `social.source.deleted`, not retryable |
| Inaccessible | `unavailable`, with a `private_or_inaccessible` tombstone | `failed`, `social.source.unavailable`, not retryable |
| Last allowed transient failure | stays `accepted`, with a `resolver_failed` row and no tombstone | `failed`, `social.source.unavailable`, retryable |
| Resolved, but its source is gone | unchanged, and the post is not fetched | `failed`, `social.source.unavailable`, not retryable |

- A valid observation has no text. Threads ends the operation itself with the stage `capture_preserved`, and the
  fact has no `operation_id`, so Knowledge ends nothing. This also holds when an import of the owner gave the
  text.
- Each operation gets exactly one terminal report, and `operation_reported_at` is set in the same
  transaction. A later run adds nothing.
- Planned: a terminal report for a second command that reuses an idempotency key of the owner. Today it joins
  the first capture and gets only the queued report for its own operation.
- When a capture is resolved but not reported, because the process stopped in between, the next run reports
  it without a fetch.

## Retry

After transient failure number n the capture waits min(30 s × 4^(n-1), 30 min): 30 seconds, 2 minutes,
8 minutes, 30 minutes. With the default of 5 attempts, the fifth failure is terminal.

## Configuration

Keys under `RATATOSKR__PUBLIC_RESOLUTION__`. An unsafe value stops the start and is reported by its key.

| Key | Rule | Default |
|---|---|---|
| `RAW_OBJECT_ROOT` | absolute path, required with the bus | none |
| `OEMBED_ENDPOINT` | the `/oembed` path of an approved Threads host, `https` only | `https://graph.threads.com/oembed` |
| `MAX_ATTEMPTS` | positive | 5 |
| `BATCH_SIZE` | positive | 8 |
| `POLL_INTERVAL_MS` | positive | 2000 |
