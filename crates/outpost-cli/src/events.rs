//! An Outpost's recorded Events as the contract carries them.

use jidoka_outpost_store::Event;
use jidoka_protocol::types as wire;
use serde_json::Value;

use crate::clock;

/// The Event as the contract carries it: the store's kind and details become one tagged body, the Command number becomes the id text.
///
/// # Errors
/// What is wrong with the Event: a time or a body the contract cannot carry.
pub fn to_wire(event: &Event) -> Result<wire::Event, String> {
    let mut body: Value = serde_json::from_str(&event.body)
        .map_err(|error| format!("Event {}: body: {error}", event.seq))?;
    let fields = body
        .as_object_mut()
        .ok_or_else(|| format!("Event {}: body is not an object", event.seq))?;
    fields.insert("kind".to_owned(), Value::String(event.kind.clone()));
    if let Some(command) = fields.get("command").and_then(Value::as_u64) {
        fields.insert("command".to_owned(), Value::String(command.to_string()));
    }
    let body = serde_json::from_value(body)
        .map_err(|error| format!("Event {} ({}): {error}", event.seq, event.kind))?;
    Ok(wire::Event {
        seq: wire::Cursor(
            i64::try_from(event.seq).map_err(|error| format!("Event {}: {error}", event.seq))?,
        ),
        at: clock::to_rfc3339(event.at)?,
        body,
    })
}
