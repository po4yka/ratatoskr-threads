# Own-account synchronization

How the posts and replies of a connected account enter the archive through the official API. The product
does not offer it. The library implements this behind a provider interface; no provider adapter exists, and
the service does not start the scheduler.

## Scope

- A run needs the own-content capability of the connected account
  ([`official-oauth`](official-oauth.md#capabilities)). Without it the run is a no-op that returns the
  unavailable reason, sends no provider request and leaves the checkpoint unchanged.
- A run covers only the posts and replies in the page that the official API returned. It never claims the
  whole account history or the native Saved list.

## Checkpoint

- Each account has one checkpoint. It advances only in the transaction that stores every observation of the
  completed scan, and the next scan starts there.
- When a scan fails part-way, the earlier checkpoint stays and no partial one is visible.

## Authority

- When a post already exists from public resolution, a capture or an export, the official observation replaces
  its projection, with `official_api` acquisition and `authoritative_platform_state` authority, in one
  transaction. One post stays, with the same provider identity.
- Linked explicit captures stay attached.
- A reply and its relation to the parent are stored together.
- This authority never means native Saved-list membership.
