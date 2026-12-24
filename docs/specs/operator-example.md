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

## `deploy/systemd/ratatoskr-threads.service`

- The unit runs `/usr/local/bin/ratatoskr-threads-archive` as the user and group `ratatoskr-threads`, with
  `/etc/ratatoskr/threads.conf` as its environment. It runs `check-config` first, so an invalid configuration
  stops the start.
- `SupplementaryGroups=ratatoskr` lets the process reach `/etc/ratatoskr` and the log directory. The user, the
  groups and the directories belong to the host, and the unit does not create them.
- The process can write only the raw object root of the example. Its output goes to
  `/mnt/nvme/ratatoskr/logs/threads.log`.
- systemd starts the process again 10 seconds after any exit. `TimeoutStopSec=35s` is longer than the default
  shutdown window of 10 seconds; raise both together.
- The unit is part of `ratatoskr.target`.

## `deploy/postgres/role.sql`

A PostgreSQL administrator runs this file. It creates the role `ratatoskr_threads` without a password and
grants it `connect` and `create` on the database `ratatoskr`.
