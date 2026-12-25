//! The client of the official Threads API: the token requests, the profile of the account and the
//! listing of its own posts.
//!
//! Meta documents the token as a query parameter, so a request address holds a secret. No error of
//! this module therefore carries an address, a header or a text of the provider: only a class and
//! the numeric code of the answer.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::Url;
use reqwest::redirect::Policy;
use secrecy::{ExposeSecret as _, SecretString};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::permalink::{CanonicalizedUrl, Permalink};

/// The only host that receives a code, the app secret or a token.
const OFFICIAL_BASE: &str = "https://graph.threads.com/";

/// Posts of one page. It is the maximum that Meta documents for `limit`.
pub const PAGE_SIZE: u8 = 100;

/// The fields that a listing asks for.
const POST_FIELDS: &str = "id,media_type,permalink,username,text,timestamp,shortcode,is_quote_post";

/// The largest answer that is read. A page has at most 100 posts, and no media is in it.
const ANSWER_LIMIT: usize = 4 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Meta accepts no `since` before this time.
const EARLIEST_SINCE: i64 = 1_688_540_400;

/// The longest life of a token that is believed: Meta gives 60 days.
const LONGEST_TOKEN_LIFE: u64 = 366 * 24 * 60 * 60;

/// Why the official API gave no usable answer. No variant holds a part of the request or a text of
/// the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    /// Meta does not accept the token or the permission any more. Only a new grant helps.
    #[error("Threads refused the token or its permission (code {code})")]
    Refused {
        /// The error code of the answer, or its HTTP status without one.
        code: i64,
    },
    /// Too many calls.
    #[error("Threads limits the number of calls (code {code})")]
    Throttled {
        /// The error code of the answer, or its HTTP status without one.
        code: i64,
    },
    /// Another refusal of the request.
    #[error("Threads rejected the request (code {code})")]
    Rejected {
        /// The error code of the answer, or its HTTP status without one.
        code: i64,
    },
    /// No complete answer arrived, or the provider has a fault of its own.
    #[error("Threads cannot be reached or has a fault")]
    Unavailable,
    /// The answer does not have the documented shape.
    #[error("Threads gave an answer that does not have the documented shape")]
    Malformed,
    /// The client could not be built.
    #[error("the client of the Threads API could not be built")]
    Client,
}

impl ApiError {
    /// A closed name for a log and a metric.
    #[must_use]
    pub const fn class(self) -> &'static str {
        match self {
            Self::Refused { .. } => "refused",
            Self::Throttled { .. } => "throttled",
            Self::Rejected { .. } => "rejected",
            Self::Unavailable => "unavailable",
            Self::Malformed => "malformed",
            Self::Client => "client",
        }
    }
}

/// A token of 60 days, and how long it lives from now.
#[derive(Debug)]
pub struct LongLivedToken {
    /// The token.
    pub token: SecretString,
    /// Its remaining life.
    pub expires_in: Duration,
}

/// Who the token belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Profile {
    /// The identity of the account for this app.
    pub id: String,
    /// The name of the account now. It can change.
    pub username: String,
}

/// One own post as the official API gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnPost {
    /// The code in the permalink. Captures and exports use it as the identity of a post too.
    pub code: String,
    /// The canonical permalink.
    pub permalink: Permalink,
    /// Whether the post quotes another one.
    pub quote: bool,
    /// The text, or none for a post of media alone.
    pub text: Option<String>,
    /// When the post was published.
    pub published_at: DateTime<Utc>,
}

/// One page of a listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostsPage {
    /// The own posts. A repost is not one: it is the post of someone else.
    pub posts: Vec<OwnPost>,
    /// How many items could not be read. The stored answer still has them.
    pub unreadable: usize,
    /// Where the next page starts, or none after the last one.
    pub next: Option<String>,
}

/// The client of the official API.
#[derive(Debug, Clone)]
pub struct ThreadsApi {
    client: reqwest::Client,
    base: Url,
}

impl ThreadsApi {
    /// The client of `graph.threads.com`.
    ///
    /// # Errors
    ///
    /// [`ApiError::Client`] when the TLS configuration cannot be built.
    pub fn official() -> Result<Self, ApiError> {
        Self::with_base(OFFICIAL_BASE)
    }

    /// A client of a local fake of the provider.
    ///
    /// # Errors
    ///
    /// [`ApiError::Client`] unless `base` is a plain-HTTP address of `127.0.0.1`.
    #[cfg(feature = "test-support")]
    pub fn for_loopback_test(base: &str) -> Result<Self, ApiError> {
        if !base.starts_with("http://127.0.0.1:") {
            return Err(ApiError::Client);
        }
        Self::with_base(base)
    }

    fn with_base(base: &str) -> Result<Self, ApiError> {
        Ok(Self {
            client: build_client().ok_or(ApiError::Client)?,
            base: Url::parse(base).map_err(|_| ApiError::Client)?,
        })
    }

