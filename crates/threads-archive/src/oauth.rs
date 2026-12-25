//! The connection of a Threads account: the authorization that an operator opens in a browser, and
//! the stored grant.

use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::Url;
use secrecy::{ExposeSecret as _, SecretString};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::Database;
use crate::credential_cipher::{CredentialCipher, CredentialCipherError};
use crate::notifications;
use crate::threads_api::{ApiError, LongLivedToken, Profile, ThreadsApi};

/// Where the user grants the permission.
const AUTHORIZATION_ADDRESS: &str = "https://threads.com/oauth/authorize";

/// The only permission that is asked for. It lets the service read the own posts and nothing else.
pub const SCOPE: &str = "threads_basic";

/// How long before the end of a token its refresh starts: half of its 60 days.
const REFRESH_BEFORE_END: Duration = Duration::from_hours(30 * 24);

/// The wait after a refresh that got no answer. In 30 days it is tried about 120 times.
const REFRESH_RETRY: Duration = Duration::from_hours(6);

/// Meta refreshes only a token that is at least 24 hours old.
const YOUNGEST_REFRESH: Duration = Duration::from_hours(24);

/// The registered app that asks for the permission.
#[derive(Debug, Clone, Copy)]
pub struct App<'a> {
    /// The identifier of the app.
    pub id: &'a str,
    /// The registered address to which the browser is sent back.
    pub redirect_uri: &'a str,
}

/// One authorization that waits for its answer. Its state lives in this process alone.
pub struct Authorization<'a> {
    app: App<'a>,
    state: SecretString,
}

impl std::fmt::Debug for Authorization<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Authorization")
            .field("app", &self.app)
            .field("state", &"[REDACTED]")
            .finish()
    }
}

/// Why the pasted address gives no code. No variant holds a part of the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthorizationError {
    /// The random source of the operating system failed.
    #[error("no state could be generated")]
    Randomness,
    /// The configured redirect address is no address.
    #[error("the configured redirect address is not valid")]
    RedirectAddress,
    /// The text is not the redirect address of this app.
    #[error("the pasted text is not the registered redirect address")]
    AnotherAddress,
    /// The state belongs to another authorization.
    #[error("the pasted address belongs to another authorization; start again")]
    AnotherState,
    /// The user did not grant the permission.
    #[error("the permission was not granted")]
    Denied,
    /// The address has no code.
    #[error("the pasted address has no code")]
    NoCode,
}

impl<'a> Authorization<'a> {
    /// Starts an authorization with a fresh state.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError::Randomness`] when the operating system gives no random bytes.
    pub fn begin(app: App<'a>) -> Result<Self, AuthorizationError> {
        let mut state = [0_u8; 32];
        getrandom::fill(&mut state).map_err(|_| AuthorizationError::Randomness)?;
        Ok(Self {
            app,
            state: SecretString::from(state.iter().fold(String::new(), |mut text, byte| {
                use std::fmt::Write as _;
                let _ = write!(text, "{byte:02x}");
                text
            })),
        })
    }

    /// The address that the operator opens.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError::RedirectAddress`] never happens for the fixed address of Threads.
    pub fn address(&self) -> Result<String, AuthorizationError> {
        Url::parse_with_params(
            AUTHORIZATION_ADDRESS,
            [
                ("client_id", self.app.id),
                ("redirect_uri", self.app.redirect_uri),
                ("scope", SCOPE),
                ("response_type", "code"),
                ("state", self.state.expose_secret()),
            ],
        )
        .map(String::from)
        .map_err(|_| AuthorizationError::RedirectAddress)
    }

