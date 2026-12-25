//! Transactional publication of Threads social-source facts.

use chrono::{DateTime, SecondsFormat, Utc};
use ratatoskr_error_contracts::{ErrorCode, WarningEnvelope};
use ratatoskr_event_envelope::{EventEnvelope, EventPayload};
use ratatoskr_identifiers::{
    BlobOwner, BlobRef, ContentDigest, DigestAlgorithm, DigestHex, EntityLocalId, Extensions,
    MediaType, OperationId, SafeMessage, SocialSourceId, TenantRef, WireTimestamp,
};
use ratatoskr_social_contracts::{
    AcquisitionMethod, CaptureCompleteness, Platform, PostPermalink, PostText, RemovalReason,
    SavedAuthority, SocialRelation, SocialRelationKind, SocialSourceCaptured, SocialSourceRemoved,
    SocialSourceSnapshot, SocialSourceUpdated, UpstreamAvailability,
};
use sha2::{Digest as _, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::library::{self, OwnerEvidence};
use crate::outbox;

const PLATFORM: &str = "threads";
const PRODUCER: &str = "ratatoskr-threads";
const IDENTITY_NAMESPACE: Uuid = Uuid::from_bytes([
    0x72, 0x61, 0x74, 0x61, 0x73, 0x6b, 0x72, 0x54, 0x68, 0x72, 0x65, 0x61, 0x64, 0x73, 0x53, 0x72,
]);

/// What caused a publication. The fact names it as its correlation.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Cause {
    /// A capture of the owner.
    Capture(Uuid),
    /// A provider observation, or a deletion after which the post stays.
    Post,
}

/// The Platform operation that waits for an answer, and the command that started it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Waiting {
    pub(crate) operation_id: OperationId,
    pub(crate) command_id: Uuid,
}

/// What a publication left behind.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Published {
    pub(crate) source_id: SocialSourceId,
    /// Whether a fact carries the waiting operation, so that Knowledge ends it. Without a text
    /// there is nothing to analyse, and this service has to end the operation itself.
    pub(crate) handed_over: bool,
}