    /// Exchanges the code of an authorization for a token of one hour. A code works once.
    ///
    /// # Errors
    ///
    /// [`ApiError`] when the provider refuses or does not answer.
    pub async fn exchange_code(
        &self,
        app_id: &str,
        app_secret: &SecretString,
        redirect_uri: &str,
        code: &SecretString,
    ) -> Result<SecretString, ApiError> {
        #[derive(Deserialize)]
        struct Answer {
            access_token: SecretString,
        }
        let form = [
            ("client_id", app_id),
            ("client_secret", app_secret.expose_secret()),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect_uri),
            ("code", code.expose_secret()),
        ];
        let request = self
            .client
            .post(self.url("oauth/access_token")?)
            .form(&form);
        let answer: Answer = parse(&send(request).await?)?;
        Ok(answer.access_token)
    }

    /// Exchanges a token of one hour for one of 60 days.
    ///
    /// # Errors
    ///
    /// [`ApiError`] when the provider refuses or does not answer.
    pub async fn exchange_for_long_lived(
        &self,
        app_secret: &SecretString,
        token: &SecretString,
    ) -> Result<LongLivedToken, ApiError> {
        self.long_lived(
            "access_token",
            &[
                ("grant_type", "th_exchange_token"),
                ("client_secret", app_secret.expose_secret()),
                ("access_token", token.expose_secret()),
            ],
        )
        .await
    }

    /// Gives a token of 60 days another 60 days. It must be at least 24 hours old and not expired.
    ///
    /// # Errors
    ///
    /// [`ApiError`] when the provider refuses or does not answer.
    pub async fn refresh(&self, token: &SecretString) -> Result<LongLivedToken, ApiError> {
        self.long_lived(
            "refresh_access_token",
            &[
                ("grant_type", "th_refresh_token"),
                ("access_token", token.expose_secret()),
            ],
        )
        .await
    }

    async fn long_lived(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<LongLivedToken, ApiError> {
        #[derive(Deserialize)]
        struct Answer {
            access_token: SecretString,
            expires_in: u64,
        }
        let answer: Answer = parse(&self.get(path, query).await?)?;
        if answer.expires_in == 0 || answer.expires_in > LONGEST_TOKEN_LIFE {
            return Err(ApiError::Malformed);
        }
        Ok(LongLivedToken {
            token: answer.access_token,
            expires_in: Duration::from_secs(answer.expires_in),
        })
    }

    /// Asks who the token belongs to.
    ///
    /// # Errors
    ///
    /// [`ApiError`] when the provider refuses or does not answer.
    pub async fn profile(&self, token: &SecretString) -> Result<Profile, ApiError> {
        let query = [
            ("fields", "id,username"),
            ("access_token", token.expose_secret()),
        ];
        let profile: Profile = parse(&self.get("v1.0/me", &query).await?)?;
        if profile.id.is_empty() || profile.username.is_empty() {
            return Err(ApiError::Malformed);
        }
        Ok(profile)
    }

    /// Reads one page of the own posts as the bytes of the answer, so that they can be stored before
    /// [`parse_page`] reads them. `since` leaves out what was published earlier, and `after` is the
    /// place where the page before ended.
    ///
    /// # Errors
    ///
    /// [`ApiError`] when the provider refuses or does not answer.
    pub async fn own_posts(
        &self,
        token: &SecretString,
        since: Option<DateTime<Utc>>,
        after: Option<&str>,
    ) -> Result<Vec<u8>, ApiError> {
        let limit = PAGE_SIZE.to_string();
        let since = since.map(|since| since.timestamp().max(EARLIEST_SINCE).to_string());
        let mut query = vec![
            ("fields", POST_FIELDS),
            ("limit", limit.as_str()),
            ("access_token", token.expose_secret()),
        ];
        query.extend(since.as_deref().map(|since| ("since", since)));
        query.extend(after.map(|after| ("after", after)));
        self.get("v1.0/me/threads", &query).await
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, ApiError> {
        send(self.client.get(self.url(path)?).query(query)).await
    }

    fn url(&self, path: &str) -> Result<Url, ApiError> {
        self.base.join(path).map_err(|_| ApiError::Client)
    }
}

/// Builds the one client shape: no redirects, so that a token never goes to another address, and
/// bounded times.
///
/// reqwest is built with `rustls-no-provider` and panics without a TLS configuration, so the client
/// gets a complete one: the `aws-lc-rs` provider and the compiled-in `webpki-roots` trust anchors.
/// TLS options set on the builder have no effect on a configuration that it did not build.
fn build_client() -> Option<reqwest::Client> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    // This workspace enables HTTP/1 only, so the client offers only HTTP/1.1.
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    #[expect(
        clippy::disallowed_methods,
        reason = "the one sanctioned construction site; it supplies the TLS configuration"
    )]
    let builder = reqwest::Client::builder();
    builder
        .tls_backend_preconfigured(tls)
        .redirect(Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .ok()
}

