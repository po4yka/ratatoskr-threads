# Own posts

How the posts that a user published on Threads enter the archive through the official API. The service does
this in the shipped configuration when an app is configured and [an account is connected](official-oauth.md). Without a connected account it does
nothing.

## A run

- Each connected account has one run each hour. The next run is planned before the run starts, so a failure or
  a restart never makes the runs more frequent.
- A run refreshes the token when that is due, lists what is new, and publishes a small portion.
- A disconnection or a deletion in the middle of a run ends it. Nothing is stored after it.

## The listing

- The call is `GET /v1.0/me/threads` with `threads_basic`, at most 100 posts for each page. The run follows `paging.cursors.after`
  to the last page.
- The first listing has no lower limit. Each later one asks for what was published since one day before the
  last complete listing began. That finds an edit, which Threads allows for a few minutes only. A later change is not seen.
- A listing that stops half-way starts from its beginning in the next run. What it stored stays, and a second
  storage changes nothing.
- Each answer is stored as a raw object of the account before anything reads it. The same bytes are stored once.
- The identity of a post is the code in its permalink, as for a capture and an export. The numeric media ID of
  Meta is in the raw answer only.
- Meta leaves out the permalink of a post with a copyright flag. The name and the code in the answer give it then.
- An item without the documented fields is counted in the log and left out. The others are stored.
- A listing with more than 1000 pages, or one whose cursor does not move, is an error.
- A post that is missing from a listing is not taken for deleted.

What is not read:

- **Replies.** Their call needs the permission `threads_read_replies`, which nobody asks for.
- **Reposts** (`REPOST_FACADE`). They are posts of someone else.
- **The target of a quote.** Meta gives a numeric media ID, which names no post here. The post itself is stored.
- Media, insights and mentions.

## What a post says

- The evidence goes into the row of the user: the text, the time of its observation and the time of the
  publication. The shared post record gets no text.
- The text of the official API wins over a Data Export and over the browser, because it is the answer of the provider about the post of
  this user. The others stay stored. An own post that was captured before keeps its capture.
- An answer without a text never erases a known one.
- The fact has `official_api` and `authoritative_platform_state`. That says who published the post, and nothing
  about the native Saved list.

## The limit of the cost

Knowledge analyses each published post, and that costs money. The listing costs nothing.

| Limit | Value |
|---|---|
| Posts of one run | 10, the newest first |
| Runs of one account | 1 each hour |
| So at most | 240 posts on a day |

- A history of 1000 posts takes a little more than 4 days, one of 5000 about 21 days. The read routes show every post after the
  first complete listing.
- The posts that wait are marked in the database, so a restart loses none. New posts go before old ones.
- The limit counts new and changed posts. A post whose fact would repeat the last one sends nothing.
- `disconnect` stops the publication too. After a new `connect` the rest follows.

## Failures

- Too many calls (codes 4, 17, 32, 341 and 613, or a `429`), a fault of Meta and a lost connection postpone the listing to the next run. The
  portion of the stored posts is published all the same.
- Meta allows 4800 calls for each impression of the account in 24 hours. A run makes one call for 100 posts.
- A refusal of the token ends the runs: see [when a new grant is needed](official-oauth.md#when-a-new-grant-is-needed).
- A post that no fact can carry is logged without its content and is not tried again.
- A failure of the database or of the raw directory stops the task `own_posts`, which
  [starts again](service-runtime.md#background-tasks).
- `threads_own_posts_runs_total` counts the runs by `outcome`: `completed`, `postponed`, `needs_new_grant` and
  `disconnected`.
