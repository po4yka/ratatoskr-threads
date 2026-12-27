# Threads connector interfaces

## Inbound

Read routes for one user on the product listener: [`read-routes`](specs/read-routes.md).

`POST /internal/library/restatements` on the same listener, with which Edge on the same host has one unchanged
[source stated again](specs/social-source-publishing.md#restatement). No public path of Edge maps to it.

The operator commands [`connect` and `disconnect`](specs/official-oauth.md#commands), explicit capture, Data Export import, optional publish/reply, privacy/delete, and operation commands. Platform delivers a Data Export to [`POST /v1/data-exports`](specs/data-export-import.md#receipt).

## Outbound

Social-source facts, operation reports, and one notification: the connection of an account [needs a new grant](specs/official-oauth.md#when-a-new-grant-is-needed).

## Rules

Commands include owner/account/operation/idempotency. Capture includes canonical URL, captured time, acquisition, optional text of the browser extension, and optional note/collections. Provider credentials remain local. A capture causes no provider request. Relation events reference stable provider nodes and allow unresolved endpoints. Writes validate current capability/scope and explicit consent. Errors distinguish unsupported, auth/reauth, private/unavailable, invalid URL/archive, limits, policy, write conflict, and transient provider failure.

## Item 9 interfaces

- Privacy preview/apply names authenticated owner, stable operation id, and exactly one capture or
  connection. Reports contain only closed class/action/count entries.
- Final local deletion emits `social.source.removed.v1` with source id, owner, `user_requested`, and
  removal time. It carries no snapshot, URL, text, note, or credential. Existing consumers remain
  compatible; Knowledge must consume the additive removal event before deletion is considered
  propagated.
- `reprocess-export dry-run|apply` requires owner, retained run id, and exact parser; apply also
  requires an operation id. Stdout is one JSON report, stderr diagnostics, exits `0/1/2/78`.

Rollout enables additive consumers first, then producers/workers. Rollback disables worker and CLI
apply entry points without retracting already published privacy facts or content-free audit.
