//! Platform-routed explicit capture commands: from the browser extension, or a link that the user
//! sent.

use chrono::{DateTime, SubsecRound as _, Utc};
use ratatoskr_event_envelope::{CommandEnvelope, CommandError};
use ratatoskr_identifiers::{DigestAlgorithm, OperationId, WireTimestamp};
use ratatoskr_social_contracts::{
    AcquisitionMethod, SavedAuthority, SocialCaptureProvider, SocialCaptureRequested,
};
use uuid::Uuid;

use crate::capture::{CaptureMethod, ClientSource};
use crate::permalink::CanonicalizedUrl;

/// A validated command owned by this provider.
#[derive(Clone, PartialEq)]
pub struct BrowserCaptureCommand {
    command_id: Uuid,
    user_ref: Uuid,
    operation_id: OperationId,
    idempotency_key: String,
    original_permalink: String,
    canonical_permalink: String,
    captured_at: DateTime<Utc>,
    issued_at: DateTime<Utc>,
    acquisition: AcquisitionMethod,
    lane: (CaptureMethod, ClientSource),
    saved_authority: SavedAuthority,
    text: Option<String>,
}

/// Leaves out the text and the links, so that a log can never show what the user saved.
impl std::fmt::Debug for BrowserCaptureCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BrowserCaptureCommand")
            .field("command_id", &self.command_id)
            .field("operation_id", &self.operation_id)
            .field("acquisition", &self.acquisition)
            .field("has_text", &self.text.is_some())
            .finish_non_exhaustive()
    }
}

/// A Threads command that was refused, with what is still known about whom to answer.
///
/// The envelope and payload decoded, the provider is Threads and the owner is named, so Platform
/// is waiting on `operation_id` and must be told that the capture cannot happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RejectedCommand {
    command_id: Uuid,
    user_ref: Uuid,
    operation_id: OperationId,
}

impl RejectedCommand {
    /// The command delivery identity used by the durable inbox.
    #[must_use]
    pub const fn command_id(&self) -> Uuid {
        self.command_id
    }

    /// The Ratatoskr user who owns the refused capture.
    #[must_use]
    pub const fn user_ref(&self) -> Uuid {
        self.user_ref
    }

    /// The Platform operation that is waiting for an answer.
    #[must_use]
    pub const fn operation_id(&self) -> OperationId {
        self.operation_id
    }
}

/// What the consumer does with one broker payload.
#[derive(Debug)]
pub enum Intake {
    /// A command this service can capture.
    Accepted(BrowserCaptureCommand),
    /// A Threads command with an operation and an owner that cannot be captured: the operation
    /// still gets a terminal failure.
    Rejected {
        /// Whom to answer.
        command: RejectedCommand,
        /// Why the command was refused.
        reason: BrowserCaptureCommandError,
    },
    /// Input nobody is waiting on (undecodable, another provider, no owner): dropped for good.
    Invalid(BrowserCaptureCommandError),
}

