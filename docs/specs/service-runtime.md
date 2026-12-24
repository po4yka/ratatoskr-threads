# Service runtime

How the `ratatoskr-threads` process reads its configuration, starts, reports its state to an operator
and stops. Every capability in the binary runs inside this contract.

## Configuration

- All configuration comes from environment variables with the prefix `RATATOSKR__`; `__` separates the
  levels. An unknown key under the prefix is an error that names the key.
- Three required values have no default. The configuration is invalid without `RATATOSKR__BUS__URL` and, once
  that is set, without `RATATOSKR__PUBLIC_RESOLUTION__RAW_OBJECT_ROOT`. `check-config` accepts a missing
  `RATATOSKR__STORAGE__DATABASE_URL`, but the service refuses to start without it and exits 1.
- A limit, such as the number of database connections, must be a positive integer.
- The operator listener defaults to `127.0.0.1:9084`. The product listener, which carries the
  [read routes](read-routes.md), defaults to `127.0.0.1:8101` (`RATATOSKR__API__LISTEN_ADDRESS`). An address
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

- Readiness is 503 until startup is complete, 200 once both listeners are bound and the workers run, and 503
  again when draining begins or a worker stops.
- The body lists the checks in a stable order by name: `bus`, `database`, `deletion_acks`, `drain`,
  `resolver`, `startup`. Each check passes, or fails with a reason. The database check appears only when a
  database is configured, and a worker check only once the worker has started.
- A database that does not answer shows a failed check with the reason `dependency_unavailable`, and
  readiness stays 200.
- A readiness request never opens a database connection. A background probe asks the database every
  5 seconds.

## Stop

- On SIGTERM or SIGINT the service stops taking new work, finishes within the shutdown window
  (`RATATOSKR__LIMITS__SHUTDOWN_TIMEOUT_MS`, default 10000), closes the database pool, flushes telemetry and
  exits 0. A second signal does not extend the window.
- When the NATS worker, the capture resolver or the deletion-acknowledgement consumer returns before a
  shutdown, the service answers 503 on `/health/ready` and exits with a non-zero status. It never logs the
  error and stays ready. A lost broker connection counts after 5 seconds.
