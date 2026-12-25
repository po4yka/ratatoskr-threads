//! A local fake of the official Threads API. It answers as the documentation of Meta describes, and
//! it refuses a request that the documentation does not allow. Every name, token and post in it is
//! synthetic.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reqwest::Url;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use crate::threads_api::{ApiError, ThreadsApi};

/// The identifier of the app that the fake knows.
pub const APP_ID: &str = "1234567890";
/// The secret of the app that the fake knows.
pub const APP_SECRET: &str = "FAKE-APP-SECRET";
/// The registered redirect address.
pub const REDIRECT_URI: &str = "https://threads.example.org/connected";
/// The code that a granted authorization brings.
pub const CODE: &str = "FAKE-CODE";
/// The path of the listing.
pub const LISTING: &str = "/v1.0/me/threads";
/// The path of the refresh.
pub const REFRESH: &str = "/refresh_access_token";

/// One request that arrived.
#[derive(Debug, Clone)]
pub struct Request {
    /// The path without the query.
    pub path: String,
    /// The members of the query, or of the form of a `POST`.
    pub members: BTreeMap<String, String>,
}

#[derive(Debug)]
struct State {
    account: String,
    username: String,
    posts: Vec<Value>,
    page: usize,
    token: String,
    tokens_given: u32,
    failures: BTreeMap<String, (u16, Value)>,
    requests: Vec<Request>,
}

/// The fake. Its server stops with the runtime of the test.
#[derive(Debug, Clone)]
pub struct ThreadsFake {
    base: String,
    state: Arc<Mutex<State>>,
    gate: Arc<Semaphore>,
}

impl ThreadsFake {
    /// Starts the fake on a free port of `127.0.0.1`.
    ///
    /// # Errors
    ///
    /// `std::io::Error` when no port can be bound.
    pub async fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let fake = Self {
            base: format!("http://127.0.0.1:{}/", listener.local_addr()?.port()),
            state: Arc::new(Mutex::new(State {
                account: "17841400000000001".to_owned(),
                username: "author".to_owned(),
                posts: Vec::new(),
                page: 100,
                token: String::new(),
                tokens_given: 0,
                failures: BTreeMap::new(),
                requests: Vec::new(),
            })),
            gate: Arc::new(Semaphore::new(1)),
        };
        let server = fake.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move { server.answer(stream).await });
            }
        });
        Ok(fake)
    }

    /// A client of this fake.
    ///
    /// # Errors
    ///
    /// [`ApiError::Client`] when the client cannot be built.
    pub fn client(&self) -> Result<ThreadsApi, ApiError> {
        ThreadsApi::for_loopback_test(&self.base)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets another account answer the next authorization.
    pub fn switch_account(&self, account: &str, username: &str) {
        let mut state = self.state();
        account.clone_into(&mut state.account);
        username.clone_into(&mut state.username);
    }

    /// Replaces the posts of the account. The fake lists them in this order.
    pub fn set_posts(&self, posts: Vec<Value>) {
        self.state().posts = posts;
    }

    /// Makes a page at most `size` posts long.
    pub fn set_page(&self, size: usize) {
        self.state().page = size;
    }

    /// Answers every request to `path` with this status and body until [`Self::heal`].
    pub fn fail(&self, path: &str, status: u16, body: Value) {
        self.state()
            .failures
            .insert(path.to_owned(), (status, body));
    }

    /// Answers every request to `path` with an error of the Graph API.
    pub fn refuse(&self, path: &str, status: u16, code: i64) {
        self.fail(
            path,
            status,
            json!({"error": {"message": "SECRET PROVIDER MESSAGE", "type": "OAuthException",
                "code": code, "fbtrace_id": "Fake"}}),
        );
    }

    /// Ends every failure.
    pub fn heal(&self) {
        self.state().failures.clear();
    }

    /// Holds every answer back until the guard is dropped.
    ///
    /// # Panics
    ///
    /// Never: the semaphore is not closed.
    pub async fn hold(&self) -> tokio::sync::OwnedSemaphorePermit {
        match Arc::clone(&self.gate).acquire_owned().await {
            Ok(permit) => permit,
            Err(closed) => unreachable!("the gate is never closed: {closed}"),
        }
    }

    /// The requests to `path`, oldest first.
    #[must_use]
    pub fn requests(&self, path: &str) -> Vec<Request> {
        let state = self.state();
        let found = state.requests.iter().filter(|request| request.path == path);
        found.cloned().collect()
    }

    /// The token that the fake accepts now.
    #[must_use]
    pub fn token(&self) -> String {
        self.state().token.clone()
    }

    async fn answer(&self, mut stream: TcpStream) {
        let Some(request) = read_request(&mut stream).await else {
            return;
        };
        self.state().requests.push(request.clone());
        let _open = self.gate.acquire().await;
        let (status, body) = respond(&mut self.state(), &request);
        let body = body.to_string();
        let answer = format!(
            "HTTP/1.1 {status} Fake\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(answer.as_bytes()).await;
        let _ = stream.shutdown().await;
    }
}

/// A post of text as the listing gives it. `published` has the form `2026-08-17T06:30:00`.
#[must_use]
pub fn text_post(code: &str, published: &str, text: &str) -> Value {
    json!({
        "id": format!("1800{code}"),
        "media_type": "TEXT_POST",
        "permalink": format!("https://www.threads.com/@author/post/{code}"),
        "username": "author",
        "text": text,
        "timestamp": format!("{published}+0000"),
        "shortcode": code,
        "is_quote_post": false,
    })
}

async fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut received = Vec::new();
    let (head, length, body_start) = loop {
        let mut chunk = [0_u8; 4096];
        let read = stream.read(&mut chunk).await.ok()?;
        received.extend_from_slice(chunk.get(..read).filter(|part| !part.is_empty())?);
        let text = String::from_utf8_lossy(&received).into_owned();
        if let Some((head, _)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (head.to_owned(), length, head.len() + 4);
        }
    };
    while received.len() < body_start + length {
        let mut chunk = [0_u8; 4096];
        let read = stream.read(&mut chunk).await.ok()?;
        received.extend_from_slice(chunk.get(..read).filter(|part| !part.is_empty())?);
    }
    let mut line = head.lines().next()?.split(' ');
    let post = line.next()? == "POST";
    let mut url = Url::parse("http://127.0.0.1/")
        .ok()?
        .join(line.next()?)
        .ok()?;
    if post {
        let form = String::from_utf8_lossy(received.get(body_start..)?).into_owned();
        url.set_query(Some(&form));
    }
    Some(Request {
        path: url.path().to_owned(),
        members: url.query_pairs().into_owned().collect(),
    })
}

