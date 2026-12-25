//! The receipt on which Platform's Edge delivers a Data Export of the user.
//!
//! The answer comes when the bytes, their operation and the pending import are stored. A refusal
//! that leaves a part of the body in the connection would be lost on its way to Edge, so the rest
//! is read and thrown away first.

use std::io;
use std::pin::pin;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, EXPECT};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use futures_util::StreamExt as _;
use futures_util::stream;
use ratatoskr_social_contracts::data_export_receipt::{
    ARCHIVE_MEDIA_TYPE, CAPABILITIES_PATH, HEADER_ARCHIVE_BYTE_SIZE, HEADER_ARCHIVE_SHA256,
    HEADER_CORRELATION_ID, HEADER_OPERATION_ID, MAX_ARCHIVE_BYTES, RECEIPT_PATH,
    receipt_capability_document,
};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio_util::io::StreamReader;
use uuid::Uuid;

use crate::read_api::{Refusal, caller};
use ratatoskr_threads_archive::data_export::{DataExports, Delivery, ReceiveError};

/// How long the sender may be silent.
const SILENCE: Duration = Duration::from_mins(1);
/// How long the rest of a refused body is read.
const DISCARD: Duration = Duration::from_secs(30);
const MAX_CORRELATION_CHARACTERS: usize = 200;

/// The receipt and the capability that announces it. They exist only together.
pub(crate) fn router<S>(exports: DataExports) -> Router<S> {
    Router::new()
        .route(RECEIPT_PATH, post(receive))
        .route(CAPABILITIES_PATH, get(capabilities))
        .with_state(exports)
}

async fn capabilities() -> Json<serde_json::Value> {
    Json(receipt_capability_document("threads"))
}

async fn receive(State(exports): State<DataExports>, headers: HeaderMap, body: Body) -> Response {
    // The body is polled for the first time below, and only then does a client that waits for
    // `100 Continue` send it. After a refusal here such a client sends none.
    let delivery = delivery(&headers);
    let asks_first = headers
        .get(EXPECT)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"100-continue"));
    if let (Err(refusal), true) = (&delivery, asks_first) {
        return refusal.into_response();
    }
    let mut body = pin!(reader(body));
    let received = match delivery {
        Ok(delivery) => exports
            .receive(&delivery, &mut body)
            .await
            .map_err(refusal_of),
        Err(refusal) => Err(refusal),
    };
    match received {
        Ok(data_export) => {
            tracing::info!(%data_export, "a data export was received");
            StatusCode::ACCEPTED.into_response()
        }
        Err(refusal) => {
            let mut rest = body.take(MAX_ARCHIVE_BYTES);
            // Whatever ends the reading, the answer is the refusal.
            let _ =
                tokio::time::timeout(DISCARD, tokio::io::copy(&mut rest, &mut tokio::io::sink()))
                    .await;
            refusal.into_response()
        }
    }
}

/// The body as a reader that fails when the sender is silent for too long.
fn reader(body: Body) -> impl AsyncRead {
    let frames = stream::unfold(body.into_data_stream(), async |mut frames| {
        let frame = match tokio::time::timeout(SILENCE, frames.next()).await {
            Ok(frame) => frame?.map_err(io::Error::other),
            Err(_elapsed) => Err(io::ErrorKind::TimedOut.into()),
        };
        Some((frame, frames))
    });
    StreamReader::new(Box::pin(frames))
}

fn refusal_of(error: ReceiveError) -> Refusal {
    match error {
        ReceiveError::Sender(_) => Refusal::Incomplete,
        ReceiveError::Mismatch => Refusal::Differs,
        ReceiveError::OperationTaken => Refusal::OperationTaken,
        ReceiveError::Storage(error) => {
            tracing::error!(%error, "a data export could not be stored");
            Refusal::Unavailable
        }
    }
}

/// What Edge declares about the body.
fn delivery(headers: &HeaderMap) -> Result<Delivery, Refusal> {
    // Edge authenticates the user itself, so credentials here come from somebody else.
    if headers.contains_key(AUTHORIZATION) {
        return Err(Refusal::Unauthenticated);
    }
    let owner = caller(headers)?;
    let text = |name: &str| {
        let mut values = headers.get_all(name).iter();
        let value = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(value)
    };
    if text(CONTENT_TYPE.as_str()) != Some(ARCHIVE_MEDIA_TYPE)
        || text(HEADER_CORRELATION_ID)
            .is_none_or(|value| value.is_empty() || value.len() > MAX_CORRELATION_CHARACTERS)
    {
        return Err(Refusal::Invalid);
    }
    let operation_id = text(HEADER_OPERATION_ID)
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or(Refusal::Invalid)?;
    let sha256 = text(HEADER_ARCHIVE_SHA256)
        .and_then(digest)
        .ok_or(Refusal::Invalid)?;
    let declared = text(HEADER_ARCHIVE_BYTE_SIZE).ok_or(Refusal::Invalid)?;
    let byte_size = Some(declared)
        .filter(|size| size.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|size| size.parse().ok())
        .filter(|size| *size > 0)
        .ok_or(Refusal::Invalid)?;
    if byte_size > MAX_ARCHIVE_BYTES {
        return Err(Refusal::TooLarge);
    }
    if text(CONTENT_LENGTH.as_str()) != Some(declared) {
        return Err(Refusal::Invalid);
    }
    Ok(Delivery {
        owner,
        operation_id,
        sha256,
        byte_size,
    })
}

/// A digest in 64 lowercase hexadecimal characters.
fn digest(value: &str) -> Option<[u8; 32]> {
    let nibble = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let (pairs, []) = value.as_bytes().as_chunks::<2>() else {
        return None;
    };
    let bytes: Vec<u8> = pairs
        .iter()
        .map(|[high, low]| Some((nibble(*high)? << 4) | nibble(*low)?))
        .collect::<Option<_>>()?;
    bytes.try_into().ok()
}
