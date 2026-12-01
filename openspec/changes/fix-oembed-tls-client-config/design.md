## Context

See [proposal.md](proposal.md). The reference is `crates/instagram-archive/src/http_client.rs` in `po4yka/ratatoskr-instagram`, which builds every `reqwest` client from a prebuilt rustls configuration.

## Goals / Non-Goals

**Goals:**

- Build the oEmbed client without a change to process-wide rustls state.
- Use the `ring` provider for this client always, whatever another part of the process installed.
- Trust only the compiled-in `webpki-roots` anchors, so the client does not depend on the host CA store.

**Non-Goals:**

- Change the timeouts, the redirect policy, the approved hosts, the content-type check or the body limits.
- Remove `rustls-platform-verifier` from the lockfile. `reqwest` 0.13 makes it a dependency of `rustls-no-provider`.
- Change the TLS setup of `sqlx` or `async-nats`.

## Decisions

- `reqwest::ClientBuilder::tls_backend_preconfigured` with a `rustls::ClientConfig` from `ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))`. The provider is local to the configuration, so `CryptoProvider::get_default()` stays unchanged.
- ALPN is `http/1.1` only. `reqwest` sets ALPN on the configurations it builds itself, but not on a preconfigured one, and this workspace compiles HTTP/1 only.
- A configuration failure maps to the existing redacted `PublicResolutionError::Network`, as a client build failure did before.
- The test that pins the change is a separate integration-test binary with one test. A test binary is one process, so a single test can check `CryptoProvider::get_default()` before and after the client is built without interference from other tests.

## Risks / Trade-offs

- [The client no longer trusts the host certificate store, which `reqwest` 0.12 `rustls-tls-native-roots` read] — the approved hosts use public certificates, and the owner chose the Instagram shape. A private CA or an intercepting proxy on the host is no longer trusted by this client.
- [The bundled roots change only when `webpki-roots` is updated] — the same trade-off as Instagram; Dependabot updates the crate.
- [A TLS option set later on the builder has no effect on a preconfigured configuration] — documented at the construction site; `clippy.toml` keeps construction in one function.

## Migration Plan

No rollout coordination. One commit; push when the local gate and `openspec validate --all --strict` pass.