fn respond(state: &mut State, request: &Request) -> (u16, Value) {
    if let Some(failure) = state.failures.get(&request.path) {
        return failure.clone();
    }
    let member = |name: &str| request.members.get(name).map_or("", String::as_str);
    let refused = (
        400,
        json!({"error": {"message": "SECRET PROVIDER MESSAGE", "code": 190}}),
    );
    let known = !state.token.is_empty() && member("access_token") == state.token;
    match request.path.as_str() {
        "/oauth/access_token"
            if member("client_id") == APP_ID
                && member("client_secret") == APP_SECRET
                && member("grant_type") == "authorization_code"
                && member("redirect_uri") == REDIRECT_URI
                && member("code") == CODE =>
        {
            (
                200,
                json!({"access_token": "FAKE-SHORT-TOKEN", "token_type": "bearer",
                    "user_id": 17_841_400_000_000_001_u64}),
            )
        }
        "/access_token"
            if member("grant_type") == "th_exchange_token"
                && member("client_secret") == APP_SECRET
                && member("access_token") == "FAKE-SHORT-TOKEN" =>
        {
            (200, next_token(state))
        }
        REFRESH if member("grant_type") == "th_refresh_token" && known => (200, next_token(state)),
        "/v1.0/me" if known => (
            200,
            json!({"id": state.account, "username": state.username}),
        ),
        LISTING if known => (200, listing(state, request)),
        _ => refused,
    }
}

fn next_token(state: &mut State) -> Value {
    state.tokens_given += 1;
    state.token = format!("FAKE-LONG-TOKEN-{}", state.tokens_given);
    json!({"access_token": state.token, "token_type": "bearer", "expires_in": 5_183_944})
}

fn listing(state: &State, request: &Request) -> Value {
    let number = |name: &str| {
        let member = request.members.get(name);
        member.and_then(|value| value.parse::<i64>().ok())
    };
    let since = number("since").unwrap_or(0);
    let start = number("after").and_then(|after| usize::try_from(after).ok());
    let start = start.unwrap_or(0);
    let limit = number("limit").and_then(|limit| usize::try_from(limit).ok());
    let page = state.page.min(limit.unwrap_or(25)).min(100);
    let posts = state
        .posts
        .iter()
        .filter(|post| {
            let time = post["timestamp"].as_str().unwrap_or_default();
            chrono::DateTime::parse_from_str(time, "%Y-%m-%dT%H:%M:%S%z")
                .map_or(true, |time| time.timestamp() >= since)
        })
        .skip(start)
        .take(page)
        .cloned()
        .collect::<Vec<_>>();
    if posts.is_empty() {
        return json!({"data": []});
    }
    let end = (start + posts.len()).to_string();
    json!({"data": posts, "paging": {"cursors": {"before": start.to_string(), "after": end}}})
}
