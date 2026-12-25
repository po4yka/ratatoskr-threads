//! The address that the operator opens, the one that comes back, and the encryption of the token.

#![allow(clippy::expect_used, reason = "every fixture value is static")]

use std::collections::BTreeMap;

use reqwest::Url;
use secrecy::{ExposeSecret as _, SecretString};
use uuid::Uuid;

use ratatoskr_threads_archive::credential_cipher::{CredentialCipher, CredentialCipherError};
use ratatoskr_threads_archive::oauth::{App, Authorization, AuthorizationError};
use ratatoskr_threads_archive::test_support::threads_fake::{APP_ID, REDIRECT_URI};

const APP: App<'static> = App {
    id: APP_ID,
    redirect_uri: REDIRECT_URI,
};

fn begin() -> (Authorization<'static>, BTreeMap<String, String>) {
    let authorization = Authorization::begin(APP).expect("a state");
    let address = authorization.address().expect("an address");
    let url = Url::parse(&address).expect("an address");
    assert_eq!(url.origin().ascii_serialization(), "https://threads.com");
    assert_eq!(url.path(), "/oauth/authorize");
    (authorization, url.query_pairs().into_owned().collect())
}

fn code(authorization: &Authorization<'_>, pasted: &str) -> Result<String, AuthorizationError> {
    authorization
        .code(&SecretString::from(pasted))
        .map(|code| code.expose_secret().to_owned())
}

#[test]
fn the_address_asks_for_one_permission_with_a_fresh_state() {
    let (authorization, members) = begin();
    let (_, others) = begin();
    assert_eq!(members["client_id"], APP_ID);
    assert_eq!(members["redirect_uri"], REDIRECT_URI);
    assert_eq!(members["scope"], "threads_basic");
    assert_eq!(members["response_type"], "code");
    assert_eq!(members["state"].len(), 64);
    assert_ne!(members["state"], others["state"]);
    assert!(!format!("{authorization:?}").contains(&members["state"]));
}

#[test]
fn the_code_comes_out_of_the_pasted_address() {
    let (authorization, members) = begin();
    let state = &members["state"];
    let pasted = format!("  {REDIRECT_URI}?code=AQB-x_1&state={state}#_\n");
    assert_eq!(code(&authorization, &pasted).as_deref(), Ok("AQB-x_1"));
}

#[test]
fn another_answer_gives_no_code() {
    let (authorization, members) = begin();
    let state = &members["state"];
    let other = "0".repeat(64);
    for (pasted, expected) in [
        (
            format!("{REDIRECT_URI}?code=a&state={other}#_"),
            AuthorizationError::AnotherState,
        ),
        (
            format!("{REDIRECT_URI}?code=a#_"),
            AuthorizationError::AnotherState,
        ),
        (
            format!("{REDIRECT_URI}?code=a&state={state}&state={other}"),
            AuthorizationError::AnotherState,
        ),
        (
            format!("{REDIRECT_URI}?error=access_denied&error_reason=user_denied&state={state}"),
            AuthorizationError::Denied,
        ),
        (
            format!("{REDIRECT_URI}?state={state}"),
            AuthorizationError::NoCode,
        ),
        (
            format!("{REDIRECT_URI}?code=&state={state}"),
            AuthorizationError::NoCode,
        ),
        (
            format!("https://evil.example.org/connected?code=a&state={state}"),
            AuthorizationError::AnotherAddress,
        ),
        (
            format!("https://threads.example.org/other?code=a&state={state}"),
            AuthorizationError::AnotherAddress,
        ),
        (
            "AQB-only-the-code".to_owned(),
            AuthorizationError::AnotherAddress,
        ),
    ] {
        assert_eq!(code(&authorization, &pasted), Err(expected), "{pasted}");
    }
}

fn cipher(digits: &str) -> CredentialCipher {
    CredentialCipher::from_hex(&SecretString::from(digits.repeat(32))).expect("a key")
}

#[test]
fn a_token_opens_only_with_its_key_and_for_its_account() {
    let account = Uuid::now_v7();
    let token = SecretString::from("FAKE-TOKEN");
    let sealed = cipher("5a").seal(account, &token).expect("an envelope");
    let opened = cipher("5A").open(account, &sealed).expect("the token");
    assert_eq!(opened.expose_secret(), "FAKE-TOKEN");
    assert_ne!(
        sealed,
        cipher("5a").seal(account, &token).expect("an envelope"),
        "each envelope has its own nonce"
    );

    let mut damaged = sealed.clone();
    damaged.last_mut().map(|byte| *byte ^= 1).expect("a byte");
    for (key, account, envelope) in [
        ("5b", account, &sealed),
        ("5a", Uuid::now_v7(), &sealed),
        ("5a", account, &damaged),
        ("5a", account, &Vec::new()),
    ] {
        let refused = cipher(key).open(account, envelope).map(|_| ());
        assert_eq!(refused, Err(CredentialCipherError::Refused));
    }
}

#[test]
fn a_key_has_exactly_sixty_four_digits() {
    for wrong in [
        "",
        "5a",
        &"5a".repeat(33),
        &"zz".repeat(32),
        &format!("5{}", "a5".repeat(31)),
    ] {
        let refused = CredentialCipher::from_hex(&SecretString::from(wrong)).map(|_| ());
        assert_eq!(refused, Err(CredentialCipherError::InvalidKey), "{wrong}");
    }
}
