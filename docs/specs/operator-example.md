# Operator example

The files that an operator copies to install the service on the shared host.

## `deploy/systemd/threads.conf.example`

The example states every key that explicit capture needs, and it loads through the service's own
configuration loader once its absolute paths exist. The four keys of the Threads app are comments, because the
service refuses to start without their files.

| Key | Value |
|---|---|
| Operator listener | `127.0.0.1:9084` |
| Product listener | `127.0.0.1:8101` |
| Database URL | role `ratatoskr_threads`, a placeholder password, `@127.0.0.1:5432/ratatoskr` (the shared database) |
| Bus URL | `nats://127.0.0.1:4222` |
| NKey seed path | `/etc/ratatoskr/threads.nkey` |
| Raw object directory | `/mnt/nvme/ratatoskr/blobs/ratatoskr-threads` |
| Resend delay and cap | the defaults in [`removal-acknowledgement`](removal-acknowledgement.md) |

## `deploy/systemd/ratatoskr-threads.service`

- The unit runs `/usr/local/bin/ratatoskr-threads-archive` as the user and group `ratatoskr-threads`, with
  `/etc/ratatoskr/threads.conf` as its environment. It runs `check-config` first, so an invalid configuration
  stops the start.
- `SupplementaryGroups=ratatoskr` lets the process reach `/etc/ratatoskr` and the log directory. The shared
  group and the directories belong to the host, and the unit does not create them.
- The process writes only the raw object directory, which the operator creates. The unit starts without it too,
  but then each Data Export is refused and no own post is read. Its output goes to
  `/mnt/nvme/ratatoskr/logs/threads.log`.
- systemd starts the process again 10 seconds after any exit. `TimeoutStopSec=35s` is longer than the default
  shutdown window of 10 seconds; raise both together.
- The unit is part of `ratatoskr.target`.

## `deploy/sysusers.d/ratatoskr-threads.conf`

A `systemd-sysusers` entry for the user and the group of the unit, `ratatoskr-threads`. The user has no home and no
shell, and the host chooses the number. The host installs the file as `/usr/lib/sysusers.d/ratatoskr-threads.conf`.

## The binary

CI publishes the binary of each commit on `main` for `linux/arm64` as
`ghcr.io/po4yka/ratatoskr-threads:sha-<commit>`. The rules are in
[`release-artifacts`](https://github.com/po4yka/ratatoskr-workspace/blob/main/docs/specs/release-artifacts.md). Before that,
the same commit passes the gate, and the `artifact` job starts the binary on `aarch64` with PostgreSQL and NATS, waits
for `/health/ready`, sends SIGTERM and expects exit code 0. The job configures no Threads app, so it says nothing about
the API of Meta.

## `deploy/postgres/role.sql`

A PostgreSQL administrator runs this file. It creates the role `ratatoskr_threads` without a password and
grants it `connect` and `create` on the database `ratatoskr`.

## The connection of a Threads account

The rules are in [`official-oauth`](official-oauth.md). The steps on the host:

1. Create the directory and the two files. The app secret goes into its file by hand, without a command that
   the shell keeps:

   ```bash
   install -d -o ratatoskr-threads -g ratatoskr-threads -m 0750 /mnt/nvme/ratatoskr/blobs/ratatoskr-threads
   install -o root -g ratatoskr-threads -m 0440 /dev/null /etc/ratatoskr/threads-app.secret
   install -o root -g ratatoskr-threads -m 0440 /dev/null /etc/ratatoskr/threads-token.key
   openssl rand -hex 32 > /etc/ratatoskr/threads-token.key
   ```

2. Remove the comment signs of the four keys in `/etc/ratatoskr/threads.conf`, set the app ID and the redirect
   address, and restart the service.
3. Connect the account, with the UUID of the user in Platform:

   ```bash
   systemd-run --pty --wait --collect --uid=ratatoskr-threads \
     -p EnvironmentFile=/etc/ratatoskr/threads.conf -p SupplementaryGroups=ratatoskr \
     /usr/local/bin/ratatoskr-threads-archive connect <user-uuid>
   ```

   The first run follows within 30 seconds. The same command with `disconnect` ends the connection.
4. When the notification "Threads needs a new connection" arrives, do step 3 again.
