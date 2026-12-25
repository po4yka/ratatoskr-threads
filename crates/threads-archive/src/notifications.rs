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

/// Queues the notification that Threads refused the connection of `owner`, in the transaction that
/// stores the refusal. So one refusal has one notification, however often the bus delivers it.
pub(crate) async fn connection_refused(
    connection: &mut PgConnection,
    owner: Uuid,
) -> Result<(), sqlx::Error> {
    let envelope = envelope(owner).map_err(sqlx::Error::Encode)?;
    outbox::enqueue(connection, &envelope).await
}

fn envelope(owner: Uuid) -> Result<EventEnvelope, Box<dyn std::error::Error + Send + Sync>> {
    let id = Uuid::now_v7();
    let event_id = Uuid::now_v7();
    let payload = NotificationRaised {
        notification_id: NotificationId(id),
        class_registry_version: NOTIFICATION_CLASS_REGISTRY_VERSION,
        class: NotificationClass::OperationFailed,
        recipient: TenantRef::of_user(UserId(owner)),
        title: SafeMessage::parse("Threads needs a new connection")?,
        message: Some(SafeMessage::parse(
            "Threads no longer accepts the connection of your account. Your new posts are not \
             read until the account is connected again.",
        )?),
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
