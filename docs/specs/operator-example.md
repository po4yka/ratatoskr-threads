# Operator example

The files that an operator copies to install the service on the shared host.

## `deploy/systemd/threads.conf.example`

The example states every key that explicit capture needs, and it loads through the service's own
configuration loader once its absolute paths exist.

| Key | Value |
|---|---|
| Operator listener | `127.0.0.1:9084` |
| Product listener | `127.0.0.1:8101` |
| Database URL | role `ratatoskr_threads`, a placeholder password, `@127.0.0.1:5432/ratatoskr` (the shared database) |
| Bus URL | `nats://127.0.0.1:4222` |
| NKey seed path | `/etc/ratatoskr/threads.nkey` |
| oEmbed endpoint | `https://graph.threads.com/oembed` |
| Raw object root | `/mnt/nvme/ratatoskr/blobs/ratatoskr-threads` |
| Attempts, batch size, poll interval | the defaults in [`capture-resolution`](capture-resolution.md) |
| Resend delay and cap | the defaults in [`removal-acknowledgement`](removal-acknowledgement.md) |

## `deploy/postgres/role.sql`

A PostgreSQL administrator runs this file. It creates the role `ratatoskr_threads` without a password and
grants it `connect` and `create` on the database `ratatoskr`.
