//! Typed views of the server's JSON. Unknown fields are ignored, and fields that users
//! control are read leniently (a wrong type becomes "absent" instead of failing the
//! whole response).
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(untagged)]
enum Lenient<T> {
    Good(T),
    #[allow(dead_code)]
    Bad(IgnoredAny),
}

pub fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(match Lenient::<T>::deserialize(d)? {
        Lenient::Good(v) => Some(v),
        Lenient::Bad(_) => None,
    })
}

pub fn lenient_d<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(lenient(d)?.unwrap_or_default())
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Relates {
    #[serde(deserialize_with = "lenient")]
    pub rel_type: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub event_id: Option<String>,
    #[serde(rename = "m.in_reply_to", deserialize_with = "lenient")]
    pub in_reply_to: Option<IgnoredAny>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct NewContent {
    #[serde(deserialize_with = "lenient")]
    pub msgtype: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub body: Option<String>,
}

/// Every content field the app reads, across all event types it understands.
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Content {
    #[serde(deserialize_with = "lenient")]
    pub msgtype: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub body: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub filename: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub membership: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub displayname: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub alias: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub algorithm: Option<String>,
    /// Megolm ciphertext (a string). Olm ciphertext is an object and reads as absent.
    #[serde(deserialize_with = "lenient")]
    pub ciphertext: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub session_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub rotation_period_ms: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    pub rotation_period_msgs: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    pub redacts: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub user_ids: Option<Vec<String>>,
    #[serde(rename = "m.relates_to", deserialize_with = "lenient")]
    pub relates_to: Option<Relates>,
    #[serde(rename = "m.new_content", deserialize_with = "lenient")]
    pub new_content: Option<NewContent>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct PrevContent {
    #[serde(deserialize_with = "lenient")]
    pub membership: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub displayname: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Unsigned {
    #[serde(deserialize_with = "lenient")]
    pub transaction_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub prev_content: Option<PrevContent>,
    #[serde(deserialize_with = "lenient")]
    pub redacted_because: Option<IgnoredAny>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Event {
    #[serde(rename = "type", deserialize_with = "lenient_d")]
    pub kind: String,
    #[serde(deserialize_with = "lenient")]
    pub event_id: Option<String>,
    #[serde(deserialize_with = "lenient_d")]
    pub sender: String,
    #[serde(deserialize_with = "lenient_d")]
    pub origin_server_ts: u64,
    #[serde(deserialize_with = "lenient")]
    pub state_key: Option<String>,
    #[serde(deserialize_with = "lenient_d")]
    pub content: Content,
    #[serde(deserialize_with = "lenient_d")]
    pub unsigned: Unsigned,
    #[serde(deserialize_with = "lenient")]
    pub redacts: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct EventList {
    pub events: Vec<Event>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Timeline {
    pub events: Vec<Event>,
    pub limited: bool,
    pub prev_batch: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Summary {
    #[serde(rename = "m.heroes")]
    pub heroes: Option<Vec<String>>,
    #[serde(rename = "m.joined_member_count")]
    pub joined: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct UnreadCounts {
    pub notification_count: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct JoinedRoom {
    pub summary: Summary,
    pub state: EventList,
    pub timeline: Timeline,
    pub ephemeral: EventList,
    pub unread_notifications: UnreadCounts,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct InvitedRoom {
    pub invite_state: EventList,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SyncRooms {
    pub join: BTreeMap<String, JoinedRoom>,
    pub invite: BTreeMap<String, InvitedRoom>,
    pub leave: BTreeMap<String, IgnoredAny>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ToDeviceEvent {
    #[serde(rename = "type", deserialize_with = "lenient_d")]
    pub kind: String,
    #[serde(deserialize_with = "lenient_d")]
    pub sender: String,
    pub content: serde_json::Value,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ToDeviceList {
    pub events: Vec<ToDeviceEvent>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DeviceLists {
    pub changed: Vec<String>,
    pub left: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SyncResponse {
    pub next_batch: String,
    pub rooms: SyncRooms,
    pub to_device: ToDeviceList,
    pub device_lists: DeviceLists,
    pub device_one_time_keys_count: Option<BTreeMap<String, u64>>,
    pub device_unused_fallback_key_types: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct MessagesResponse {
    pub chunk: Vec<Event>,
    pub end: Option<String>,
    pub state: Vec<Event>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct MembersResponse {
    pub chunk: Vec<Event>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct KeysQueryResponse {
    pub device_keys: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    pub master_keys: BTreeMap<String, serde_json::Value>,
    pub self_signing_keys: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct KeysClaimResponse {
    pub one_time_keys: BTreeMap<String, BTreeMap<String, BTreeMap<String, serde_json::Value>>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ErrorBody {
    #[serde(deserialize_with = "lenient")]
    pub errcode: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub error: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub retry_after_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fields with the wrong type must read as absent, never fail the whole response.
    #[test]
    fn hostile_event_fields_do_not_break_parsing() {
        let text = r#"{"next_batch":"s1","rooms":{"join":{"!r:x":{"timeline":{"events":[
            {"type":"m.room.message","sender":"@a:x","event_id":"$1","origin_server_ts":"soon",
             "content":{"msgtype":5,"body":{"x":1},"m.relates_to":"nope","m.new_content":[1]},
             "unsigned":{"transaction_id":7,"prev_content":"x"}},
            {"type":7,"sender":null,"content":"not an object","unsigned":3},
            {"type":"m.room.message","sender":"@a:x","event_id":"$2","origin_server_ts":5,
             "content":{"msgtype":"m.text","body":"fine","extra":{"deep":[1,2,3]}}}
        ]}}}}}"#;
        let resp: SyncResponse = serde_json::from_str(text).expect("parses");
        let events = &resp.rooms.join["!r:x"].timeline.events;
        assert_eq!(events.len(), 3);
        assert!(events[0].content.body.is_none() && events[0].content.msgtype.is_none());
        assert_eq!(events[0].origin_server_ts, 0);
        assert_eq!(events[1].kind, "");
        assert_eq!(events[2].content.body.as_deref(), Some("fine"));
    }
}