    /// Takes the code out of the address to which the browser was sent back. Meta appends `#_` to
    /// it, which is a fragment and so no part of the code.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError`] when the address is another one, has another state or has no code.
    pub fn code(&self, pasted: &SecretString) -> Result<SecretString, AuthorizationError> {
        let registered =
            Url::parse(self.app.redirect_uri).map_err(|_| AuthorizationError::RedirectAddress)?;
        let pasted = Url::parse(pasted.expose_secret().trim())
            .map_err(|_| AuthorizationError::AnotherAddress)?;
        if pasted.origin() != registered.origin() || pasted.path() != registered.path() {
            return Err(AuthorizationError::AnotherAddress);
        }
        let only = |name: &str| {
            let mut values = pasted
                .query_pairs()
                .filter(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned());
            values.next().filter(|_| values.next().is_none())
        };
        if only("state").as_deref() != Some(self.state.expose_secret()) {
            return Err(AuthorizationError::AnotherState);
        }
        if only("error").is_some() {
            return Err(AuthorizationError::Denied);
        }
        only("code")
            .filter(|code| !code.is_empty())
            .map(SecretString::from)
            .ok_or(AuthorizationError::NoCode)
    }
}

/// Why an account was not connected or its grant not changed.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionError {
    /// The provider refused or did not answer.
    #[error(transparent)]
    Provider(#[from] ApiError),
    /// The token could not be sealed.
    #[error(transparent)]
    Cipher(#[from] CredentialCipherError),
    /// The database failed.
    #[error("the connection could not be stored")]
    Storage(#[from] sqlx::Error),
    /// The user has a connection to another Threads account.
    #[error("this user is connected to another Threads account; disconnect that one first")]
    AnotherAccount,
    /// Another user connected this Threads account.
    #[error("this Threads account belongs to another user of Ratatoskr")]
    AnotherUser,
}

/// Exchanges the code twice, asks who the account is, and stores the connection of `user`. An
/// earlier token of the same account is replaced. Returns the user name of the account.
///
/// # Errors
///
/// [`ConnectionError`]. Nothing is stored then, and the code cannot be used again.
pub async fn connect(
    api: &ThreadsApi,
    accounts: &AccountStore,
    app: App<'_>,
    app_secret: &SecretString,
    user: Uuid,
    code: &SecretString,
) -> Result<String, ConnectionError> {
    let short = api
        .exchange_code(app.id, app_secret, app.redirect_uri, code)
        .await?;
    let token = api.exchange_for_long_lived(app_secret, &short).await?;
    let profile = api.profile(&token.token).await?;
    accounts.connect(user, &profile, &token).await?;
    Ok(profile.username)
}

/// The grant of one connected account.
#[derive(Debug)]
pub(crate) struct Grant {
    pub(crate) account_id: Uuid,
    pub(crate) credential_id: Uuid,
    pub(crate) token: SecretString,
    pub(crate) refresh_due: bool,
}

/// What the store holds for an account that should have a grant.
#[derive(Debug)]
pub(crate) enum StoredGrant {
    /// A token that can be used.
    Usable(Grant),
    /// A token that expired or does not open with the key.
    Unusable {
        /// The row of the token.
        credential_id: Uuid,
    },
    /// The account has no connection any more.
    None,
}

/// The connected accounts and their encrypted tokens.
#[derive(Debug)]
pub struct AccountStore {
    database: Database,
    cipher: CredentialCipher,
}

impl AccountStore {
    /// The accounts of `database`, whose tokens `cipher` seals.
    #[must_use]
    pub const fn new(database: Database, cipher: CredentialCipher) -> Self {
        Self { database, cipher }
    }

    /// Stores the connection of `user` to the account of `profile`, or replaces its token.
    ///
    /// # Errors
    ///
    /// [`ConnectionError`] when the account or the user has another connection, or the write fails.
    pub async fn connect(
        &self,
        user: Uuid,
        profile: &Profile,
        token: &LongLivedToken,
    ) -> Result<(), ConnectionError> {
        let mut transaction = self.database.pool().begin().await?;
        let known: Option<(Uuid, Uuid)> = sqlx::query_as(
            "select account_id, user_ref from threads_archive.accounts \
             where provider_account_id = $1 for update",
        )
        .bind(&profile.id)
        .fetch_optional(&mut *transaction)
        .await?;
        if known.is_some_and(|(_, owner)| owner != user) {
            return Err(ConnectionError::AnotherUser);
        }
        let account_id = known.map_or_else(Uuid::now_v7, |(account_id, _)| account_id);
        let another: bool = sqlx::query_scalar(
            "select exists (select 1 from threads_archive.accounts \
             where user_ref = $1 and account_id <> $2 and connection_status <> 'disconnected')",
        )
        .bind(user)
        .bind(account_id)
        .fetch_one(&mut *transaction)
        .await?;
        if another {
            return Err(ConnectionError::AnotherAccount);
        }
        sqlx::query(
            "insert into threads_archive.accounts \
             (account_id, user_ref, provider_account_id, username, connection_status, scopes, \
              connected_at) values ($1, $2, $3, $4, 'connected', $5, now()) \
             on conflict (account_id) do update set username = excluded.username, \
             connection_status = excluded.connection_status, scopes = excluded.scopes, \
             connected_at = excluded.connected_at, updated_at = now()",
        )
        .bind(account_id)
        .bind(user)
        .bind(&profile.id)
        .bind(&profile.username)
        .bind(SCOPE)
        .execute(&mut *transaction)
        .await?;
        delete_credential(&mut transaction, account_id).await?;
        self.insert_credential(&mut transaction, account_id, token)
            .await?;
        // A first run follows at once, and a listing goes on where the last complete one ended.
        sqlx::query(
            "insert into threads_archive.account_sync_checkpoints (account_id) values ($1) \
             on conflict (account_id) do update set next_run_at = now()",
        )
        .bind(account_id)
        .execute(&mut *transaction)
        .await?;
        audit(&mut transaction, account_id, "connected").await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Ends the connection of `user` and deletes its token. The posts stay in the library. Returns
    /// the user name of the account, or `None` when the user has no connection.
    ///
    /// # Errors
    ///
    /// `sqlx::Error` when the write fails.
    pub async fn disconnect(&self, user: Uuid) -> Result<Option<String>, sqlx::Error> {
        disconnect(&self.database, user).await
    }

    /// Opens the token of an account.
    pub(crate) async fn grant(&self, account_id: Uuid) -> Result<StoredGrant, sqlx::Error> {
        let row: Option<(Uuid, Vec<u8>, bool, bool)> = sqlx::query_as(
            "select credential_id, access_token_ciphertext, expires_at <= now(), \
                    refresh_after <= now() \
             from threads_archive.credentials join threads_archive.accounts using (account_id) \
             where account_id = $1 and connection_status = 'connected'",
        )
        .bind(account_id)
        .fetch_optional(self.database.pool())
        .await?;
        let Some((credential_id, envelope, expired, refresh_due)) = row else {
            return Ok(StoredGrant::None);
        };
        Ok(match self.cipher.open(account_id, &envelope) {
            Ok(token) if !expired => StoredGrant::Usable(Grant {
                account_id,
                credential_id,
                token,
                refresh_due,
            }),
            _ => StoredGrant::Unusable { credential_id },
        })
    }

    /// Replaces the token of `grant` by its refreshed one. A connection that changed in the meantime
    /// keeps its own token.
    pub(crate) async fn refreshed(
        &self,
        grant: &Grant,
        token: &LongLivedToken,
    ) -> Result<(), ConnectionError> {
        let mut transaction = self.database.pool().begin().await?;
        if !take_credential(&mut transaction, grant.account_id, grant.credential_id).await? {
            return Ok(());
        }
        self.insert_credential(&mut transaction, grant.account_id, token)
            .await?;
        audit(&mut transaction, grant.account_id, "refreshed").await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Plans the next try after a refresh that got no answer.
    pub(crate) async fn refresh_later(&self, grant: &Grant) -> Result<(), sqlx::Error> {
        sqlx::query(
            "update threads_archive.credentials \
             set refresh_after = now() + make_interval(secs => $2) where credential_id = $1",
        )
        .bind(grant.credential_id)
        .bind(REFRESH_RETRY.as_secs_f64())
        .execute(self.database.pool())
        .await?;
        Ok(())
    }

    /// Marks that the account needs a new grant, deletes the refused token and tells the user once.
    /// An answer about a token that was replaced in the meantime changes nothing.
    pub(crate) async fn needs_new_grant(
        &self,
        account_id: Uuid,
        credential_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        let mut transaction = self.database.pool().begin().await?;
        if !take_credential(&mut transaction, account_id, credential_id).await? {
            return Ok(());
        }
        let (owner, username): (Uuid, String) = sqlx::query_as(
            "update threads_archive.accounts \
             set connection_status = 'reauthorization_required', updated_at = now() \
             where account_id = $1 returning user_ref, username",
        )
        .bind(account_id)
        .fetch_one(&mut *transaction)
        .await?;
        audit(&mut transaction, account_id, "reauthorization_required").await?;
        notifications::connection_refused(&mut transaction, owner, &username).await?;
        transaction.commit().await
    }

    async fn insert_credential(
        &self,
        connection: &mut PgConnection,
        account_id: Uuid,
        token: &LongLivedToken,
    ) -> Result<(), ConnectionError> {
        let envelope = self.cipher.seal(account_id, &token.token)?;
        let now = Utc::now();
        let refresh_in = token
            .expires_in
            .saturating_sub(REFRESH_BEFORE_END)
            .max(YOUNGEST_REFRESH);
        sqlx::query(
            "insert into threads_archive.credentials \
             (credential_id, account_id, access_token_ciphertext, expires_at, refresh_after) \
             values ($1, $2, $3, $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(account_id)
        .bind(envelope)
        .bind(later(now, token.expires_in))
        .bind(later(now, refresh_in))
        .execute(connection)
        .await?;
        Ok(())
    }
}

/// Ends the connection of `user`, see [`AccountStore::disconnect`]. It needs no key.
///
/// # Errors
///
/// `sqlx::Error` when the write fails.
pub async fn disconnect(database: &Database, user: Uuid) -> Result<Option<String>, sqlx::Error> {
    let mut transaction = database.pool().begin().await?;
    let account: Option<(Uuid, String)> = sqlx::query_as(
        "update threads_archive.accounts \
         set connection_status = 'disconnected', scopes = '', updated_at = now() \
         where user_ref = $1 and connection_status <> 'disconnected' \
         returning account_id, username",
    )
    .bind(user)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some((account_id, username)) = account else {
        return Ok(None);
    };
    delete_credential(&mut transaction, account_id).await?;
    audit(&mut transaction, account_id, "disconnected").await?;
    transaction.commit().await?;
    Ok(Some(username))
}

fn later(now: DateTime<Utc>, wait: Duration) -> DateTime<Utc> {
    chrono::TimeDelta::from_std(wait)
        .ok()
        .and_then(|wait| now.checked_add_signed(wait))
        .unwrap_or(now)
}

/// Deletes the token that an answer was about, with the account locked. Returns whether it was
/// still the token of a connected account.
async fn take_credential(
    connection: &mut PgConnection,
    account_id: Uuid,
    credential_id: Uuid,
) -> Result<bool, sqlx::Error> {
    // The account first, in the order of every other writer, so that two of them cannot deadlock.
    sqlx::query("select 1 from threads_archive.accounts where account_id = $1 for update")
        .bind(account_id)
        .execute(&mut *connection)
        .await?;
    let deleted = sqlx::query("delete from threads_archive.credentials where credential_id = $1")
        .bind(credential_id)
        .execute(connection)
        .await?;
    Ok(deleted.rows_affected() > 0)
}

async fn delete_credential(
    connection: &mut PgConnection,
    account_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("delete from threads_archive.credentials where account_id = $1")
        .bind(account_id)
        .execute(connection)
        .await?;
    Ok(())
}

async fn audit(
    connection: &mut PgConnection,
    account_id: Uuid,
    event_kind: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "insert into threads_archive.credential_audit (audit_id, account_id, event_kind) \
         values ($1, $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(account_id)
    .bind(event_kind)
    .execute(connection)
    .await?;
    Ok(())
}