/// A command that this consumer cannot accept.
#[derive(Debug, thiserror::Error)]
pub enum BrowserCaptureCommandError {
    /// The common envelope or its typed payload is malformed.
    #[error("the browser capture command is malformed")]
    Malformed(#[source] CommandError),
    /// The command names a different provider owner.
    #[error("the browser capture command is owned by a different provider")]
    WrongProvider,
    /// The social command names an acquisition other than the two of this command.
    #[error("the browser capture command has invalid acquisition provenance")]
    InvalidAcquisition,
    /// The social command widened its closed explicit-capture authority.
    #[error("the browser capture command has invalid saved authority")]
    InvalidSavedAuthority,
    /// Platform omitted the tenant that identifies the capture owner.
    #[error("the browser capture command has no owner")]
    MissingTenant,
    /// The command permalink is not valid under Threads' local permalink policy.
    #[error("the browser capture command has an invalid Threads permalink")]
    InvalidPermalink,
    /// The wire capture timestamp cannot be represented by this service's database clock type.
    #[error("the browser capture command has an invalid capture timestamp")]
    InvalidCapturedAt,
    /// The time at which Platform issued the command cannot be represented here.
    #[error("the capture command has an invalid issue timestamp")]
    InvalidIssuedAt,
    /// The contract carried a digest algorithm this first-version handler cannot use as an idempotency key.
    #[error("the browser capture command has an unsupported idempotency digest")]
    UnsupportedIdempotencyDigest,
}

impl BrowserCaptureCommandError {
    /// Whether a command refused with this error still deserves an answer.
    ///
    /// True for the refusals that come after the provider and owner checks passed: the command
    /// was meant for Threads, its operation is waiting, and nothing a redelivery does can change
    /// the answer.
    const fn is_attributable(&self) -> bool {
        matches!(
            self,
            Self::InvalidAcquisition
                | Self::InvalidSavedAuthority
                | Self::InvalidPermalink
                | Self::InvalidCapturedAt
                | Self::InvalidIssuedAt
                | Self::UnsupportedIdempotencyDigest
        )
    }
}

/// The operation and owner a refused Threads command names, when it names both.
fn attribute(envelope: &CommandEnvelope) -> Option<RejectedCommand> {
    let payload = envelope.payload_as::<SocialCaptureRequested>().ok()?;
    let user_ref = envelope.tenant_id?.user_id().0;
    Some(RejectedCommand {
        command_id: envelope.command_id.0,
        user_ref,
        operation_id: payload.operation_id,
    })
}

/// The instant of a wire time at the resolution of `timestamptz`.
fn instant(wire: WireTimestamp) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&wire.to_wire())
        .ok()
        .map(|instant| instant.with_timezone(&Utc).trunc_subsecs(6))
}

impl BrowserCaptureCommand {
    /// Parses a Platform command intended for this service.
    ///
    /// # Errors
    ///
    /// Returns [`BrowserCaptureCommandError`] when the command cannot be accepted.
    pub fn parse(envelope: &CommandEnvelope) -> Result<Self, BrowserCaptureCommandError> {
        let payload = envelope
            .payload_as::<SocialCaptureRequested>()
            .map_err(BrowserCaptureCommandError::Malformed)?;
        if payload.provider != SocialCaptureProvider::Threads {
            return Err(BrowserCaptureCommandError::WrongProvider);
        }
        let lane = match payload.acquisition {
            AcquisitionMethod::BrowserExtension => (
                CaptureMethod::BrowserExtension,
                ClientSource::BrowserExtension,
            ),
            AcquisitionMethod::SentLink => (CaptureMethod::SentLink, ClientSource::SentLink),
            _ => return Err(BrowserCaptureCommandError::InvalidAcquisition),
        };
        if payload.saved_authority != SavedAuthority::ExplicitUserCapture {
            return Err(BrowserCaptureCommandError::InvalidSavedAuthority);
        }
        let user_ref = envelope
            .tenant_id
            .ok_or(BrowserCaptureCommandError::MissingTenant)?
            .user_id()
            .0;
        let original_permalink = payload.original_permalink.to_string();
        let canonicalized = CanonicalizedUrl::try_from(original_permalink.as_str())
            .map_err(|_| BrowserCaptureCommandError::InvalidPermalink)?;
        // `captures.captured_at` is `timestamptz`, a microsecond-resolution wire type; truncate
        // here so the in-memory instant already matches what a later read of the persisted row
        // will return, rather than letting Postgres silently drop the sub-microsecond remainder
        // of `WireTimestamp`'s nanosecond precision on write.
        let captured_at =
            instant(payload.captured_at).ok_or(BrowserCaptureCommandError::InvalidCapturedAt)?;
        let issued_at =
            instant(envelope.issued_at).ok_or(BrowserCaptureCommandError::InvalidIssuedAt)?;
        let idempotency_key = match payload.idempotency_key.algorithm {
            DigestAlgorithm::Sha256 => format!("sha256:{}", payload.idempotency_key.hex),
            _ => return Err(BrowserCaptureCommandError::UnsupportedIdempotencyDigest),
        };
        // The contract lets only the extension state a text, because only there the browser of the
        // user showed the post. White space says nothing.
        let text = payload
            .text
            .filter(|_| payload.acquisition == AcquisitionMethod::BrowserExtension)
            .map(|text| text.to_string())
            .filter(|text| !text.trim().is_empty());
        Ok(Self {
            command_id: envelope.command_id.0,
            user_ref,
            operation_id: payload.operation_id,
            idempotency_key,
            original_permalink,
            canonical_permalink: canonicalized.permalink().as_str().to_owned(),
            captured_at,
            issued_at,
            acquisition: payload.acquisition,
            lane,
            saved_authority: payload.saved_authority,
            text,
        })
    }

