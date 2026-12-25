# Service runtime

How the `ratatoskr-threads` process reads its configuration, starts, reports its state to an operator
and stops. Every capability in the binary runs inside this contract.

## Configuration

- All configuration comes from environment variables with the prefix `RATATOSKR__`; `__` separates the
  levels. An unknown key under the prefix is an error that names the key.
- Two required values have no default. The configuration is invalid without `RATATOSKR__BUS__URL`. `check-config` accepts a missing
  `RATATOSKR__STORAGE__DATABASE_URL`, but the service refuses to start without it and exits 1.
- The keys of the [Threads app](official-oauth.md#configuration) are optional and belong together.
- `RATATOSKR__STORAGE__RAW_OBJECT_ROOT` is optional. Without it the service takes no Data Export and reads no own
  posts.
- A limit, such as the number of database connections, must be a positive integer.
- The operator listener defaults to `127.0.0.1:9084`. The product listener, which carries the
  [read routes](read-routes.md) and the [receipt of Data Exports](data-export-import.md#receipt), defaults to `127.0.0.1:8101` (`RATATOSKR__API__LISTEN_ADDRESS`). An address
  that is not loopback is refused for both. No route is on both listeners.
- An invalid configuration stops the start. One report on standard error, written before any log
  subscriber exists, lists every violation by key and rule. It never shows a supplied value.
- `check-config` validates without opening a listener. It exits 0 when the configuration is valid and 78
  when it is not. A normal start with an invalid configuration also exits 78.

## Telemetry

- Logs are structured JSON with a configurable filter. The service refuses to start when telemetry
  cannot start.
- The first record at startup holds the service name, the crate version, the Git SHA and the effective
  configuration without secrets.

## Operator routes

All responses, a plain 404 for an unknown path included, carry `Cache-Control: no-store`. The 404 has no
error envelope.

| Route | Answer |
|---|---|
| `GET /health/live` | 200 from bind until exit, also while the process drains. It never consults a dependency. |
| `GET /health/ready` | 200 or 503 with the checks below |
| `GET /metrics` | Prometheus text, with a build-info gauge labelled with version and Git SHA |
| `GET /version` | service name, role, crate version, Git SHA (`unknown` outside a container build) and Rust version |

## Readiness

- Readiness is 200 only while startup is complete, no drain has begun and every task component below is ready.
  Otherwise it is 503.
- The body lists the checks in a stable order by name. Each check passes, or fails with a reason:

| Check | Subject | Reasons of a failure |
|---|---|---|
| `startup` | both listeners are bound | `startup_incomplete` |
| `drain` | no shutdown has begun | `shutdown_requested` |
| `database` | the last probe, which does not decide readiness | `dependency_unavailable` |
| `bus` | the first connection to the broker | `starting`, `disconnected`, `stopped` |
| `outbox` | the relay | `starting`, `restarting`, `stopped`, `publish_failed` |
| `outbox_upkeep` | the task that queues removals again and deletes old rows | `starting`, `restarting`, `stopped` |
| `own_posts` | the task that reads the [own posts](own-account-sync.md), when an app is configured | `starting`, `restarting`, `stopped` |
| `data_exports` | the task that [imports the Data Exports](data-export-import.md), when `RATATOSKR__STORAGE__RAW_OBJECT_ROOT` is set | `starting`, `restarting`, `stopped` |
| `threads_browser_capture`, `ratatoskr_threads_deletion_acks` | the consumer of the durable with that name | `starting`, `restarting`, `stopped`, `message_overdue` |

- The checks `outbox`, `threads_browser_capture` and `ratatoskr_threads_deletion_acks` appear with the first
  connection to the broker.
- The `database` check alone never makes the service unready. The tasks that need the database do, because
  they stop when it does not answer.
- A readiness request never opens a database connection. A background probe asks the database every
  5 seconds.

## Background tasks

The relay, the consumers, the inbox, the supervision and the readiness come from `ratatoskr-service-runtime`
(`docs/specs/service-runtime.md` of `ratatoskr-contracts`).

- A task that stops logs its error, fails its check and starts again in the same process, after 1 second at
  first and at most 30 seconds. The process does not exit for it.
- The service starts without the broker and tries to connect until it succeeds. Until then it serves the product
  routes, and `/health/ready` is 503.
- A consumer whose durable is missing or differs from its specification stays down, and starts when Edge
  corrects the durable. The service never creates or changes a durable.
- The relay of the crate publishes the outbox with `keep_published: None`. The deletion that the crate offers
  goes by age alone, so it would also delete a removal that Knowledge has not acknowledged, and nothing could
  [publish it again](removal-acknowledgement.md). The task `outbox_upkeep` of this service deletes the old rows
  instead.

## Stop

- On SIGTERM or SIGINT the service stops taking new work, finishes within the shutdown window
  (`RATATOSKR__LIMITS__SHUTDOWN_TIMEOUT_MS`, default 10000), closes the database pool, flushes telemetry and
  exits 0. A second signal does not extend the window.
- The listeners and the tasks share the window. A task or a request that does not finish in it is aborted, and
  the process exits 1. The broker delivers an unfinished message again.
- A listener that stops before a shutdown ends the process with exit code 1.
