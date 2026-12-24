# Explicit capture intake

What Ratatoskr stores when a user saves a Threads post, how repeated submissions converge, and what it
records when the post is not available.

## Provenance

- Every capture has `saved_authority = explicit_user_capture`. A request has no authority field.
- The acquisition method and the client source must form one of these pairs. Another pair is refused by a
  named rule before anything is stored.

| Acquisition method | Client source |
|---|---|
| `share_extension` | `ios_share_extension` or `android_share_target` |
| `browser_extension` | `browser_extension` |
| `sent_link` | `sent_link` |
| `telegram_capture` | `telegram` |

- Platform sends a capture command with one of two methods: `browser_extension` for the browser extension, and
  `sent_link` for a link that the user sent. For a sent link the capture time is the clock of Platform when it
  accepted the link. The command does not say through which channel the link came, so nothing here does.
- A command with another method is refused. See [capture resolution](capture-resolution.md#intake).
- A capture keeps the submitted URL text byte for byte, next to the
  [canonical permalink](permalink-canonicalization.md).
- The capture time is set once, at acceptance. A command that Platform routes carries its own capture
  time. A replay or a fallback never changes it.

## Idempotency

- One pair of `user_ref` and `idempotency_key` has at most one capture. The key has 1 to 256 bytes.
- A replay returns the stored record unchanged: the same capture ID, capture time, status and canonical
  URL. This holds when the replayed URL text differs but has the same canonical permalink.
- The same permalink under another key is a new, independent capture with its own capture time, because
  each save is a separate user intent.

## Unavailable posts

| Evidence | Tombstone | `capture_resolutions` outcome | Capture status |
|---|---|---|---|
| Deleted | `deleted` | `unavailable` | `unavailable` |
| Private or inaccessible | `private_or_inaccessible` | `unavailable` | `unavailable` |
| Resolver failure | none | `resolver_failed` | stays `accepted` |

- A tombstone names the capture, the availability, a reason code and the observation time.
- Missing output is never evidence of deletion.
- Every fallback keeps the note, the capture time, the original URL text and the canonical permalink.
