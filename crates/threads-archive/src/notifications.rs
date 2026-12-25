//! The one notification that this service raises (contract `platform.notification.raised.v1`): the
//! connection of a Threads account needs a new grant.

use ratatoskr_event_envelope::{EventEnvelope, EventPayload as _};
use ratatoskr_identifiers::{
    Extensions, NotificationId, SafeMessage, TenantRef, UserId, WireTimestamp,
};
use ratatoskr_notification_contracts::{
    NOTIFICATION_CLASS_REGISTRY_VERSION, NotificationClass, NotificationRaised,
};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::outbox;

/// Queues the notification that Threads refused the account `username` of `owner`, in the transaction that
/// stores the refusal. So one refusal has one notification, however often the bus delivers it.
pub(crate) async fn connection_refused(
    connection: &mut PgConnection,
    owner: Uuid,
    username: &str,
) -> Result<(), sqlx::Error> {
    let envelope = envelope(owner, username).map_err(sqlx::Error::Encode)?;
    outbox::enqueue(connection, &envelope).await
}

fn envelope(
    owner: Uuid,
    username: &str,
) -> Result<EventEnvelope, Box<dyn std::error::Error + Send + Sync>> {
    let id = Uuid::now_v7();
    // The name comes from the provider. One that is no Threads name must not stop the refusal.
    let known = (1..=64).contains(&username.len())
        && username
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_'));
    let account = if known {
        format!("your account @{username}")
    } else {
        "your account".to_owned()
    };
    let event_id = Uuid::now_v7();
    let payload = NotificationRaised {
        notification_id: NotificationId(id),
        class_registry_version: NOTIFICATION_CLASS_REGISTRY_VERSION,
        class: NotificationClass::OperationFailed,
        recipient: TenantRef::of_user(UserId(owner)),
        title: SafeMessage::parse("Threads needs a new connection")?,
        message: Some(SafeMessage::parse(&format!(
            "Threads no longer accepts the connection of {account}. Ask the operator to connect it \
             again. Until then your new posts are not read.",
        ))?),
        operation_ref: None,
        analysis_ref: None,
        priority_hint: None,
        quiet_hours: None,
        extensions: Extensions::new(),
    };
    let template = serde_json::json!({
        "event_id": event_id,
        "event_type": NotificationRaised::EVENT_TYPE,
        "occurred_at": WireTimestamp::now().to_wire(),
        "producer": "ratatoskr-threads",
        "aggregate_id": format!("notification:{id}"),
        "correlation_id": format!("event:{event_id}"),
        "tenant_id": format!("user:{owner}"),
        "schema_version": 1,
        "payload": {}
    });
    let mut envelope = EventEnvelope::from_json(serde_json::to_vec(&template)?.as_slice())?;
    envelope.set_payload(&payload)?;
    Ok(envelope)
}