/// Sends a request and reads a bounded answer. The error of reqwest holds the address and so a
/// secret, so it is dropped here.
async fn send(request: reqwest::RequestBuilder) -> Result<Vec<u8>, ApiError> {
    let mut response = request.send().await.map_err(|_| ApiError::Unavailable)?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ApiError::Unavailable)? {
        if body.len().saturating_add(chunk.len()) > ANSWER_LIMIT {
            return Err(ApiError::Malformed);
        }
        body.extend_from_slice(&chunk);
    }
    if (200..300).contains(&status) {
        Ok(body)
    } else {
        Err(refusal(status, &body))
    }
}

/// Sorts a refusal by the error code of the Graph API. The token requests answer with a flat object
/// whose `code` is the HTTP status, and those say nothing about a stored token.
fn refusal(status: u16, body: &[u8]) -> ApiError {
    #[derive(Deserialize)]
    struct Answer {
        error: GraphError,
    }
    #[derive(Deserialize)]
    struct GraphError {
        code: i64,
    }
    let graph = serde_json::from_slice::<Answer>(body).ok();
    let code = graph.map(|answer| answer.error.code);
    match (code, status) {
        // An invalid token or session, and a permission that was not given or was taken back.
        (Some(code @ (10 | 102 | 190 | 200..=299)), _) => ApiError::Refused { code },
        (Some(code @ (4 | 17 | 32 | 341 | 613)), _) => ApiError::Throttled { code },
        (Some(1 | 2), _) | (_, 500..) => ApiError::Unavailable,
        (None, 401) => ApiError::Refused { code: 401 },
        (code, 429) => ApiError::Throttled {
            code: code.unwrap_or(429),
        },
        (code, status) => ApiError::Rejected {
            code: code.unwrap_or(i64::from(status)),
        },
    }
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|_| ApiError::Malformed)
}

/// Reads the answer of [`ThreadsApi::own_posts`]. An item without the documented fields is counted
/// and left out, so that one odd post does not hide the others.
///
/// # Errors
///
/// [`ApiError::Malformed`] when the answer is no list.
pub fn parse_page(body: &[u8]) -> Result<PostsPage, ApiError> {
    #[derive(Deserialize)]
    struct Answer {
        data: Vec<serde_json::Value>,
        paging: Option<Paging>,
    }
    #[derive(Deserialize)]
    struct Paging {
        cursors: Option<Cursors>,
    }
    #[derive(Deserialize)]
    struct Cursors {
        after: Option<String>,
    }
    let answer: Answer = parse(body)?;
    let next = answer
        .paging
        .and_then(|paging| paging.cursors)
        .and_then(|cursors| cursors.after)
        // A cursor after an empty page leads nowhere.
        .filter(|after| !after.is_empty() && !answer.data.is_empty());
    let mut page = PostsPage {
        posts: Vec::with_capacity(answer.data.len()),
        unreadable: 0,
        next,
    };
    for item in answer.data {
        match read_item(item) {
            Item::Own(post) => page.posts.push(post),
            Item::Repost => {}
            Item::Unreadable => page.unreadable += 1,
        }
    }
    Ok(page)
}

enum Item {
    Own(OwnPost),
    Repost,
    Unreadable,
}

fn read_item(item: serde_json::Value) -> Item {
    #[derive(Deserialize)]
    struct Fields {
        media_type: Option<String>,
        permalink: Option<String>,
        username: Option<String>,
        text: Option<String>,
        timestamp: String,
        shortcode: String,
        is_quote_post: Option<bool>,
    }
    let Ok(fields) = serde_json::from_value::<Fields>(item) else {
        return Item::Unreadable;
    };
    if fields.media_type.as_deref() == Some("REPOST_FACADE") {
        return Item::Repost;
    }
    // Meta leaves out the permalink of a post with a copyright flag.
    let address = fields.permalink.or_else(|| {
        let username = fields.username?;
        Some(format!(
            "https://www.threads.net/@{username}/post/{}",
            fields.shortcode
        ))
    });
    let permalink = address
        .and_then(|address| CanonicalizedUrl::try_from(address.as_str()).ok())
        .map(|address| address.permalink().clone())
        .filter(|permalink| permalink.as_str().rsplit('/').next() == Some(&fields.shortcode));
    let published_at = DateTime::parse_from_str(&fields.timestamp, "%Y-%m-%dT%H:%M:%S%z");
    let (Some(permalink), Ok(published_at)) = (permalink, published_at) else {
        return Item::Unreadable;
    };
    Item::Own(OwnPost {
        code: fields.shortcode,
        permalink,
        quote: fields.is_quote_post == Some(true),
        text: fields.text.filter(|text| !text.trim().is_empty()),
        published_at: published_at.to_utc(),
    })
}
