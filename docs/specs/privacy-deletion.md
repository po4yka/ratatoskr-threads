# Privacy deletion

How an owner deletes one capture or one official connection, what goes, what stays, and what Knowledge learns
about it. The library implements this; the service has no route or command for it yet.

## Request

- A request carries the authenticated owner, a stable operation ID and exactly one target: a capture or an
  official connection.
- An unknown target and a target of another owner get the same refusal and change nothing.
- A repeat of the same owner, operation and target returns the stored result. It adds no second removal fact,
  audit row or blob task. The same operation ID with another owner or target is refused.

## Plan

- Every table and every blob reference class of this service has one classification for each target kind:
  delete, detach, retain as audit, retain because another live holding needs it, or not applicable. A test
  fails when the schema has a class without one.
- A preview returns the plan that an apply would use and changes no database, blob or outbox state.
- The report holds the counts of rows and blobs per class. It never holds content, URLs, notes, usernames or
  token material.
- Planned: when the last holding goes, count the posts, revisions, relations, sources and blobs that go
  with it. The report shows 0 for them today, and it lists the credential audit as retained although a
  connection deletion removes it.

## Capture

- The deletion removes the capture with its note and its text.
- The post, its relations and raw evidence stay while another capture, an official connection or
  another owner's source needs them.
- When the owner has no other capture, official connection or Data Export for the source, the source, its revisions and its
  Knowledge links go, and one [`social.source.removed.v1`](social-source-publishing.md#local-removal) commits.
- When the last capture of a post goes and nothing else holds it, the time of the deletion stays under the
  source identity, also for a capture without a text. A capture command that Platform issued at or
  before that time is refused when it arrives later. The `issued_at` of its envelope decides, never
  `captured_at`, which can be the clock of a browser. A later command captures the post again.
- A late command for a post that another capture, a Data Export or a connected account of the
  owner still holds is accepted,
  because the deletion erased no post.
- When the post stays, the text of the deleted capture goes everywhere: from the revisions, from the facts in
  the outbox and from Knowledge. If a fact with that text exists and no other capture, Data Export or
  connected account of the owner has the same text, one `social.source.removed.v1` and then a new `social.source.captured.v1` with the
  remaining evidence commit. Knowledge then analyses the remaining text once more. If the text was never
  published, or something else has it, nothing is sent.
- Planned: serialize a deletion with the intake. A command that is stored in the same moment as the deletion
  can still keep its capture.
- A deletion never claims a native unsave or an upstream deletion.
- The post leaves [the list of the owner](read-routes.md) with the last capture, unless a Data Export or
  the official API named it.
- No operation deletes a Data Export yet, so a post that an export named stays in the archive.

## Connection

- The deletion removes the encrypted token, the credential audit, the checkpoint, the account row, and the answers
  that the token got, whose files get a deletion task.
- `disconnect` is another thing: it [deletes the token only](official-oauth.md#commands).
- Posts of the account that nothing else needs go too. Each source without another holding produces one removal
  fact.
- Explicit captures survive with their acquisition method and saved authority, and their source produces no
  removal fact. When the text of the official API was published and nothing else has it, one removal and then a
  new fact with the remaining evidence commit, as for a [capture](#capture).
- The operation makes no provider write: it deletes no provider post and unsaves nothing.

## Completion

- The row changes, the audit, the removal facts and the blob deletion tasks commit in one transaction. When it
  fails, the target stays live and no audit, event or task is visible.
- The audit keeps the operation and target IDs, the reason, the counts, the times and the state. It never
  keeps credentials, post bodies, notes, full URLs or archives.
- Blob deletion can finish later, under the rules in [`blob-deletion`](blob-deletion.md).
- Planned: the operation stays pending until every scheduled blob is verified deleted or absent. Today the
  operation is `complete` at the commit, and only the blob task stays pending.

## Outbox

When a source or its published text goes, the deletion also removes the facts of the source from the outbox. It
selects only the rows of the owner of the request. The operation of a fact that was not sent yet ends in the same
transaction: `failed` with `social.source.unavailable` when the post goes, and `succeeded` with
`capture_preserved` when the post stays. The operation reports stay, because every operation needs its end, and
they hold no content.

No deletion removes a `social.source.removed.v1` row from the outbox. A removal that Knowledge has not
acknowledged keeps its stored bytes, whatever is deleted later.