/// A fact could not be constructed from the persisted Threads evidence.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PublishError {
    /// The owner holds nothing of the post.
    #[error("post {0} has no publishable record")]
    NothingToPublish(Uuid),
    /// A stored field did not meet its published contract grammar.
    #[error("contract validation failed for {subject}: {reason}")]
    ContractViolation {
        /// The post or the deletion whose persisted data is invalid.
        subject: Uuid,
        /// Safe structural reason; it never includes post bodies.
        reason: String,
    },
    /// An archive query or transactional outbox write failed.
    #[error("social-source publication persistence failed")]
    Persistence(#[from] sqlx::Error),
    /// Canonical event serialization failed.
    #[error("social-source publication serialization failed")]
    Serialization(#[from] serde_json::Error),
}

/// Publishes what the evidence of `owner` says about a post now.
///
/// Without a waiting operation, a fact that would repeat the last one is not queued. With one and
/// with a text, the fact always goes, because it carries the operation to Knowledge. The caller
/// owns the surrounding transaction.
pub(crate) async fn publish(
    connection: &mut PgConnection,
    owner: Uuid,
    post_id: Uuid,
    cause: Cause,
    waiting: Option<Waiting>,
) -> Result<Published, PublishError> {
    let snapshot = build_snapshot(connection, owner, post_id, cause).await?;
    let source_id = snapshot.social_source_id;
    let source_key = source_uuid(&source_id, post_id)?;
    let waiting = waiting.filter(|_| snapshot.text.is_some());
    let published = Published {
        source_id,
        handed_over: waiting.is_some(),
    };
    let snapshot_value = serde_json::to_value(&snapshot)?;
    let previous: Option<serde_json::Value> = sqlx::query_scalar(
        "select snapshot from threads_archive.social_source_revisions \
         where social_source_id = $1 order by observed_at desc limit 1",
    )
    .bind(source_key)
    .fetch_optional(&mut *connection)
    .await?;
    if waiting.is_none()
        && previous.clone().map(statement) == Some(statement(snapshot_value.clone()))
    {
        return Ok(published);
    }

    let digest = snapshot.content_digest.hex.to_string();
    let operation_id = waiting.map(|waiting| waiting.operation_id);
    let envelope = if previous.is_some() {
        fact_envelope(
            &SocialSourceUpdated {
                source: snapshot,
                operation_id,
                extensions: Extensions::default(),
            },
            owner,
            source_key,
            post_id,
            cause,
            waiting,
        )?
    } else {
        fact_envelope(
            &SocialSourceCaptured {
                source: snapshot,
                operation_id,
                extensions: Extensions::default(),
            },
            owner,
            source_key,
            post_id,
            cause,
            waiting,
        )?
    };
    // An earlier content can come back. Its revision then becomes the newest one again.
    sqlx::query(
        "insert into threads_archive.social_source_revisions \
         (source_revision_id, social_source_id, content_digest, snapshot, observed_at) \
         values ($1, $2, $3, $4, clock_timestamp()) \
         on conflict (social_source_id, content_digest) do update \
         set snapshot = excluded.snapshot, observed_at = excluded.observed_at",
    )
    .bind(Uuid::now_v7())
    .bind(source_key)
    .bind(digest)
    .bind(snapshot_value)
    .execute(&mut *connection)
    .await?;
    outbox::enqueue(connection, &envelope).await?;
    Ok(published)
}

/// What a snapshot says about the post, without the members that change when the same thing is
/// observed again.
fn statement(mut snapshot: serde_json::Value) -> serde_json::Value {
    if let Some(members) = snapshot.as_object_mut() {
        members.remove("captured_at");
        members.remove("raw_blob");
    }
    snapshot
}

fn source_uuid(source_id: &SocialSourceId, subject: Uuid) -> Result<Uuid, PublishError> {
    source_id
        .to_string()
        .parse()
        .map_err(|error| violation(subject, error))
}

/// Appends one content-free local-library removal fact inside the caller's transaction.
pub(crate) async fn append_removal(
    connection: &mut PgConnection,
    owner: Uuid,
    social_source_id: Uuid,
    operation_id: Uuid,
) -> Result<(), PublishError> {
    let payload = SocialSourceRemoved {
        social_source_id: SocialSourceId::parse(&social_source_id.to_string())
            .map_err(|error| violation(operation_id, error))?,
        owner: TenantRef::parse(&format!("user:{owner}"))
            .map_err(|error| violation(operation_id, error))?,
        reason: RemovalReason::UserRequested,
        removed_at: WireTimestamp::now(),
        extensions: Extensions::default(),
    };
    let event_id = Uuid::now_v7();
    let template = serde_json::json!({
        "event_id": event_id.to_string(),
        "event_type": SocialSourceRemoved::EVENT_TYPE,
        "occurred_at": WireTimestamp::now().to_wire(),
        "producer": PRODUCER,
        "aggregate_id": format!("social_source:{social_source_id}"),
        "correlation_id": format!("deletion:{operation_id}"),
        "tenant_id": format!("user:{owner}"),
        "schema_version": 1,
        "payload": {}
    });
    let mut envelope = EventEnvelope::from_json(serde_json::to_vec(&template)?.as_slice())
        .map_err(|error| violation(operation_id, error))?;
    envelope
        .set_payload(&payload)
        .map_err(|error| violation(operation_id, error))?;
    outbox::enqueue(connection, &envelope).await?;
    Ok(())
}

fn fact_envelope<P>(
    payload: &P,
    owner: Uuid,
    source_id: Uuid,
    post_id: Uuid,
    cause: Cause,
    waiting: Option<Waiting>,
) -> Result<EventEnvelope, PublishError>
where
    P: EventPayload + serde::Serialize + Sync,
{
    let mut template = serde_json::json!({
        "event_id": Uuid::now_v7().to_string(),
        "event_type": P::EVENT_TYPE,
        "occurred_at": WireTimestamp::now().to_wire(),
        "producer": PRODUCER,
        "aggregate_id": format!("social_source:{source_id}"),
        "correlation_id": match cause {
            Cause::Capture(capture_id) => format!("capture:{capture_id}"),
            Cause::Post => format!("post:{post_id}"),
        },
        "tenant_id": format!("user:{owner}"),
        "schema_version": 1,
        "payload": {}
    });
    if let (Some(waiting), Some(members)) = (waiting, template.as_object_mut()) {
        members.insert(
            "causation_id".to_owned(),
            format!("command:{}", waiting.command_id).into(),
        );
    }
    let mut envelope = EventEnvelope::from_json(serde_json::to_vec(&template)?.as_slice())
        .map_err(|error| violation(post_id, error))?;
    envelope
        .set_payload(payload)
        .map_err(|error| violation(post_id, error))?;
    Ok(envelope)
}

/// The evidence that a snapshot shows, with what it proves.
struct Shown {
    text: Option<String>,
    acquisition: AcquisitionMethod,
    saved_authority: SavedAuthority,
    /// Knowledge orders the texts of a source by this time.
    observed_at: DateTime<Utc>,
    /// The kind of the raw object behind the evidence. A capture has none.
    raw_kind: Option<&'static str>,
    availability: UpstreamAvailability,
}

/// Chooses the evidence. A text of the official API wins, then one of a data export, because the
/// provider gave both. Then comes the newest text that a browser of the owner showed.
fn choose(
    post: &StoredPost,
    evidence: Option<&OwnerEvidence>,
    post_id: Uuid,
) -> Result<Shown, PublishError> {
    let shown_at = evidence.and_then(|evidence| evidence.shown_at);
    // The clock of a device can run ahead. A text of the provider must still be the newer one.
    let not_before_shown = |at: DateTime<Utc>| shown_at.map_or(at, |shown| shown.max(at));
    let official = post.official.then(|| Shown {
        text: post.official_text.clone(),
        acquisition: AcquisitionMethod::OfficialApi,
        saved_authority: SavedAuthority::AuthoritativePlatformState,
        observed_at: not_before_shown(post.updated_at),
        raw_kind: Some("api_response"),
        availability: UpstreamAvailability::Available,
    });
    let exported = evidence.and_then(|evidence| {
        Some(Shown {
            text: evidence.export_text.clone(),
            acquisition: AcquisitionMethod::DataExport,
            saved_authority: SavedAuthority::ExportObservation,
            observed_at: not_before_shown(evidence.exported_at?),
            raw_kind: Some("export_archive"),
            availability: UpstreamAvailability::Available,
        })
    });
    let captured = |text, method: &str, at| {
        Ok::<_, PublishError>(Shown {
            // The browser showed the post. A link alone proves nothing about it.
            availability: if Option::is_some(&text) {
                UpstreamAvailability::Available
            } else {
                UpstreamAvailability::Unavailable
            },
            text,
            acquisition: capture_acquisition(method, post_id)?,
            saved_authority: SavedAuthority::ExplicitUserCapture,
            observed_at: at,
            raw_kind: None,
        })
    };
    let shown = evidence
        .and_then(|evidence| Some((evidence.shown_text.clone()?, evidence.shown_at?)))
        .map(|(text, at)| captured(Some(text), "browser_extension", at))
        .transpose()?;
    let saved = evidence
        .and_then(|evidence| Some((evidence.saved_method.as_deref()?, evidence.saved_at?)))
        .map(|(method, at)| captured(None, method, at))
        .transpose()?;

    let mut candidates = [official, exported, shown, saved]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let best = candidates
        .iter()
        .position(|candidate| candidate.text.is_some())
        .or_else(|| {
            // Without a text, the newest intent of the owner says most, unless the API answered.
            candidates
                .iter()
                .position(|candidate| candidate.acquisition == AcquisitionMethod::OfficialApi)
        })
        .or_else(|| candidates.len().checked_sub(1))
        .ok_or(PublishError::NothingToPublish(post_id))?;
    Ok(candidates.swap_remove(best))
}

async fn build_snapshot(
    connection: &mut PgConnection,
    owner: Uuid,
    post_id: Uuid,
    cause: Cause,
) -> Result<SocialSourceSnapshot, PublishError> {
    let invalid = |error: &dyn std::fmt::Display| violation(post_id, error);
    let post = load_post(connection, owner, post_id).await?;
    let evidence = library::owner_evidence(connection, owner, &post.provider_post_id).await?;
    let shown = choose(&post, evidence.as_ref(), post_id)?;
    let social_source_id = ensure_source(
        connection,
        owner,
        post_id,
        match cause {
            Cause::Capture(capture_id) => Some(capture_id),
            Cause::Post => None,
        },
        evidence.as_ref().map_or_else(
            || source_identity(owner, &post.permalink),
            |evidence| evidence.source_id,
        ),
    )
    .await?;
    let relations = if post.official {
        load_relations(connection, post_id).await?
    } else {
        evidence
            .iter()
            .flat_map(|evidence| &evidence.relations.0)
            .map(|relation| {
                social_relation(&relation.relation_kind, &relation.target_post_id, post_id)
            })
            .collect::<Result<_, _>>()?
    };
    let content_digest = content_digest(shown.text.as_deref(), &relations, post_id)?;
    let text = shown
        .text
        .as_deref()
        .map(|value| PostText::parse(value).map_err(|error| invalid(&error)))
        .transpose()?;
    let (completeness, warnings) = completeness(text.as_ref(), post_id)?;
    let raw_blob = match shown.raw_kind {
        Some(kind) => load_raw(connection, owner, post_id, kind).await?,
        None => None,
    };
    Ok(SocialSourceSnapshot {
        social_source_id: SocialSourceId::parse(&social_source_id.to_string())
            .map_err(|error| invalid(&error))?,
        platform: Platform::parse(PLATFORM).map_err(|error| invalid(&error))?,
        external_post_id: EntityLocalId::parse(&post.provider_post_id)
            .map_err(|error| invalid(&error))?,
        permalink: Some(PostPermalink::parse(&post.permalink).map_err(|error| invalid(&error))?),
        owner: TenantRef::parse(&format!("user:{owner}")).map_err(|error| invalid(&error))?,
        author: None,
        published_at: post
            .published_at
            .map(|value| timestamp(value, post_id))
            .transpose()?,
        captured_at: timestamp(shown.observed_at, post_id)?,
        text,
        media: Vec::new(),
        relations,
        folders: Vec::new(),
        content_digest,
        raw_blob,
        acquisition: shown.acquisition,
        saved_authority: shown.saved_authority,
        completeness,
        upstream_availability: shown.availability,
        checkpoint: None,
        warnings,
        extensions: Extensions::default(),
    })
}

/// A snapshot without a text is partial, because the post has one that this service does not hold.
fn completeness(
    text: Option<&PostText>,
    operation_id: Uuid,
) -> Result<(CaptureCompleteness, Vec<WarningEnvelope>), PublishError> {
    if text.is_some() {
        return Ok((CaptureCompleteness::Complete, Vec::new()));
    }
    Ok((
        CaptureCompleteness::Partial,
        vec![missing_text(operation_id)?],
    ))
}

/// Says why a snapshot has no text.
fn missing_text(operation_id: Uuid) -> Result<WarningEnvelope, PublishError> {
    Ok(WarningEnvelope {
        code: ErrorCode::parse("social.source.text_not_available")
            .map_err(|error| violation(operation_id, error))?,
        message: SafeMessage::parse("No supported source gave the text of the post.")
            .map_err(|error| violation(operation_id, error))?,
        field_path: None,
        extensions: Extensions::default(),
    })
}

struct StoredPost {
    provider_post_id: String,
    permalink: String,
    /// The text, when the official API gave it for an account of the owner.
    official_text: Option<String>,
    /// Whether the row is an official observation of an account of the owner.
    official: bool,
    /// When the provider published the post, from an official observation of the owner.
    published_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
}

library::from_row!(StoredPost {
    provider_post_id,
    permalink,
    official_text,
    official,
    published_at,
    updated_at
});

/// Reads the shared record of a post. What an official observation adds counts for its owner only.
async fn load_post(
    connection: &mut PgConnection,
    owner: Uuid,
    post_id: Uuid,
) -> Result<StoredPost, PublishError> {
    sqlx::query_as(
        "select provider_post_id, permalink, own.official, updated_at, \
                case when own.official and text_content ~ '\\S' then text_content end \
                  as official_text, \
                case when own.official then published_at end as published_at \
         from threads_archive.posts post cross join lateral ( \
           select post.acquisition_method = 'official_api' and exists ( \
             select 1 from threads_archive.accounts account \
             where account.account_id = post.account_id and account.user_ref = $2) as official) own \
         where post.post_id = $1",
    )
    .bind(post_id)
    .bind(owner)
    .fetch_optional(&mut *connection)
    .await?
    .ok_or(PublishError::NothingToPublish(post_id))
}

/// The newest raw object of a kind behind a post. An export archive counts only for the owner who
/// supplied it.
async fn load_raw(
    connection: &mut PgConnection,
    owner: Uuid,
    post_id: Uuid,
    kind: &str,
) -> Result<Option<BlobRef>, PublishError> {
    let raw: Option<(Vec<u8>, i64, String)> = sqlx::query_as(
        "select raw.content_hash, raw.byte_size, raw.media_type \
         from threads_archive.post_revisions revision \
         join threads_archive.raw_objects raw on raw.raw_object_id = revision.raw_object_id \
         where revision.post_id = $1 and raw.object_kind = $3 \
           and (raw.object_kind <> 'export_archive' or exists ( \
             select 1 from threads_archive.export_runs run \
             where run.user_ref = $2 and run.archive_hash = raw.content_hash)) \
         order by revision.observed_at desc, revision.revision_id desc limit 1",
    )
    .bind(post_id)
    .bind(owner)
    .bind(kind)
    .fetch_optional(&mut *connection)
    .await?;
    raw.map(|(hash, length, media_type)| {
        Ok(BlobRef {
            owner_service: BlobOwner::parse(PRODUCER).map_err(|error| violation(post_id, error))?,
            digest: digest_from_bytes(&hash, post_id)?,
            media_type: MediaType::parse(&media_type).map_err(|error| violation(post_id, error))?,
            length_bytes: u64::try_from(length).map_err(|error| violation(post_id, error))?,
        })
    })
    .transpose()
}

async fn load_relations(
    connection: &mut PgConnection,
    post_id: Uuid,
) -> Result<Vec<SocialRelation>, PublishError> {
    let relation_rows: Vec<(String, String)> = sqlx::query_as(
        "select relation_kind, target_provider_post_id from threads_archive.post_relations \
         where referencing_post_id = $1 order by relation_kind, target_provider_post_id",
    )
    .bind(post_id)
    .fetch_all(&mut *connection)
    .await?;
    relation_rows
        .into_iter()
        .map(|(kind, target)| social_relation(&kind, &target, post_id))
        .collect()
}

fn social_relation(
    kind: &str,
    target: &str,
    operation_id: Uuid,
) -> Result<SocialRelation, PublishError> {
    Ok(SocialRelation {
        relation_kind: SocialRelationKind::parse(kind)
            .map_err(|error| violation(operation_id, error))?,
        target_post_id: EntityLocalId::parse(target)
            .map_err(|error| violation(operation_id, error))?,
    })
}

/// The library identity of the post at `permalink` for `owner`.
pub(crate) fn source_identity(owner: Uuid, permalink: &str) -> Uuid {
    Uuid::new_v5(
        &IDENTITY_NAMESPACE,
        format!("{owner}\0{permalink}").as_bytes(),
    )
}

async fn ensure_source(
    connection: &mut PgConnection,
    owner: Uuid,
    post_id: Uuid,
    capture_id: Option<Uuid>,
    source_id: Uuid,
) -> Result<Uuid, PublishError> {
    sqlx::query_scalar(
        "insert into threads_archive.social_sources (social_source_id, user_ref, post_id, first_capture_id) \
         values ($1, $2, $3, $4) on conflict (user_ref, post_id) do update \
         set post_id = excluded.post_id returning social_source_id",
    )
    .bind(source_id)
    .bind(owner)
    .bind(post_id)
    .bind(capture_id)
    .fetch_one(&mut *connection)
    .await
    .map_err(PublishError::Persistence)
}

fn capture_acquisition(value: &str, subject: Uuid) -> Result<AcquisitionMethod, PublishError> {
    match value {
        "share_extension" => Ok(AcquisitionMethod::ShareExtension),
        "browser_extension" => Ok(AcquisitionMethod::BrowserExtension),
        "sent_link" => Ok(AcquisitionMethod::SentLink),
        other => Err(violation(
            subject,
            format!("unsupported explicit-capture acquisition {other}"),
        )),
    }
}

fn digest_from_bytes(bytes: &[u8], subject: Uuid) -> Result<ContentDigest, PublishError> {
    let rendered = hex(bytes);
    Ok(ContentDigest {
        algorithm: DigestAlgorithm::Sha256,
        hex: DigestHex::parse(&rendered).map_err(|error| violation(subject, error))?,
    })
}

/// The digest of the content alone. Knowledge keeps one analysis for each digest, so a change of
/// the provenance must not change it.
fn content_digest(
    text: Option<&str>,
    relations: &[SocialRelation],
    subject: Uuid,
) -> Result<ContentDigest, PublishError> {
    let material = serde_json::to_vec(&serde_json::json!({
        "text": text,
        "relations": relations,
    }))?;
    digest_from_bytes(&Sha256::digest(material), subject)
}

pub(crate) fn timestamp(
    value: DateTime<Utc>,
    subject: Uuid,
) -> Result<WireTimestamp, PublishError> {
    WireTimestamp::parse(&value.to_rfc3339_opts(SecondsFormat::Secs, true))
        .map_err(|error| violation(subject, error))
}

fn violation(subject: Uuid, error: impl std::fmt::Display) -> PublishError {
    PublishError::ContractViolation {
        subject,
        reason: error.to_string(),
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(result, "{byte:02x}");
    }
    result
}
