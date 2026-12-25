# Explicit capture intake

What Ratatoskr stores when a user saves a Threads post, how repeated submissions converge, and how each
Platform operation ends.

## No request to the provider

A capture causes no request to Threads or Meta, neither when it arrives nor later. What the archive knows
about a captured post is the link, the author in it, the time, and the text that the browser of the user
showed. A link without a text is a complete capture; a text can come later, with a save from the browser
extension.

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
  `sent_link` for a link that the user sent. The command does not say through which channel the link came, so
  nothing here does.
- A capture keeps the submitted URL text byte for byte, next to the
  [canonical permalink](permalink-canonicalization.md).
- Each capture has two times. The order comes from the `issued_at` of the command, the time at which Platform
  accepted it. Among the captures of a post, the one with the latest is current, also when the bus delivers the
  commands in another order. The capture ID decides between equal times.
- The capture time is the `captured_at` of the command: the clock of the device that saved the post, and the
  clock of Platform for a sent link. A replay never changes it. The clock of a
  device can be wrong, so this time is evidence and orders nothing.

## Text

- Only a `browser_extension` command gives a text. A text in another command is not stored, and the capture is
  stored without it. The database refuses a text on a capture of another method.
- A text of white space only counts as no text. Another text is stored as it came, whole.
- The text belongs to the capture and to its owner. It is never written to the shared post record and never
  shown to another owner.
- No log, metric or error holds a text.

## Answer to a command

One transaction writes the inbox row, the capture, the post, the fact and the reports.

| Command | Reports of the operation |
|---|---|
| The archive knows a text of the post for this owner, from this command or from before | `queued` with the stage `capture_queued`, then `running` with the stage `analysis` and the `social.post` result. The [fact](social-source-publishing.md) carries `operation_id`, and Knowledge ends the operation. |
| No text is known | `queued`, then `succeeded` with the stage `capture_preserved` and the `social.post` result |
| A Threads command with a known owner and operation that this service cannot map: a permalink outside the Threads policy, an acquisition other than `browser_extension` or `sent_link`, another authority, an unusable capture time or idempotency digest | One `failed` report `social.source.unavailable`, not retryable, and no capture. The delivery is terminated after the commit. |
| A Threads command that Platform issued before the owner deleted the post, and that arrives after it ([privacy-deletion](privacy-deletion.md#capture)) | The same: one `failed` report, and no capture |
| A payload that does not decode as a Threads capture command, a command of another provider, or a Threads command without a tenant | No report and no capture. Terminated at the broker. |

- A redelivery of a command adds nothing.
- When the transaction fails, the command gets a negative acknowledgement with a 2-second delay. The consumer
  keeps running, and the command completes on redelivery.

## Idempotency

- One pair of `user_ref` and `idempotency_key` has at most one capture. The key has 1 to 256 bytes.
- A second command with a known key adds no capture and does not change the stored one: its text, URL and time
  are dropped. Its own operation gets the same two reports as the table above, from what the archive knows
  about the post of the stored capture.
- The same permalink under another key is a new, independent capture with its own capture time, because
  each save is a separate user intent.
