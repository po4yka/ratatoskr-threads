//! The encryption of the stored provider token.
//!
//! An envelope is a format marker, a fresh nonce and the AES-256-GCM ciphertext. The account is part
//! of the authenticated data, so an envelope that is moved to another account does not open.

use aes_gcm::aead::{Aead as _, Payload};
use aes_gcm::{Aes256Gcm, KeyInit as _, Nonce};
use secrecy::{ExposeSecret as _, SecretBox, SecretString};
use uuid::Uuid;

/// The format of an envelope: a letter for this service and the version.
const FORMAT_MARKER: [u8; 2] = [b't', 1];
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
const LABEL: &[u8] = b"ratatoskr/threads/official-credential/v1";

/// Why a token was not sealed or not opened. No variant holds a part of the token or the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CredentialCipherError {
    /// The key is not 64 hexadecimal digits.
    #[error("the token key must be 64 hexadecimal digits")]
    InvalidKey,
    /// The random source of the operating system failed.
    #[error("no nonce could be generated")]
    Randomness,
    /// The envelope is damaged, has another format, or belongs to another key or account.
    #[error("the stored token does not open with this key")]
    Refused,
}

/// The cipher of the stored tokens.
pub struct CredentialCipher {
    key: SecretBox<[u8; KEY_LEN]>,
}

impl std::fmt::Debug for CredentialCipher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("CredentialCipher([REDACTED])")
    }
}

impl CredentialCipher {
    /// Reads the key from the content of its file: 64 hexadecimal digits, as `openssl rand -hex 32`
    /// prints them.
    ///
    /// # Errors
    ///
    /// [`CredentialCipherError::InvalidKey`] for any other content.
    pub fn from_hex(content: &SecretString) -> Result<Self, CredentialCipherError> {
        let digits = content.expose_secret().trim().as_bytes();
        let (pairs, rest) = digits.as_chunks::<2>();
        if pairs.len() != KEY_LEN || !rest.is_empty() {
            return Err(CredentialCipherError::InvalidKey);
        }
        let mut key = Box::new([0_u8; KEY_LEN]);
        for (byte, [high, low]) in key.iter_mut().zip(pairs) {
            *byte = (digit(*high)? << 4) | digit(*low)?;
        }
        Ok(Self {
            key: SecretBox::new(key),
        })
    }

    /// Encrypts the token of `account_id`.
    ///
    /// # Errors
    ///
    /// [`CredentialCipherError`] when no nonce can be made or the encryption is refused.
    pub fn seal(
        &self,
        account_id: Uuid,
        token: &SecretString,
    ) -> Result<Vec<u8>, CredentialCipherError> {
        let mut nonce = [0_u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| CredentialCipherError::Randomness)?;
        let ciphertext = self
            .cipher()?
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: token.expose_secret().as_bytes(),
                    aad: &associated_data(account_id),
                },
            )
            .map_err(|_| CredentialCipherError::Refused)?;
        Ok([FORMAT_MARKER.as_slice(), &nonce, &ciphertext].concat())
    }

    /// Decrypts the token of `account_id`.
    ///
    /// # Errors
    ///
    /// [`CredentialCipherError::Refused`] when the envelope is not one that this key made for this
    /// account.
    pub fn open(
        &self,
        account_id: Uuid,
        envelope: &[u8],
    ) -> Result<SecretString, CredentialCipherError> {
        let refused = CredentialCipherError::Refused;
        let sealed = envelope.strip_prefix(&FORMAT_MARKER).ok_or(refused)?;
        let (nonce, ciphertext) = sealed.split_first_chunk::<NONCE_LEN>().ok_or(refused)?;
        let plaintext = self
            .cipher()?
            .decrypt(
                &Nonce::from(*nonce),
                Payload {
                    msg: ciphertext,
                    aad: &associated_data(account_id),
                },
            )
            .map_err(|_| refused)?;
        String::from_utf8(plaintext)
            .map(SecretString::from)
            .map_err(|_| refused)
    }

    fn cipher(&self) -> Result<Aes256Gcm, CredentialCipherError> {
        Aes256Gcm::new_from_slice(self.key.expose_secret())
            .map_err(|_| CredentialCipherError::InvalidKey)
    }
}

fn digit(character: u8) -> Result<u8, CredentialCipherError> {
    char::from(character)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
        .ok_or(CredentialCipherError::InvalidKey)
}

fn associated_data(account_id: Uuid) -> Vec<u8> {
    [LABEL, account_id.as_bytes()].concat()
}
