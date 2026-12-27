# Read routes

What a user can read from the archive: their captured, imported and own posts, and their data exports. The product listener (`RATATOSKR__API__LISTEN_ADDRESS`, default `127.0.0.1:8101`) serves them under the prefix `/v1/threads` for Platform's Edge, which proxies the path unchanged. The route in Edge belongs to `ratatoskr-platform`.

## Caller

- Edge authenticates the user and names them in the header `x-ratatoskr-user-id`, a UUID. A missing, repeated or malformed header is `401`.
- The listener is loopback only and trusts the header. Edge removes any `x-ratatoskr-` header that a client sends.
- Every query names the user. An object of another user and one that does not exist give the same `404`.

## Routes

| Route | Answer | Example |
|---|---|---|
| `GET /v1/threads/posts` | A list of posts, newest `collected_at` first | [posts.json](../examples/read-routes/posts.json) |
| `GET /v1/threads/posts/{source_id}` | One post | [post.json](../examples/read-routes/post.json) |
| `GET /v1/threads/data-exports` | A list of data exports, newest `received_at` first | [data-exports.json](../examples/read-routes/data-exports.json) |
| `GET /v1/threads/data-exports/{data_export_id}` | One data export | [data-export.json](../examples/read-routes/data-export.json) |

- The listener also carries [the receipt of Data Exports](data-export-import.md#receipt), outside the prefix, so a client cannot reach it through the prefix, and the internal route of a [restatement](social-source-publishing.md#restatement), for a caller on this host. Nothing else answers. Another path is `404` and another method on a route is `405`.
- Every answer has `Cache-Control: no-store`.
- A time is a contract `WireTimestamp`: RFC 3339 in UTC with `Z`.
- Each example is the answer of the real handler to synthetic rows. A test fails when a file and the handler differ.

## Lists

- A list is `{"items": […], "next_cursor": "…"}`. `next_cursor` is `null` on the last page.
- `limit` is 1 to 100, default 25. `cursor` is opaque and belongs to the list that returned it.
- The cursor names the time and the identifier of the last row. Both never change, so a full walk visits each row once, also while an import writes. A row that arrives during a walk appears in it only if its place is still ahead.
- An unknown or repeated parameter, a value outside its rule and a cursor that does not decode are `400`. A route for one object takes no parameter.
- A page is one query, whatever its size, and starts from an index on the user and the page key.

## A post

| Member | Meaning |
|---|---|
| `source_id` | The `social_source_id` of the published facts |
| `permalink` | The [canonical permalink](permalink-canonicalization.md), with the handle when any evidence of the user gave it |
| `author` | The handle in the permalink, or `null` when the permalink has none, as in a Data Export. No provider answer confirmed it |
| `excerpt` | In a list: the first 280 characters of the text, or `null` |
| `text` | In one post: the whole text, or `null` |
| `relations` | In one post: always empty. No lane of this service records relations yet |
| `collected_at` | The time at which Platform accepted the capture, the receipt time of the export, or the time when the own post was first listed. The first of them stays |
| `media` | Always empty. No lane of this service records media facts yet |
| `acquisition` | `official_api` and `authoritative_platform_state` for an own post. Otherwise `method` and `saved_authority` of the capture that Platform accepted last, or `data_export` and `export_observation` without one, and `data_export_id`, the first export that named the post, or `null` |
| `availability` | `available` with `observed_at`, the time when the official API gave the own post in its present form or, without one, the capture time of the current text that the browser of the user showed. The device states that time, so it can be wrong. Otherwise `unknown` and `null` |

- `available` says that the post could be read at `observed_at`, and nothing about now. `unknown` is a post that nobody has shown: a saved link, or a post that only an export names. Nobody asks Threads whether a post still exists, and a post that a later listing does not name stays as it is, so no other state occurs.
- `text` is the text of the official API for an own post, else the newer one of two: the text of the Data Export of the user, at [the time of that export](data-export-import.md#the-time-of-an-export), and the text of the browser extension that Platform accepted last, at the time of that acceptance. A capture without a text never hides it. A post without any text says `null`, never an empty string.
- A text is plain text, not markup. A client escapes it before it shows it.
- `saved_authority` is `explicit_user_capture`, `export_observation` or `authoritative_platform_state`. The last one says that the user published the post. None says that the post is in the native Saved list of Threads now. No member says so, because Threads offers no interface that reads that list.
- One post is one item for a user, whether they captured it, imported it or published it, and however often. Nothing moves it.
- The archive shares its post records between users. A text and an availability come only from the captures, the exports and the connected account of the user who asks.
- A post leaves the list when its last capture is removed, unless an export or the official API named it.
- The posts of a connected account are listed from the first [listing](own-account-sync.md) on, before their analysis. A disconnected account keeps its posts.

## A data export

| Member | Meaning |
|---|---|
| `data_export_id` | The identifier of the import run |
| `state` | `running`, `completed`, `completed_with_warnings` or `failed` |
| `received_at`, `size_bytes` | When the archive arrived, and its size |
| `failure` | The [closed code](data-export-import.md#the-end-of-the-operation) of a failed run, or `null` |
| `records` | `null` until the import completed. Then `posts`, the distinct posts, and `processed`, which also counts the records without a post, the posts without their text and the files that are not read |
| `completeness` | `null` until the import completed. Then the counts `matched`, `export_only`, `capture_only` and `not_comparable`, the `warnings`, and the `disclaimer` that says what the comparison does not prove |

[data-export-import.md](data-export-import.md) describes the states and the counts.

## Refusals

Every refusal is a contract error envelope with a fixed sentence.

| Status | Code |
|---|---|
| `400` | `threads.request.invalid` |
| `401` | `threads.request.unauthenticated` |
| `404` | `threads.post.not_found`, `threads.data_export.not_found`, `threads.route.not_found` |
| `405` | `threads.request.method_not_allowed` |
| `503` | `threads.archive.unavailable`, retryable |

No answer holds a credential, a local path, a blob reference, a digest, a note, an identifier of Knowledge, or an error text of the provider or the database.

Tests: `services/threads-archive/tests/read_routes.rs`, `crates/threads-archive/tests/library.rs`. `THREADS_ARCHIVE_UPDATE_EXAMPLES=1` writes the examples again.
