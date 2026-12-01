//! TLS wiring of the oEmbed client (change `fix-oembed-tls-client-config`).
//!
//! This file is its own test binary and holds one test, so no other test in the same process can
//! install a rustls provider before the check.

use ratatoskr_threads_archive::public_resolution::ApprovedOembedClient;
use rustls::crypto::CryptoProvider;

#[test]
fn building_the_oembed_client_installs_no_process_wide_crypto_provider() {
    assert!(
        CryptoProvider::get_default().is_none(),
        "precondition: nothing in this process installed a rustls provider"
    );

    ApprovedOembedClient::new("https://graph.threads.com/oembed")
        .expect("an approved endpoint builds a client");
    ApprovedOembedClient::for_loopback_test("http://127.0.0.1:9/oembed")
        .expect("a loopback endpoint builds a client");

    assert!(
        CryptoProvider::get_default().is_none(),
        "the oEmbed client carries its own provider and leaves the process default alone"
    );
}
