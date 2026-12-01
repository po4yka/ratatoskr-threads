## 1. Pin the property with a failing test

- [x] 1.1 Add `crates/threads-archive/tests/oembed_tls.rs`: building `ApprovedOembedClient` leaves `rustls::crypto::CryptoProvider::get_default()` empty. Run it before the fix and confirm it fails because the builder installed the `ring` provider process-wide.

## 2. Give the client a per-client rustls configuration

- [x] 2.1 Build the oEmbed client from a prebuilt `rustls::ClientConfig` (ring provider, `webpki-roots`, ALPN `http/1.1`) through `tls_backend_preconfigured`; remove `install_default()`; add `webpki-roots` as a direct dependency; ban direct `reqwest` client construction in `clippy.toml`. Run the test from 1.1 and confirm it passes.

## 3. Verify

- [x] 3.1 Run the CI gate locally: `cargo fetch --locked`, `cargo deny --locked check`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, the 850-line size ratchet, `cargo build --workspace --locked`, `cargo test --workspace --locked` (212 passed, 0 failed), `cargo test --workspace --locked --doc`, `cargo build --workspace --locked --release`. All exit 0.
- [x] 3.2 `openspec validate --all --strict` and `openspec validate --archived` with the CI version (`@fission-ai/openspec@1.10.0`): 24 and 9 passed, 0 failed.
