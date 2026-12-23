# Re-resolution jobs

The rules for refreshing public Threads captures without crawling, privacy bypass or an exceeded budget. The
library decides selection and admission; no worker runs it and no code stores a run yet.

## Selection

- A run considers only live captures whose deadline is due and whose last observation is resolved, temporarily
  unavailable or resolver-failed.
- It excludes captures that were deleted locally, posts that were private, inaccessible or deleted upstream,
  and unsupported URLs. Candidates run in order of due time, then capture ID.
- Just before the request, the capture is checked again. A capture that was deleted in the meantime gets no
  request, and nothing recreates its source, revision or analysis.
- Only the approved [public resolver](public-resolution.md) is used: no login session, cookie, hidden API or
  anti-bot bypass.
- Planned: exclude captures that hold only a user upload, and admit a capture that is still `accepted` after a
  resolver failure. The check before the request refuses it today.
- Planned: the check before the request also refuses another owner and a post that became private or deleted
  upstream. Only the selection excludes such a post today.

## Budgets

- A run has finite, non-zero limits for captures, provider requests, response bytes, duration and concurrency.
- Before a request starts, one reservation covers every run limit and the provider's remaining allowance for
  the endpoint. If one is exhausted, or the provider allowance is unknown, no request starts.
- The skip reason names the limit: item, request, bytes, deadline, concurrency or provider. An exhausted
  provider allowance is never counted as a resolver failure.
- Planned: retries use the same request and deadline limits. A response that would exceed the byte limit is
  refused, and no part of it is stored.

## Results

- Equal content appends evidence and publishes nothing.
- Planned: the worker applies the [public-resolution](public-resolution.md) evidence rules and publishes one
  `social.source.updated.v1` when the content changed. A timeout, a malformed or unavailable response or an
  exhausted budget keeps the current source, and never counts as evidence of deletion.
- Planned: a run reports the counts of attempted, updated, unchanged, skipped by reason and failed captures,
  requests and bytes, without URLs or post bodies.
