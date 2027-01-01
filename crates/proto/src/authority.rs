//! Registry row authority (ADR 0084 §2).
//!
//! Every synced row has exactly one writer: the device the entity says it is
//! on. This module is the one mapping from a row kind and its fields to that
//! device, so the doc replica, the engine host and the peer RPC all agree on
//! who may write a row.
//!
//! Presentation rows (`preferences`, sidebar pins/sections/locations and
//! repository looks) have no authority: they are the UI's state, every engine
//! keeps the copy its own window writes. An unknown kind also answers `None`
//! — an older peer's row must not be treated as somebody's execution fact.

use std::collections::BTreeMap;

use serde_json::Value;

pub const KIND_DEVICES: &str = "devices";
pub const KIND_BOTS: &str = "bots";
pub const KIND_SUBBOTS: &str = "subbots";
pub const KIND_SPACES: &str = "spaces";
pub const KIND_CHATS: &str = "chats";
pub const KIND_SESSIONS: &str = "sessions";
/// A remote spawn's receipt (ADR 0084 §3): the target engine authors it, so
/// its authority is `targetDevice`.
pub const KIND_SPAWN_RECEIPTS: &str = "spawnReceipts";

/// Shared Bot row kinds (design `shared-bot-v1.md`). These live in the
/// owner-owned `shared-bots/<sharedBotId>/` documents, separate from the
/// personal workspace registry. Their writes are guarded by the shared ACL
/// (`shared_bot::check_shared_acl`), not by the per-device authority below.
pub const KIND_SHARED_BOTS: &str = "sharedBots";
pub const KIND_SHARED_BOT_MEMBERS: &str = "sharedBotMembers";
/// Per-device rows under a Shared Bot member (Shared Bot v2 §3.4). These
/// live in the owner's shared document, not in the personal device registry.
pub const KIND_SHARED_BOT_MEMBER_DEVICES: &str = "sharedBotMemberDevices";
pub const KIND_SHARED_MEMBER_PROFILES: &str = "sharedMemberProfiles";
pub const KIND_SHARED_ROOMS: &str = "sharedRooms";
pub const KIND_SHARED_MESSAGES: &str = "sharedMessages";
pub const KIND_SHARED_MEMORY_ENTRIES: &str = "sharedMemoryEntries";
pub const KIND_SHARED_MEMORY_REVISIONS: &str = "sharedMemoryRevisions";
/// Member edit proposals for shared memory (Shared Bot v2 §5). Owner document
/// rows replicated read-only to member replicas.
pub const KIND_SHARED_MEMORY_PROPOSALS: &str = "sharedMemoryProposals";
pub const KIND_SHARED_BOT_LINKS: &str = "sharedBotLinks";

pub const KIND_PREFERENCES: &str = "preferences";
pub const KIND_SIDEBAR_PINS: &str = "sidebarPins";
pub const KIND_SIDEBAR_SECTIONS: &str = "sidebarSections";
pub const KIND_SIDEBAR_LOCATIONS: &str = "sidebarLocations";
pub const KIND_REPOSITORY_LOOKS: &str = "repositoryLooks";

/// The device that owns a row of `kind`, read from its JSON object.
///
/// `devices` owns itself (its `id`); bots, subbots, spaces, chats and sessions
/// belong to the device in their `deviceId`. A row that does not say cannot be
/// attributed, and presentation kinds deliberately have no authority.
pub fn row_authority<'a>(kind: &str, row: &'a Value) -> Option<&'a str> {
    authority(kind, |key| row.get(key).and_then(Value::as_str))
}

/// [`row_authority`] for a [`zeron_doc::RegistryRow`]'s field map.
pub fn fields_authority<'a>(kind: &str, fields: &'a BTreeMap<String, Value>) -> Option<&'a str> {
    authority(kind, |key| fields.get(key).and_then(Value::as_str))
}

fn authority<'a>(kind: &str, field: impl Fn(&str) -> Option<&'a str>) -> Option<&'a str> {
    match kind {
        KIND_DEVICES => field("id"),
        KIND_BOTS | KIND_SUBBOTS | KIND_SPACES | KIND_CHATS | KIND_SESSIONS => field("deviceId"),
        KIND_SPAWN_RECEIPTS => field("targetDevice"),
        _ => None,
    }
}

/// Whether `kind` is presentation state with no authority at all.
pub fn is_presentation(kind: &str) -> bool {
    matches!(
        kind,
        KIND_PREFERENCES
            | KIND_SIDEBAR_PINS
            | KIND_SIDEBAR_SECTIONS
            | KIND_SIDEBAR_LOCATIONS
            | KIND_REPOSITORY_LOOKS
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_execution_kind_names_one_writer() {
        assert_eq!(
            row_authority(KIND_DEVICES, &json!({"id": "machine-a"})),
            Some("machine-a")
        );
        for kind in [
            KIND_BOTS,
            KIND_SUBBOTS,
            KIND_SPACES,
            KIND_CHATS,
            KIND_SESSIONS,
        ] {
            assert_eq!(
                row_authority(kind, &json!({"id": "row", "deviceId": "machine-b"})),
                Some("machine-b"),
                "{kind}"
            );
        }
        assert_eq!(
            row_authority(
                KIND_SPAWN_RECEIPTS,
                &json!({"id": "s", "targetDevice": "machine-b"})
            ),
            Some("machine-b")
        );
    }

    #[test]
    fn presentation_rows_have_none() {
        for kind in [
            KIND_PREFERENCES,
            KIND_SIDEBAR_PINS,
            KIND_SIDEBAR_SECTIONS,
            KIND_SIDEBAR_LOCATIONS,
            KIND_REPOSITORY_LOOKS,
        ] {
            assert!(is_presentation(kind), "{kind}");
            assert_eq!(row_authority(kind, &json!({"deviceId": "machine-b"})), None);
        }
    }

    #[test]
    fn a_row_that_does_not_say_is_not_attributed() {
        assert_eq!(row_authority(KIND_CHATS, &json!({"id": "chat"})), None);
        assert_eq!(
            row_authority("somethingNewer", &json!({"deviceId": "d"})),
            None
        );
        let fields = BTreeMap::from([("deviceId".to_string(), json!("d"))]);
        assert_eq!(fields_authority(KIND_BOTS, &fields), Some("d"));
    }

    #[test]
    fn shared_bot_rows_are_not_personal_registry_facts() {
        for kind in [
            KIND_SHARED_BOTS,
            KIND_SHARED_BOT_MEMBERS,
            KIND_SHARED_BOT_MEMBER_DEVICES,
            KIND_SHARED_MEMBER_PROFILES,
            KIND_SHARED_ROOMS,
            KIND_SHARED_MESSAGES,
            KIND_SHARED_MEMORY_ENTRIES,
            KIND_SHARED_MEMORY_REVISIONS,
            KIND_SHARED_MEMORY_PROPOSALS,
            KIND_SHARED_BOT_LINKS,
        ] {
            assert!(!is_presentation(kind), "{kind}");
            assert_eq!(
                row_authority(kind, &json!({"ownerDeviceId": "owner-device"})),
                None,
                "{kind}"
            );
        }
    }
}
