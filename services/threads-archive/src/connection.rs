//! The operator commands that connect a Threads account and end its connection.
//!
//! No route and no listener takes part: the operator opens the printed address in a browser and
//! pastes the address to which the browser was sent back. So no code, state or token is in an
//! argument, in the environment or in a log.

use std::io::{BufRead, Read as _, Write};
use std::path::Path;

use secrecy::{ExposeSecret as _, SecretString};
use uuid::Uuid;

use ratatoskr_threads_archive::credential_cipher::{CredentialCipher, CredentialCipherError};
use ratatoskr_threads_archive::oauth::{
    self, AccountStore, App, Authorization, AuthorizationError, ConnectionError,
};
use ratatoskr_threads_archive::threads_api::ThreadsApi;
use ratatoskr_threads_archive::{Database, ThreadsAppConfig};

/// The longest line that is read. Meta sends back an address of a few hundred characters.
const LINE_LIMIT: u64 = 16 * 1024;

/// Why a command did not do its work. No variant holds a secret or a part of the pasted address.
#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    /// The app is not configured.
    #[error("the RATATOSKR__THREADS_APP__ keys are not set")]
    NotConfigured,
    /// A secret file cannot be read or is empty.
    #[error("the file of {0} cannot be read or is empty")]
    SecretFile(&'static str),
    /// The token key is not usable.
    #[error(transparent)]
    Key(#[from] CredentialCipherError),
    /// The terminal failed, or its input ended.
    #[error("the address could not be read from the standard input")]
    Terminal(#[from] std::io::Error),
    /// The pasted address gives no code.
    #[error(transparent)]
    Authorization(#[from] AuthorizationError),
    /// The account was not connected.
    #[error(transparent)]
    Connection(#[from] ConnectionError),
    /// The database failed.
    #[error("the connection could not be changed")]
    Storage(#[from] sqlx::Error),
}

/// Reads the key that seals the stored tokens.
///
/// # Errors
///
/// [`CommandError`] when the key is not configured, not readable or not 64 hexadecimal digits.
pub fn token_cipher(app: &ThreadsAppConfig) -> Result<CredentialCipher, CommandError> {
    let path = app
        .token_key_path
        .as_deref()
        .ok_or(CommandError::NotConfigured)?;
    Ok(CredentialCipher::from_hex(&read_secret(
        path,
        "RATATOSKR__THREADS_APP__TOKEN_KEY_PATH",
    )?)?)
}

fn read_secret(path: &Path, key: &'static str) -> Result<SecretString, CommandError> {
    let content = std::fs::read_to_string(path).map_err(|_| CommandError::SecretFile(key))?;
    let secret = content.trim();
    if secret.is_empty() {
        return Err(CommandError::SecretFile(key));
    }
    Ok(SecretString::from(secret))
}

/// Connects a Threads account to `user`, or replaces the token of the connected one.
///
/// Everything that can be wrong here is checked before the address is printed, because the code
/// that the operator brings back works once.
///
/// # Errors
///
/// [`CommandError`]. Nothing is stored then.
pub async fn connect(
    database: &Database,
    app: &ThreadsAppConfig,
    api: &ThreadsApi,
    user: Uuid,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), CommandError> {
    let (Some(id), Some(redirect_uri), Some(secret_path)) =
        (&app.app_id, &app.redirect_uri, &app.app_secret_path)
    else {
        return Err(CommandError::NotConfigured);
    };
    let secret = read_secret(secret_path, "RATATOSKR__THREADS_APP__APP_SECRET_PATH")?;
    let accounts = AccountStore::new(database.clone(), token_cipher(app)?);
    let registered = App { id, redirect_uri };
    let authorization = Authorization::begin(registered)?;
    writeln!(
        output,
        "Open this address in a browser and allow the access:\n\n{}\n\n\
         Then paste the whole address to which the browser was sent back. The page itself may be \
         an error page.",
        authorization.address()?
    )?;
    output.flush()?;

    let mut line = String::new();
    input.by_ref().take(LINE_LIMIT).read_line(&mut line)?;
    let line = SecretString::from(line);
    if line.expose_secret().trim().is_empty() {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    let code = authorization.code(&line)?;
    let username = oauth::connect(api, &accounts, registered, &secret, user, &code).await?;
    writeln!(output, "\nConnected @{username}.")?;
    Ok(())
}

/// Ends the connection of `user` and deletes its token.
///
/// # Errors
///
/// [`CommandError`] when the database or the terminal fails.
pub async fn disconnect(
    database: &Database,
    user: Uuid,
    mut output: impl Write,
) -> Result<(), CommandError> {
    match oauth::disconnect(database, user).await? {
        Some(username) => writeln!(
            output,
            "Disconnected @{username} and deleted its token. The posts that were read stay.\n\
             Threads still lists the permission: remove the app in the settings of the account."
        )?,
        None => writeln!(output, "This user has no connected Threads account.")?,
    }
    Ok(())
}
