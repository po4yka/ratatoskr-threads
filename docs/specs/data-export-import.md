# Data Export import

How a user's Threads Data Export comes in, what the service reads in it, and what the import may claim. The
receipt and the import run only while `RATATOSKR__STORAGE__RAW_OBJECT_ROOT` is set, because the archives need
that directory.

## Receipt

Platform's Edge delivers one ZIP file with `POST /v1/data-exports` to the product listener. The headers and the
answers are the contract
[`social-data-export-receipt`](https://github.com/po4yka/ratatoskr-contracts/blob/main/docs/specs/social-data-export-receipt.md).

- The service checks the headers before it reads the body. An `Authorization` header is refused, because Edge
  authenticates the user itself.
- An archive has at most 512 MiB. It goes to the raw store while it arrives, and the service checks its size and
  its digest. Of an archive that differs from its declaration, or that does not arrive, nothing stays.
- `202` means that the bytes, the operation and the waiting import are stored. The import runs later.
- The same archive of the same user is the same data export, and it is read once. Each operation that brings it gets
  an end of its own. The same bytes from another user are another data export.
- The archive is read again when it comes again, if its import failed because the stored file was damaged or gone,
  or if another version of the parser read it.
- A refusal comes after the rest of the body, which the service throws away for at most 30 seconds. Otherwise the
  answer would be lost. A client that sent `Expect: 100-continue` gets a refusal of its headers at once.

| Status | Code | Meaning |
|---|---|---|
| `400` | `threads.request.invalid` | A header is missing or outside its rule, or `Content-Length` is not the declared size |
| `400` | `threads.data_export.differs` | The bytes have another size or digest than declared |
| `401` | `threads.request.unauthenticated` | An `Authorization` header, or no usable user |
| `408` | `threads.data_export.incomplete` | The sender stopped, or was silent for 60 seconds. Retryable |
| `409` | `threads.data_export.operation_taken` | The operation already brought another archive |
| `413` | `threads.data_export.too_large` | The declared size is above the limit |
| `503` | `threads.archive.unavailable` | The database or the directory failed. Retryable |

`GET /v1/capabilities` lists `social_export.receipt` while the route exists. Without the directory both routes are
`404`.

## What is read

The service reads one list: `saved_threads.json` in the folder `threads`, wherever that folder is. An export of the
Threads account has it at the top, and an export of Instagram has it below `your_instagram_activity`. When an archive
has more than one, they are joined. No other file is decompressed. Another JSON file of that folder is only named in
`export_records`.

- The own posts of the export, `threads_and_replies.json`, are left out. They have no link and no code, so nothing
  can join them with the posts that the [official API](own-account-sync.md) gives, and the API gives them better.
- The list has two known forms: a list of records with `label_values`, or an object with a list of records with
  `string_map_data` or `string_list_data`. The structure comes from public parsers. No real export was read here.

| Limit | Value |
|---|---|
| Entries of the archive | 100,000 |
| Lists of one archive | 8 |
| One list after decompression | 64 MiB |
| Records of one list | 50,000 |
| One record | 1 MiB. A larger one is left out with a warning |

The number of entries is checked against the bytes of the directory, so a false number reserves no memory. A name in
the archive never becomes a path. A ZIP64 directory is read, and the checksum of a list has to be correct.

## A record

- **Link.** The post is found by the form of its address, never by a label, because labels depend on the language of
  the export. An address in a member `href` counts before any other, and then the one that is nearest to the top of
  the record. An address in the text of the post does not count. Two different posts at the same place are a conflict,
  and the record gives no post.
- **Identity.** The code in the address is the identity, as for a capture. `/t/<code>` and `/@<handle>/post/<code>`
  are [one post](permalink-canonicalization.md), and the address with the handle stays.
- **Text.** The text is the value with the label `Caption`, `Text`, `Подпись` or `Текст`, in any letter case. Only
  `Caption` is proven. With other labels nobody can tell the text from a title or a name, so the post comes without a
  text, and with a warning. An empty text is no text and no warning.
- **Damaged text.** Meta writes each byte of UTF-8 as one character. A text or a label is repaired when all of its
  characters are single bytes and decode as UTF-8. Any other one stays as it is.
- **Time.** `timestamp` says when the user saved the post. The posts of one archive with the same code are one post,
  and the text with the newest time stays.

## The time of an export

The file does not say when it was made. Its time is the newest `timestamp` in the list, because it cannot be older. It
is never later than the receipt. A list without any time gets the time of the receipt.

An export that is made long after the last save therefore looks older than it is. The error has one direction: it can
lose against a newer text of the browser, and it never replaces one that is newer than the last save.

## Into the library

- Every post gets `data_export` and `export_observation`, and joins [the posts of its owner](read-routes.md). A post
  that is already there keeps its place.
- A text replaces the text of an older export, never that of a newer one. [The publication
  rules](social-source-publishing.md#the-snapshot) choose between it, the browser and the official API.
- Nothing that an export leaves out is changed or removed.
- The text is only in the library of its owner: not in the shared post record, not in `export_records` and in no log.
- The report counts the posts of the export, those that the user captured too, those on one side only, and captures
  that cannot be compared.

## Facts in portions

Knowledge analyses each published text, and that costs money. A first export can bring hundreds.

- A user gets at most 10 facts in an hour, the last saved post first. This is the same portion as for the
  [own posts](own-account-sync.md), counted apart from it.
- The next portion is planned before the current one goes, so a restart makes none faster. A second export of the
  same user waits for the same hour.
- Only a post with a new text of an export, or one that was not in the library, waits for a fact.

## The end of the operation

One terminal report for each operation commits with the import. Its kind of result is `social_export.import`, and its
target `data_export:<data_export_id>`.

| Import | Report |
|---|---|
| `completed` | `succeeded` |
| `completed_with_warnings` | `partially_succeeded` with the warnings below |
| `failed` | `failed` with one error below, not retryable, and a message that says what to do |

The codes have the prefix `threads.data_export.` in a report. The [read routes](read-routes.md#a-data-export) show
them without it.

| Error | What the user has to do |
|---|---|
| `html_format` | Request the export again in the format JSON |
| `no_saved_posts` | Upload the other files of the export, or request one with the category Saved |
| `damaged_archive` | Download the export again and upload the file as it came |
| `unknown_form` | Wait for an update of Ratatoskr |
| `too_large` | Request an export with only the category Saved |
| `archive_lost` | Upload the export again |

| Warning | Meaning |
|---|---|
| `post_not_identified` | A record has no address of a post, more than one, or is too large |
| `text_not_found` | The label of the text is not known, or the text has characters that a fact cannot carry |

A failure of the database or of the directory does not end an import. The task `data_exports` stops, the supervisor
starts it again, and the import begins from its start. Files that an upload left unfinished are removed after 24 hours,
when the task starts.

Metric: `threads_data_exports_total`, with the outcome or the code of the error.

Tests: `crates/threads-archive/tests/saved_posts.rs`, `crates/threads-archive/tests/data_export.rs`,
`services/threads-archive/tests/receipt.rs`.
