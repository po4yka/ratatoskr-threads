## Why

The `reqwest` 0.12 to 0.13 refresh moved the oEmbed client off `rustls-tls-native-roots`. The `rustls` feature of `reqwest` 0.13 brings `aws-lc-rs`, whose licence `deny.toml` does not allow, so the workspace uses `rustls-no-provider`. With that feature, `reqwest` panics when it builds a client and no rustls crypto provider is available. The refresh fixed this with `rustls::crypto::ring::default_provider().install_default()` inside `oembed_client_builder`. That call has two problems:

- It changes process-wide state. Every later rustls user in the process gets the `ring` provider as its default.
- When some other code installed a different provider first, the call fails silently, and the oEmbed client then uses that other provider.

In 0.12 the client trusted the host certificate store (`rustls-tls-native-roots`). After the refresh, `reqwest`'s platform verifier also reads the host certificate store, when the client is built.

The repository owner decided to use the shape of `po4yka/ratatoskr-instagram` (`crates/instagram-archive/src/http_client.rs`).

## What Changes

- The oEmbed client gets a complete per-client `rustls::ClientConfig` through `reqwest::ClientBuilder::tls_backend_preconfigured`: the `ring` provider, the bundled `webpki-roots` trust anchors, safe default protocol versions, no client authentication, and ALPN `http/1.1` only (this workspace builds `reqwest` without HTTP/2).
- The client installs no process-wide rustls provider.
- `webpki-roots` becomes a direct dependency of `ratatoskr-threads-archive`.
- `clippy.toml` refuses the direct constructors `reqwest::Client::new`, `reqwest::Client::builder`, `reqwest::ClientBuilder::new` and `reqwest::get`, which build a client without the TLS configuration and panic. `Client::default()` and `ClientBuilder::default()` are trait methods that the list cannot name precisely; the comment in `clippy.toml` says so.
- The timeouts, the redirect policy, the approved-host check and the body limits do not change.

## Capabilities

No contract changes. The approved endpoints, the request, the refusals and the response limits stay the same. Two things change: the crypto-provider wiring, and the trust anchors. The client now trusts the Mozilla root set compiled into `webpki-roots` in place of the host certificate store. A host that adds a private CA to its store no longer extends what the oEmbed client trusts; the approved hosts (`graph.threads.com`, `graph.threads.net`) use public certificates. No spec states the trust source, so `skip_specs: true` is set in the change manifest.

## Impact

- `crates/threads-archive/src/public_resolution.rs` (`build_oembed_client` replaces `oembed_client_builder`; its two callers change).
- `Cargo.toml`, `crates/threads-archive/Cargo.toml`, `Cargo.lock` (`webpki-roots` becomes direct; it is already in the lockfile).
- `clippy.toml` (`disallowed-methods`).
- New test binary `crates/threads-archive/tests/oembed_tls.rs`.
- `rustls-platform-verifier` stays in the lockfile: `reqwest`'s `rustls-no-provider` feature always depends on it.