    /// Decides what to do with a broker payload.
    ///
    /// A payload this service refuses for a reason of its own (a permalink it cannot map, widened
    /// provenance, an unusable digest) is [`Intake::Rejected`] when the command names its
    /// operation and owner; anything else that fails is [`Intake::Invalid`].
    #[must_use]
    pub fn intake(bytes: &[u8]) -> Intake {
        let envelope = match CommandEnvelope::from_json(bytes) {
            Ok(envelope) => envelope,
            Err(error) => return Intake::Invalid(BrowserCaptureCommandError::Malformed(error)),
        };
        match Self::parse(&envelope) {
            Ok(command) => Intake::Accepted(command),
            Err(reason) if reason.is_attributable() => match attribute(&envelope) {
                Some(command) => Intake::Rejected { command, reason },
                None => Intake::Invalid(reason),
            },
            Err(reason) => Intake::Invalid(reason),
        }
    }

    /// The command delivery identity used by the durable inbox.
    #[must_use]
    pub const fn command_id(&self) -> Uuid {
        self.command_id
    }

    /// The Ratatoskr user who owns the explicit capture.
    #[must_use]
    pub const fn user_ref(&self) -> Uuid {
        self.user_ref
    }

    /// The Platform operation this command advances.
    #[must_use]
    pub const fn operation_id(&self) -> OperationId {
        self.operation_id
    }

    /// The stable domain idempotency key supplied by Platform.
    #[must_use]
    pub fn idempotency_key(&self) -> &str {
        &self.idempotency_key
    }

    /// The captured original permalink.
    #[must_use]
    pub fn original_permalink(&self) -> &str {
        &self.original_permalink
    }

    /// The provider-local canonical Threads permalink.
    #[must_use]
    pub fn canonical_permalink(&self) -> &str {
        &self.canonical_permalink
    }

    /// The user-action instant received from Platform, not the consumer clock.
    #[must_use]
    pub const fn captured_at(&self) -> DateTime<Utc> {
        self.captured_at
    }

    /// When Platform issued the command. It orders the command against a removal, another capture
    /// and a data export, because `captured_at` can be the clock of a browser.
    #[must_use]
    pub const fn issued_at(&self) -> DateTime<Utc> {
        self.issued_at
    }

    /// Whom to answer when the archive refuses the command.
    #[must_use]
    pub const fn answer_to(&self) -> RejectedCommand {
        RejectedCommand {
            command_id: self.command_id,
            user_ref: self.user_ref,
            operation_id: self.operation_id,
        }
    }

    /// The stored provenance: the capture method and its client source.
    #[must_use]
    pub const fn lane(&self) -> (CaptureMethod, ClientSource) {
        self.lane
    }

    /// The closed acquisition value.
    #[must_use]
    pub const fn acquisition(&self) -> AcquisitionMethod {
        self.acquisition
    }

    /// The closed saved-authority value.
    #[must_use]
    pub const fn saved_authority(&self) -> SavedAuthority {
        self.saved_authority
    }

    /// The text of the post as the browser of the user showed it.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}
