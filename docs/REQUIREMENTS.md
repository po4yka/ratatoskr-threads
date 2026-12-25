# Threads connector requirements

## Goals

1. Connect supported Threads accounts through official OAuth/capabilities.
2. Archive own accessible posts/replies and their relation graph when permitted.
3. Accept explicit captures from mobile/browser clients.
4. Keep the text that the browser extension sends with a capture, and ask the provider nothing for a capture.
5. Import user-provided Data Exports safely and support optional separately consented publishing.

An operator connects an account (goal 1). Of goal 2 the own posts are archived; replies need another permission and are not. The product offers goals 3 and 4. The import of goal 5 exists in code, and its entry point waits for a decision of the owner; publishing does not exist.

## Non-goals

Authoritative native Saved synchronization when no supported endpoint exists, private-content bypass, password/cookie login, hidden API interception, or stealth scraping.

## Requirements

- Acquisition and saved authority are explicit on every record.
- Post, reply, quote, repost, and thread-root relations are versioned and cycle-safe.
- Explicit capture proves Ratatoskr intent, not native Saved membership.
- Private/unavailable content remains explicit status unless user provides an artifact.
- Raw exports/unknown records precede normalization.
- Provider writes require separate capability, consent, idempotency, and audit.

First slice: explicit capture with its text -> SocialSource -> Knowledge analysis; a link without a text is kept as it is.

## Item 9 lifecycle requirements

- Capture/connection deletion must enumerate every owned table/blob class, refuse cross-owner or
  unknown targets without mutation, preserve shared holdings, erase final content and credentials,
  propagate one typed Knowledge removal fact, and replay idempotently.
- Parser reprocessing must verify the retained receipt and exact parser, make dry-run read-only and
  report-identical to apply, preserve omitted/unknown projections, checkpoint apply, and replay.

Normal acceptance uses synthetic/redacted archives. A real protected Threads export remains an
explicit external validation gap and must not be claimed from fixture coverage.
