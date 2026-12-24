# Public resolution

How Ratatoskr reads a public Threads post through the approved oEmbed endpoint and stores what it saw.
[`capture-resolution`](capture-resolution.md) covers retries and reports.

## Request

- The only provider surface is the configured, approved Threads oEmbed endpoint over verified HTTPS. The
  service sends no browser cookie, password, MFA value or hidden consumer API request.
- It follows no redirect and accepts at most 256 KiB.
- An unsupported URL, a non-success status, an oversized or malformed response and a permalink that does not
  match each give an explicit outcome. None creates post content or a native Saved-list claim.

## Evidence

- Every accepted response is stored as raw evidence with its hash, length, media type and observation time.
  Each successful resolution appends one post revision that names the evidence and the parser version.
- Resolution never updates or deletes earlier evidence or revisions. After two different observations of a
  post, both stay addressable, and the current post shows the later one.

## Normalized post

- A resolved post has its provider identity, its permalink and its availability. It has no text: the oEmbed
  answer has no field for one, and Meta permits its `html` only
  ["to provide front-end views of Threads posts"](https://developers.facebook.com/docs/features-reference/threads-oembed-read).
- An answer without `html` is refused. The value is not read, not stored outside the raw evidence and not
  published. The text of a post is absent, never empty and never a guess.
- A resolution never changes a text that another lane stored for the same post.
- The same evidence, parser version and capture give the same provider identity, permalink, availability and
  relation order.
- A post that this lane creates has `public_resolution` acquisition and `explicit_user_capture` authority. A
  post that already exists keeps its own provenance.
- Repeated observations converge by the stable provider post ID. Similar text or the same author never merges
  two posts.

## Refresh

These rules bind [re-resolution](re-resolution-jobs.md), scheduled or started by an operator. No worker runs it
yet.

- It uses the same validation, evidence and outcome rules. It widens no permalink form, redirect, media
  behaviour, authority or unavailable state.
- Just before the request, the library checks again that the capture exists, is due and is resolved,
  unavailable or failed, and that the budgets allow it. A candidate that no longer qualifies is skipped: no
  request, raw object, revision, tombstone or source fact.
- Planned: that check also covers the owner, the supported permalink and a private or deleted upstream state.
