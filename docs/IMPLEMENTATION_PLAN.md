# Threads connector implementation plan

1. Scaffold service, config, telemetry, health, errors, and `threads_archive` schema.
2. Define capability, acquisition, authority, upstream status, and relation contracts.
3. Implement explicit capture, permalink canonicalization, idempotency, and unavailable fallback.
4. Take the text of a captured post from the browser extension. A public resolution through oEmbed existed until 2026-12-25 and was removed.
5. Publish SocialSource and integrate with Knowledge.
6. Connect an official account with an operator command and keep its token. **Complete.**
7. Read the own posts of a connected account. **Complete for posts.** Replies need the permission `threads_read_replies`.
8. Implement immutable safe Data Export import and completeness report.
9. **Complete:** privacy deletion propagation and restartable parser reprocessing with dry-run reports.
10. Add optional publishing/reply only after separate consent ADR and tests.

Definition of Done: provenance/relations are correct, no hidden session access exists, imports are safe, writes explicit, private data authorized, schema/events/tests and the planned workspace flow pass.
