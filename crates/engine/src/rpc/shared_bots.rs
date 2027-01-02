//! Shared Bot v1 RPC surface: owner/member invites over existing pinned direct
//! peer links, owner-verified profile updates and message submissions, member
//! revocation, pull-only document/memory replica sync (PR 3), and the local
//! read-only `GetSharedBots` / `WatchSharedBots` projection (PR 4), and the
//! PR 5 pre-send preview, device-local outbox, local-bot links, and
//! provenance-wrapped delivery to a local bot. Shared Bot v2 PR 4 adds shared
//! memory edit proposals (`SubmitSharedMemoryProposal`,
//! `DeclineSharedMemoryProposal`, `WithdrawSharedMemoryProposal`) and
//! proposal-bound approval on `ApplySharedMemoryEdit`.

use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zeron_proto::{
    DEFAULT_SHARED_ROOM_ID, DeviceGrant, SharedAction, SharedBot, SharedBotDeviceLinkRequest,
    SharedBotMember, SharedBotMemberDevice, SharedBotRole, SharedBotStatus, SharedMemberProfile,
    SharedBoundaryInput, SharedMemberState, SharedMemoryEntry, SharedMessageKind,
    SharedResourceKind, SharedRoom, SharedSubject, check_shared_acl,
};
use zeron_rpc::{Caller, RpcError, RpcReply, methods};

use super::EngineRpc;
use crate::shared_bots::{
    SharedBotDocumentView, SharedBotSnapshot, SharedBotStore, SharedMessageDraft,
};

fn failed(error: impl std::fmt::Display) -> RpcError {
    RpcError::Failed(error.to_string())
}

fn owner_anchor_from_value(
    value: &Value,
    owner_device_id: &str,
) -> Result<Option<(String, String, Option<DeviceGrant>)>, RpcError> {
    let user_id = optional_str(value, &["ownerUserId", "userId", "ownerUser"])
        .map(str::to_string);
    let grant_value = value
        .get("ownerDeviceGrant")
        .or_else(|| value.get("ownerGrant"))
        .or_else(|| value.get("deviceGrant"))
        .filter(|value| !value.is_null());
    let grant: Option<DeviceGrant> = match grant_value {
        Some(value) => Some(parse_object(value, "ownerDeviceGrant")?),
        None => None,
    };
    if let Some(grant) = grant.as_ref()
        && grant.device_id != owner_device_id
    {
        return Err(RpcError::Failed(format!(
            "shared bots: owner DeviceGrant is for device {:?}, not the authenticated owner device {owner_device_id:?}",
            grant.device_id
        )));
    }
    let user_id = user_id.or_else(|| grant.as_ref().map(|grant| grant.user_id.to_string()));
    let public_key = optional_str(
        value,
        &["ownerDevicePublicKey", "ownerDeviceKey", "devicePublicKey"],
    )
    .map(str::to_string)
    .or_else(|| {
        grant
            .as_ref()
            .map(|grant| grant.device_public_key.clone())
    });
    match (user_id, public_key) {
        (Some(user_id), Some(public_key)) => Ok(Some((user_id, public_key, grant))),
        _ => Ok(None),
    }
}

fn owner_anchor_from_response(
    response: &Value,
    owner_device_id: &str,
) -> Result<Option<(String, String, Option<DeviceGrant>)>, RpcError> {
    if let Some(anchor) = owner_anchor_from_value(response, owner_device_id)? {
        return Ok(Some(anchor));
    }
    if let Some(release) = response.get("release")
        && let Some(anchor) = owner_anchor_from_value(release, owner_device_id)?
    {
        return Ok(Some(anchor));
    }
    Ok(None)
}

fn require_local() -> Result<(), RpcError> {
    match zeron_rpc::caller() {
        Caller::Local => Ok(()),
        _ => Err(RpcError::Failed(
            "shared bot management is only answered on this device's own app".into(),
        )),
    }
}

fn required_str(params: &Value, keys: &[&str]) -> Result<String, RpcError> {
    for key in keys {
        if let Some(value) = params.get(*key).and_then(Value::as_str) {
            let value = value.trim();
            if !value.is_empty() {
                return Ok(value.to_string());
            }
        }
    }
    Err(RpcError::BadParams(format!(
        "missing {}",
        keys.join(" / ")
    )))
}

fn optional_str<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        params
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn parse_object<T: DeserializeOwned>(value: &Value, what: &str) -> Result<T, RpcError> {
    serde_json::from_value(value.clone())
        .map_err(|error| RpcError::BadParams(format!("{what}: {error}")))
}

fn parse_datetime(value: &Value, what: &str) -> Result<DateTime<Utc>, RpcError> {
    if let Some(text) = value.as_str() {
        return DateTime::parse_from_rfc3339(text)
            .map(|parsed| parsed.with_timezone(&Utc))
            .map_err(|error| RpcError::BadParams(format!("{what}: {error}")));
    }
    if let Some(number) = value.as_i64() {
        let parsed = if number.abs() >= 100_000_000_000 {
            Utc.timestamp_millis_opt(number).single()
        } else {
            Utc.timestamp_opt(number, 0).single()
        };
        return parsed.ok_or_else(|| RpcError::BadParams(format!("{what}: invalid timestamp")));
    }
    parse_object(value, what)
}

/// The draft field is accepted either nested under `draft` or at the top
/// level, preserving explicit claims so they can be checked (never silently
/// rewritten) against the authenticated member/device.
fn draft_field<'a>(params: &'a Value, draft: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    draft
        .and_then(|draft| draft.get(key))
        .filter(|value| !value.is_null())
        .or_else(|| params.get(key).filter(|value| !value.is_null()))
}

fn draft_string<'a>(
    params: &'a Value,
    draft: Option<&'a Value>,
    keys: &[&str],
) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        draft_field(params, draft, key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn reject_claim(key: &str, claimed: &str, expected: &str, peer_device: &str) -> RpcError {
    RpcError::Failed(format!(
        "shared bots: {key} {claimed:?} is not bound to the authenticated member {expected:?} on peer device {peer_device:?}"
    ))
}

fn check_claimed_member(
    params: &Value,
    draft: Option<&Value>,
    expected_member: &str,
    expected_device: &str,
) -> Result<(), RpcError> {
    for key in ["memberId", "authorMemberId", "targetMemberId"] {
        if let Some(claimed) = draft_string(params, draft, &[key])
            && claimed != expected_member
        {
            return Err(reject_claim(key, claimed, expected_member, expected_device));
        }
    }
    for key in ["authorDeviceId", "peerDeviceId"] {
        if let Some(claimed) = draft_string(params, draft, &[key])
            && claimed != expected_device
        {
            return Err(reject_claim(key, claimed, expected_member, expected_device));
        }
    }
    Ok(())
}

fn parse_draft(
    params: &Value,
    expected_member: &str,
    expected_device: &str,
) -> Result<SharedMessageDraft, RpcError> {
    let draft_value = params.get("draft").filter(|value| value.is_object());
    check_claimed_member(params, draft_value, expected_member, expected_device)?;
    let room_id = draft_string(params, draft_value, &["roomId"])
        .ok_or_else(|| RpcError::BadParams("a shared message needs a roomId".into()))?;
    let author_member_id = draft_string(params, draft_value, &["authorMemberId"])
        .unwrap_or(expected_member)
        .to_string();
    let author_device_id = draft_string(params, draft_value, &["authorDeviceId"])
        .unwrap_or(expected_device)
        .to_string();
    let kind = match draft_field(params, draft_value, "kind") {
        None => SharedMessageKind::User,
        Some(value) => parse_object(value, "kind")?,
    };
    let text = draft_field(params, draft_value, "text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let reply_to = draft_string(params, draft_value, &["replyTo"]).map(str::to_string);
    let created_at = match draft_field(params, draft_value, "createdAt") {
        Some(value) => parse_datetime(value, "createdAt")?,
        None => Utc::now(),
    };
    Ok(SharedMessageDraft {
        room_id: room_id.to_string(),
        author_member_id,
        author_device_id,
        kind,
        text,
        reply_to,
        created_at,
    })
}

/// Parse a member's outbox draft. The target room is supplied as `roomId`;
/// v1 peers that omit it fall back to the default `shared` room.
fn parse_outbox_draft(
    params: &Value,
    expected_member: &str,
    expected_device: &str,
) -> Result<SharedMessageDraft, RpcError> {
    let draft_value = params
        .get("draft")
        .or_else(|| params.get("payload"))
        .filter(|value| value.is_object());
    check_claimed_member(params, draft_value, expected_member, expected_device)?;
    let room_id = draft_string(params, draft_value, &["roomId"])
        .unwrap_or(DEFAULT_SHARED_ROOM_ID)
        .to_string();
    let author_member_id = draft_string(params, draft_value, &["authorMemberId"])
        .unwrap_or(expected_member)
        .to_string();
    let author_device_id = draft_string(params, draft_value, &["authorDeviceId"])
        .unwrap_or(expected_device)
        .to_string();
    let kind = match draft_field(params, draft_value, "kind") {
        None => SharedMessageKind::User,
        Some(value) => parse_object(value, "kind")?,
    };
    let text = draft_field(params, draft_value, "text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let reply_to = draft_string(params, draft_value, &["replyTo"]).map(str::to_string);
    let created_at = match draft_field(params, draft_value, "createdAt") {
        Some(value) => parse_datetime(value, "createdAt")?,
        None => Utc::now(),
    };
    Ok(SharedMessageDraft {
        room_id,
        author_member_id,
        author_device_id,
        kind,
        text,
        reply_to,
        created_at,
    })
}

fn parse_profile(params: &Value, expected_member: &str) -> Result<SharedMemberProfile, RpcError> {
    let profile_value = params.get("profile").filter(|value| value.is_object());
    if let Some(claimed) = optional_str(params, &["memberId"])
        && claimed != expected_member
    {
        return Err(reject_claim(
            "memberId",
            claimed,
            expected_member,
            "the authenticated device",
        ));
    }
    if let Some(value) = profile_value
        && let Some(claimed) = optional_str(value, &["memberId"])
        && claimed != expected_member
    {
        return Err(reject_claim(
            "profile.memberId",
            claimed,
            expected_member,
            "the authenticated device",
        ));
    }
    let field = |key: &str| {
        profile_value
            .and_then(|profile| profile.get(key))
            .filter(|value| !value.is_null())
            .or_else(|| params.get(key).filter(|value| !value.is_null()))
    };
    let display_name = field("displayName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let optional = |key: &str| {
        field(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let updated_at = match field("updatedAt") {
        Some(value) => parse_datetime(value, "updatedAt")?,
        None => Utc::now(),
    };
    Ok(SharedMemberProfile {
        member_id: expected_member.to_string(),
        display_name,
        model: optional("model"),
        harness: optional("harness"),
        reasoning: optional("reasoning"),
        updated_at,
    })
}

fn require_active_member(member: &SharedBotMember) -> Result<(), RpcError> {
    match member.state {
        SharedMemberState::Active => Ok(()),
        SharedMemberState::Revoked => Err(RpcError::Failed(format!(
            "shared bots: member {:?} is revoked",
            member.member_id
        ))),
        SharedMemberState::Invited => Err(RpcError::Failed(format!(
            "shared bots: member {:?} is not active yet",
            member.member_id
        ))),
    }
}

fn require_active_member_device(device: &SharedBotMemberDevice) -> Result<(), RpcError> {
    match device.state {
        SharedMemberState::Active => Ok(()),
        SharedMemberState::Revoked => Err(RpcError::Failed(format!(
            "shared bots: device {:?} is revoked",
            device.device_id
        ))),
        SharedMemberState::Invited => Err(RpcError::Failed(format!(
            "shared bots: device {:?} is not active yet",
            device.device_id
        ))),
    }
}

fn check_local_member_active(
    membership: &crate::shared_bots::LocalSharedMembership,
) -> Result<(), RpcError> {
    if membership.state == SharedMemberState::Revoked {
        return Err(RpcError::Failed(format!(
            "shared bots: member {:?} is revoked; submissions are stopped",
            membership.member_id
        )));
    }
    if membership.state != SharedMemberState::Active {
        return Err(RpcError::Failed(format!(
            "shared bots: member {:?} is not active yet",
            membership.member_id
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SharedBotsSnapshot {
    shared_bots: Vec<SharedBotDocumentView>,
}

fn shared_bots_snapshot(store: &SharedBotStore) -> Result<SharedBotsSnapshot, RpcError> {
    Ok(SharedBotsSnapshot {
        shared_bots: store.documents().map_err(failed)?,
    })
}

const MEMORY_DIFF_LINE_CAP: usize = 400;

/// The same line-oriented diff shape the tool and workflow update views draw.
/// Shared memory text is literal data, so every line carries it verbatim.
fn shared_memory_diff(old: &str, new: &str) -> Value {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(old, new);
    let mut lines: Vec<Value> = Vec::new();
    let (mut added, mut removed, mut more) = (0usize, 0usize, 0usize);
    for group in diff.grouped_ops(3) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let (o, n) = (first.old_range().start, first.new_range().start);
        let (ol, nl) = (last.old_range().end - o, last.new_range().end - n);
        let header = json!({
            "kind": "hunk",
            "old": Value::Null,
            "new": Value::Null,
            "text": format!("@@ -{},{ol} +{},{nl} @@", o + 1, n + 1),
        });
        if lines.len() < MEMORY_DIFF_LINE_CAP {
            lines.push(header);
        } else {
            more += 1;
        }
        for op in &group {
            for change in diff.iter_changes(op) {
                let text = change.value().trim_end_matches(['\n', '\r']).to_string();
                let (kind, old, new) = match change.tag() {
                    ChangeTag::Equal => (
                        " ",
                        change.old_index().map(|i| i + 1),
                        change.new_index().map(|i| i + 1),
                    ),
                    ChangeTag::Delete => {
                        removed += 1;
                        ("-", change.old_index().map(|i| i + 1), None)
                    }
                    ChangeTag::Insert => {
                        added += 1;
                        ("+", None, change.new_index().map(|i| i + 1))
                    }
                };
                let line = json!({
                    "kind": kind,
                    "old": old,
                    "new": new,
                    "text": text,
                });
                if lines.len() < MEMORY_DIFF_LINE_CAP {
                    lines.push(line);
                } else {
                    more += 1;
                }
            }
        }
    }
    json!({
        "added": added,
        "removed": removed,
        "more": more,
        "lines": lines,
    })
}

fn memory_body(params: &Value) -> Result<String, RpcError> {
    if let Some(body) = params.get("body").and_then(Value::as_str) {
        return Ok(body.to_string());
    }
    if let Some(body) = params.get("text").and_then(Value::as_str) {
        return Ok(body.to_string());
    }
    Err(RpcError::BadParams("missing body".into()))
}

fn memory_proposal_fields(
    params: &Value,
) -> Result<(String, String, String, Option<u64>, String), RpcError> {
    let idempotency_key = required_str(params, &["idempotencyKey"])?;
    let key = required_str(params, &["key"])?;
    let body = memory_body(params)?;
    let base_revision = match params.get("baseRevision") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|text| text.parse::<u64>().ok()))
                .ok_or_else(|| {
                    RpcError::BadParams("baseRevision must be a non-negative integer".into())
                })?,
        ),
    }
    .filter(|revision| *revision > 0);
    let note = match params.get("note") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(note)) => note.clone(),
        Some(_) => return Err(RpcError::BadParams("note must be a string".into())),
    };
    Ok((key, body, idempotency_key, base_revision, note))
}

fn redact_memory_proposal_text(text: &str) -> Result<String, RpcError> {
    crate::shared_redaction::SharedRedactionFilter::global()
        .filter_for_send(SharedBoundaryInput::user(text))
        .map(|redacted| redacted.payload.text)
        .map_err(failed)
}

fn require_owner_approval(params: &Value) -> Result<(), RpcError> {
    if params.get("approved").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(RpcError::Failed(
        "shared bots: a shared memory edit is only committed after the owner approves the previewed diff"
            .into(),
    ))
}

impl EngineRpc {
    /// Resolve this device's owner subject for one Shared Bot, refusing member
    /// pull-only replicas with an explicit read-only error.
    fn local_memory_owner_subject(&self, shared_bot_id: &str) -> Result<SharedSubject, RpcError> {
        if self
            .shared_bots
            .is_local_owner(shared_bot_id)
            .map_err(failed)?
        {
            return self
                .shared_bots
                .owner_subject(shared_bot_id)
                .map_err(failed);
        }
        let replica = self
            .shared_bots
            .documents()
            .map_err(failed)?
            .into_iter()
            .find(|doc| doc.id == shared_bot_id)
            .is_some_and(|doc| doc.replica);
        if replica {
            return Err(RpcError::Failed(format!(
                "shared bots: shared bot {shared_bot_id:?} is a pull-only replica on this device; only its owner device may edit shared memory"
            )));
        }
        Err(RpcError::Failed(format!(
            "shared bots: shared bot {shared_bot_id:?} does not exist or is not owned by this device"
        )))
    }

    /// Resolve the local owner subject for owner-only room management, with
    /// explicit errors for a pull-only member replica or missing bot.
    fn shared_room_owner_subject(&self, shared_bot_id: &str) -> Result<SharedSubject, RpcError> {
        if self
            .shared_bots
            .is_local_owner(shared_bot_id)
            .map_err(failed)?
        {
            return self
                .shared_bots
                .owner_subject(shared_bot_id)
                .map_err(failed);
        }
        let replica = self
            .shared_bots
            .documents()
            .map_err(failed)?
            .into_iter()
            .find(|doc| doc.id == shared_bot_id)
            .is_some_and(|doc| doc.replica);
        if replica {
            return Err(RpcError::Failed(format!(
                "shared bots: shared bot {shared_bot_id:?} is a pull-only replica on this device; only its owner device may manage shared rooms"
            )));
        }
        Err(RpcError::Failed(format!(
            "shared bots: shared bot {shared_bot_id:?} does not exist or is not owned by this device"
        )))
    }

    /// `CreateSharedBot {sharedBotId, title?, shareMessages?, shareMemory?}` →
    /// the created `SharedBot`. Local app only: this device is the owner.
    fn create_shared_bot(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId", "id"])?;
        let title = optional_str(&params, &["title", "name"])
            .map(str::to_string)
            .unwrap_or_else(|| shared_bot_id.clone());
        let owner_member_id = optional_str(&params, &["ownerMemberId", "memberId"])
            .map(str::to_string)
            .unwrap_or_else(|| "owner".to_string());
        let share_messages = params
            .get("shareMessages")
            .or_else(|| params.get("share_messages"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let share_memory = params
            .get("shareMemory")
            .or_else(|| params.get("share_memory"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let this_device = self.doc_host.device_id().to_string();
        let now = Utc::now();
        let owner_member = SharedBotMember {
            shared_bot_id: shared_bot_id.clone(),
            member_id: owner_member_id.clone(),
            peer_device_id: this_device.clone(),
            user_id: None,
            role: SharedBotRole::Owner,
            state: SharedMemberState::Active,
            joined_at: Some(now),
            revoked_at: None,
        };
        let owner_device = SharedBotMemberDevice {
            shared_bot_id: shared_bot_id.clone(),
            member_id: owner_member_id.clone(),
            user_id: None,
            device_id: this_device.clone(),
            device_public_key: None,
            state: SharedMemberState::Active,
            grant_id: None,
            linked_at: Some(now),
            revoked_at: None,
            approved_by_device_id: None,
            legacy: false,
        };
        let owner = SharedSubject::from_member_device(&owner_member, &owner_device);
        let bot = SharedBot {
            id: shared_bot_id,
            title,
            owner_member_id,
            owner_device_id: this_device,
            status: SharedBotStatus::Active,
            share_messages,
            share_memory,
        };
        let created = self
            .shared_bots
            .create_shared_bot(&owner, bot)
            .map_err(failed)?;
        RpcReply::value(&created)
    }

    /// `CreateSharedRoom {sharedBotId, roomId, title}` → the created
    /// `SharedRoom`. Local owner only.
    fn create_shared_room(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let room_id = required_str(&params, &["roomId", "id"])?;
        let title = optional_str(&params, &["title", "name"])
            .map(str::to_string)
            .unwrap_or_else(|| room_id.clone());
        let owner = self.shared_room_owner_subject(&shared_bot_id)?;
        let room = self
            .shared_bots
            .create_room(&owner, &shared_bot_id, &room_id, &title)
            .map_err(failed)?;
        RpcReply::value(&room)
    }

    /// `UpdateSharedRoom {sharedBotId, roomId, title}` → the renamed
    /// `SharedRoom`. Local owner only.
    fn update_shared_room(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let room_id = required_str(&params, &["roomId", "id"])?;
        let title = required_str(&params, &["title", "name"])?;
        let owner = self.shared_room_owner_subject(&shared_bot_id)?;
        let room = self
            .shared_bots
            .update_room(&owner, &shared_bot_id, &room_id, &title)
            .map_err(failed)?;
        RpcReply::value(&room)
    }

    /// `SetSharedRoomArchived {sharedBotId, roomId, archived?}` → the updated
    /// `SharedRoom`. Local owner only; `archived` defaults to true.
    fn set_shared_room_archived(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let room_id = required_str(&params, &["roomId", "id"])?;
        let archived = params
            .get("archived")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let owner = self.shared_room_owner_subject(&shared_bot_id)?;
        let room = self
            .shared_bots
            .set_room_archived(&owner, &shared_bot_id, &room_id, archived)
            .map_err(failed)?;
        RpcReply::value(&room)
    }

    /// `GetSharedBots {}`: this device's local Shared Bot documents, read once.
    pub(super) fn get_shared_bots(&self) -> Result<RpcReply, RpcError> {
        require_local()?;
        let snapshot = shared_bots_snapshot(&self.shared_bots)?;
        RpcReply::value(&snapshot)
    }

    /// `WatchSharedBots {}`: the current local Shared Bot documents first, then
    /// a fresh frame whenever any document, link, or membership changes. The
    /// store is shared by local writes and the member replica sync loop, so the
    /// lightweight poll sees both without another event bus.
    pub(super) fn watch_shared_bots(&self) -> Result<RpcReply, RpcError> {
        require_local()?;
        let first = shared_bots_snapshot(&self.shared_bots)?;
        let first_json = serde_json::to_value(&first).map_err(failed)?;
        let store = self.shared_bots.clone();
        let mut tick = tokio::time::interval(Duration::from_millis(150));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        Ok(RpcReply::Stream(Box::pin(futures::stream::unfold(
            (store, first_json, tick, false),
            |(store, last, mut tick, emitted)| async move {
                if !emitted {
                    return Some((last.clone(), (store, last, tick, true)));
                }
                loop {
                    tick.tick().await;
                    let Ok(snapshot) = shared_bots_snapshot(&store) else {
                        continue;
                    };
                    let Ok(value) = serde_json::to_value(&snapshot) else {
                        continue;
                    };
                    if value != last {
                        return Some((value.clone(), (store, value, tick, true)));
                    }
                }
            },
        ))))
    }

    /// `PreviewSharedMessage`: run the sender-boundary redaction pass without
    /// writing anything (no outbox row, no idempotency key consumed). A blocked
    /// pass returns a value with `blocked: true` so the person can inspect the
    /// local preview and edit; it is never sent.
    fn preview_shared_message(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let self_device = self.doc_host.device_id().to_string();
        let (expected_member, expected_device) = if let Some(membership) = self
            .shared_bots
            .local_membership(&shared_bot_id)
            .map_err(failed)?
        {
            check_local_member_active(&membership)?;
            (membership.member_id, self_device)
        } else if self
            .shared_bots
            .is_local_owner(&shared_bot_id)
            .map_err(failed)?
        {
            let owner = self
                .shared_bots
                .owner_subject(&shared_bot_id)
                .map_err(failed)?;
            (owner.member_id, owner.peer_device_id)
        } else {
            return Err(RpcError::Failed(format!(
                "shared bots: no local membership for {shared_bot_id:?}"
            )));
        };
        let draft = parse_outbox_draft(&params, &expected_member, &expected_device)?;
        let filter = crate::shared_redaction::SharedRedactionFilter::global();
        match filter.filter_draft_for_send(&draft) {
            Ok(filtered) => RpcReply::value(&json!({
                "sharedBotId": shared_bot_id,
                "allowed": true,
                "blocked": false,
                "preview": filtered.payload.text,
                "payload": filtered.payload,
                "redacted": filtered.redacted,
                "requiresConfirmation": filtered.requires_confirmation,
                "notice": filtered.notice,
            })),
            Err(blocked) => RpcReply::value(&json!({
                "sharedBotId": shared_bot_id,
                "allowed": false,
                "blocked": true,
                "preview": blocked.preview,
                "payload": Value::Null,
                "redacted": false,
                "requiresConfirmation": true,
                "notice": blocked.notice,
                "error": blocked.to_string(),
            })),
        }
    }

    /// `EnqueueSharedOutboxItem`: redact and store one pending submission in
    /// this member device's outbox. A blocked redaction writes nothing and
    /// consumes no idempotency key. Repeating the same key returns the
    /// existing row.
    fn enqueue_shared_outbox_item(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let draft_value = params
            .get("draft")
            .or_else(|| params.get("payload"))
            .filter(|value| value.is_object());
        let idempotency_key = draft_string(&params, draft_value, &["idempotencyKey", "key"])
            .ok_or_else(|| {
                RpcError::BadParams("an outbox item needs an idempotency key".into())
            })?
            .to_string();
        let membership = self
            .shared_bots
            .local_membership(&shared_bot_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "shared bots: no local membership for {shared_bot_id:?}"
                ))
            })?;
        check_local_member_active(&membership)?;
        let self_device = self.doc_host.device_id().to_string();
        let draft = parse_outbox_draft(&params, &membership.member_id, &self_device)?;
        let filter = crate::shared_redaction::SharedRedactionFilter::global();
        let item = self
            .shared_bots
            .enqueue_outbox_with_filter(&shared_bot_id, &idempotency_key, &draft, &filter)
            .map_err(failed)?;
        RpcReply::value(&item)
    }

    /// `ListSharedOutbox`: this device's local outbox rows, optionally for one
    /// Shared Bot.
    fn list_shared_outbox(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let mut items = Vec::new();
        if let Some(shared_bot_id) = optional_str(&params, &["sharedBotId", "botId"]) {
            items.extend(self.shared_bots.outbox(shared_bot_id).map_err(failed)?);
        } else {
            for bot in self.shared_bots.list().map_err(failed)? {
                items.extend(self.shared_bots.outbox(&bot.id).map_err(failed)?);
            }
        }
        RpcReply::value(&json!({ "items": items }))
    }

    /// `FlushSharedOutbox`: submit pending local rows to the owner over the
    /// pinned direct link. Owner-offline errors leave rows pending; accepted
    /// rows record the owner's committed message and the replica is refreshed.
    async fn flush_shared_outbox(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let requested = optional_str(&params, &["sharedBotId", "botId"]).map(str::to_string);
        let selected = self
            .shared_bots
            .local_memberships()
            .map_err(failed)?
            .into_iter()
            .filter(|membership| {
                requested
                    .as_deref()
                    .map_or(true, |id| membership.shared_bot_id == id)
            })
            .collect::<Vec<_>>();
        let sync = self.shared_bot_sync.as_ref().ok_or_else(|| {
            RpcError::Failed("shared bots: sync is not running on this device".into())
        })?;
        let mut accepted = 0usize;
        let mut items = Vec::new();
        for membership in selected {
            let count = sync
                .flush_outbox_once(&membership)
                .await
                .map_err(failed)?;
            accepted += count;
            if count > 0
                && let Err(error) = sync.pull_once(&membership).await
            {
                tracing::debug!(
                    shared_bot = %membership.shared_bot_id,
                    owner = %membership.owner_device_id,
                    %error,
                    "shared bots: refresh after outbox flush did not complete"
                );
            }
            items.extend(
                self.shared_bots
                    .outbox(&membership.shared_bot_id)
                    .map_err(failed)?,
            );
        }
        RpcReply::value(&json!({
            "accepted": accepted,
            "items": items,
        }))
    }

    /// `DiscardSharedOutboxItem`: withdraw one local outbox row.
    fn discard_shared_outbox_item(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let idempotency_key = optional_str(&params, &["idempotencyKey", "key"])
            .ok_or_else(|| {
                RpcError::BadParams("an outbox item needs an idempotency key".into())
            })?
            .to_string();
        let removed = self
            .shared_bots
            .discard_outbox_item(&shared_bot_id, &idempotency_key)
            .map_err(failed)?;
        RpcReply::value(&json!({
            "removed": removed,
            "sharedBotId": shared_bot_id,
            "idempotencyKey": idempotency_key,
        }))
    }

    /// `LinkSharedBot`: bind a Shared Bot to a local bot on this device. The
    /// link is device-local and never enters the shared document.
    fn link_shared_bot(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let local_bot_id = optional_str(&params, &["localBotId", "botId"])
            .ok_or_else(|| {
                RpcError::Failed("shared bots: a local bot link needs a local bot id".into())
            })?
            .to_string();
        let bot = self
            .workspace
            .bot(&local_bot_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "shared bots: local bot {local_bot_id:?} does not exist"
                ))
            })?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it cannot follow a Shared Bot",
                bot.id
            )));
        }
        let link = self
            .shared_bots
            .link_local_bot(&shared_bot_id, &local_bot_id, Utc::now())
            .map_err(failed)?;
        RpcReply::value(&link)
    }

    /// `UnlinkSharedBot`: remove one device-local SharedBotLink.
    fn unlink_shared_bot(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let local_bot_id = optional_str(&params, &["localBotId", "botId"])
            .ok_or_else(|| {
                RpcError::Failed("shared bots: a local bot link needs a local bot id".into())
            })?
            .to_string();
        let removed = self
            .shared_bots
            .unlink_local_bot(&shared_bot_id, &local_bot_id)
            .map_err(failed)?;
        RpcReply::value(&json!({
            "removed": removed,
            "sharedBotId": shared_bot_id,
            "localBotId": local_bot_id,
        }))
    }

    /// `SendSharedMessageToLocalBot`: explicitly pass one shared-log message to
    /// a linked local bot. The message is wrapped in a provenance quote and
    /// queued in a chat of that bot; it never becomes a system/developer
    /// instruction, and nothing in it is fetched or executed here.
    fn send_shared_message_to_local_bot(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let shared_bot = self
            .shared_bots
            .bot(&shared_bot_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "shared bots: shared bot {shared_bot_id:?} does not exist"
                ))
            })?;
        let message_id = optional_str(&params, &["messageId", "id"]);
        let seq = params.get("seq").and_then(Value::as_u64);
        if message_id.is_none() && seq.is_none() {
            return Err(RpcError::BadParams("missing messageId / seq".into()));
        }
        let messages = self.shared_bots.messages(&shared_bot_id).map_err(failed)?;
        let message = match (message_id, seq) {
            (Some(id), _) => messages.iter().find(|message| message.id == id).cloned(),
            (None, Some(seq)) => messages
                .iter()
                .find(|message| message.seq == seq)
                .cloned(),
            _ => None,
        }
        .ok_or_else(|| {
            RpcError::Failed(format!(
                "shared bots: no shared message in {shared_bot_id:?} matches that id"
            ))
        })?;
        let sender = self
            .shared_bots
            .member(&shared_bot_id, &message.author_member_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "shared bots: sender member {:?} is not in the shared bot",
                    message.author_member_id
                ))
            })?;
        let sender_display_name = self
            .shared_bots
            .profiles(&shared_bot_id)
            .map_err(failed)?
            .into_iter()
            .find(|profile| profile.member_id == sender.member_id)
            .map(|profile| profile.display_name);
        let local_member_id = match self
            .shared_bots
            .local_membership(&shared_bot_id)
            .map_err(failed)?
        {
            Some(membership) => membership.member_id,
            None => self
                .shared_bots
                .owner_subject(&shared_bot_id)
                .map(|owner| owner.member_id)
                .unwrap_or_else(|_| shared_bot.owner_member_id.clone()),
        };
        let links = self.shared_bots.links(&shared_bot_id).map_err(failed)?;
        let local_bot_id = if let Some(requested) = optional_str(&params, &["localBotId"]) {
            if !links.iter().any(|link| link.local_bot_id == requested) {
                return Err(RpcError::Failed(
                    "shared bots: no local bot is linked to this Shared Bot".into(),
                ));
            }
            requested.to_string()
        } else {
            links
                .first()
                .map(|link| link.local_bot_id.clone())
                .ok_or_else(|| {
                    RpcError::Failed(
                        "shared bots: no local bot is linked to this Shared Bot".into(),
                    )
                })?
        };
        let bot = self
            .workspace
            .bot(&local_bot_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "shared bots: local bot {local_bot_id:?} does not exist"
                ))
            })?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it takes no turns",
                bot.id
            )));
        }
        let chat_id = match optional_str(&params, &["chatId"]) {
            Some(chat_id) => {
                let Some(existing) = self
                    .workspace
                    .chat(chat_id)
                    .map_err(failed)?
                    .filter(|chat| chat.is_bot_user_chat_of(&bot))
                else {
                    return Err(RpcError::Failed(format!(
                        "chat {chat_id} is not a conversation of bot {}",
                        bot.id
                    )));
                };
                if existing.archived {
                    return Err(RpcError::Failed(format!(
                        "chat {chat_id} is archived: it takes no turns"
                    )));
                }
                chat_id.to_string()
            }
            None => self.make_bot_chat(&bot, None, None, None)?,
        };
        let prompt = crate::shared_quote::format_shared_message_quote(
            &shared_bot,
            &sender,
            sender_display_name.as_deref(),
            &local_member_id,
            &message,
            Utc::now(),
        );
        let queue_id = self
            .doc_host
            .queue_message(&chat_id, &prompt, Vec::new())
            .map_err(failed)?;
        RpcReply::value(&json!({
            "sharedBotId": shared_bot_id,
            "messageId": message.id,
            "localBotId": local_bot_id,
            "chatId": chat_id,
            "queueId": queue_id,
            "prompt": prompt,
        }))
    }

    /// `PreviewSharedMemoryEdit`: compute the exact before/after changes and
    /// line diff for one shared memory edit without writing anything. Local
    /// owner app only.
    fn preview_shared_memory_edit(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let key = required_str(&params, &["key"])?;
        let body = memory_body(&params)?;
        let _owner = self.local_memory_owner_subject(&shared_bot_id)?;
        let entries = self
            .shared_bots
            .memory_entries(&shared_bot_id)
            .map_err(failed)?;
        let current = entries.into_iter().find(|entry| entry.key == key);
        let before = current.as_ref().map(|entry| entry.body.clone());
        let base_revision = current.as_ref().map(|entry| entry.revision);
        let proposed_revision = base_revision.map_or(1, |revision| revision + 1);
        let is_new = current.is_none();
        let changed = before.as_deref() != Some(body.as_str());
        let has_changes = is_new || changed;
        let changes = vec![json!({
            "item": "body",
            "changed": changed,
            "status": if changed { "changed" } else { "unchanged" },
            "before": before,
            "after": body,
        })];
        let diff = shared_memory_diff(before.as_deref().unwrap_or(""), &body);
        RpcReply::value(&json!({
            "sharedBotId": shared_bot_id,
            "key": key,
            "isNew": is_new,
            "changed": changed,
            "hasChanges": has_changes,
            "baseRevision": base_revision,
            "proposedRevision": proposed_revision,
            "changes": changes,
            "diff": diff,
            "requiresApproval": true,
        }))
    }

    /// `ApplySharedMemoryEdit`: commit one previewed edit after the owner's
    /// explicit approval. Never reachable by an agent, peer, or model tool
    /// call; a stale preview (baseRevision mismatch) is refused so the owner
    /// must review the new diff first.
    fn apply_shared_memory_edit(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        require_owner_approval(&params)?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let key = required_str(&params, &["key"])?;
        let body = memory_body(&params)?;
        let owner = self.local_memory_owner_subject(&shared_bot_id)?;
        let entries = self
            .shared_bots
            .memory_entries(&shared_bot_id)
            .map_err(failed)?;
        let current = entries.into_iter().find(|entry| entry.key == key);
        let base_revision = current.as_ref().map(|entry| entry.revision);
        if let Some(expected) = params.get("baseRevision").and_then(Value::as_u64)
            && expected != base_revision.unwrap_or(0)
        {
            return Err(RpcError::Failed(
                "shared bots: shared memory changed since the preview; review the diff again"
                    .into(),
            ));
        }
        let before = current.as_ref().map(|entry| entry.body.clone());
        let revision = base_revision.map_or(1, |revision| revision + 1);
        let entry = SharedMemoryEntry {
            key,
            body,
            revision,
            updated_at: Utc::now(),
        };
        let proposal_id = optional_str(&params, &["proposalId"]).map(str::to_string);
        let (entry, accepted_proposal) = if let Some(proposal_id) = proposal_id.as_deref() {
            let (entry, proposal) = self
                .shared_bots
                .apply_memory_proposal(&owner, &shared_bot_id, entry, proposal_id)
                .map_err(failed)?;
            (entry, Some(proposal))
        } else {
            let entry = self
                .shared_bots
                .write_memory_entry(&owner, &shared_bot_id, entry)
                .map_err(failed)?;
            (entry, None)
        };
        let changed = before.as_deref() != Some(entry.body.as_str());
        let changes = vec![json!({
            "item": "body",
            "changed": changed,
            "status": if changed { "changed" } else { "unchanged" },
            "before": before,
            "after": entry.body,
        })];
        let diff = shared_memory_diff(before.as_deref().unwrap_or(""), &entry.body);
        let mut response = json!({
            "sharedBotId": shared_bot_id,
            "entry": entry,
            "changes": changes,
            "diff": diff,
            "approved": true,
        });
        if let Some(proposal) = accepted_proposal {
            response["proposal"] =
                serde_json::to_value(proposal).map_err(failed)?;
        }
        RpcReply::value(&response)
    }

    /// `RollbackSharedMemoryEntry`: restore a retained revision as a new
    /// monotonic revision, after explicit owner approval. Local owner app only.
    fn rollback_shared_memory_entry(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        require_owner_approval(&params)?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let key = required_str(&params, &["key"])?;
        let revision = params
            .get("revision")
            .and_then(Value::as_u64)
            .ok_or_else(|| RpcError::BadParams("missing revision".into()))?;
        let owner = self.local_memory_owner_subject(&shared_bot_id)?;
        let entry = self
            .shared_bots
            .rollback_memory_entry(&owner, &shared_bot_id, &key, revision)
            .map_err(failed)?;
        RpcReply::value(&json!({
            "sharedBotId": shared_bot_id,
            "entry": entry,
            "approved": true,
        }))
    }

    /// `SendSharedMemoryEntryToLocalBot`: explicitly pass one shared memory
    /// entry to a linked local bot, wrapped as provenance-tagged untrusted
    /// quoted data. It never becomes a system/developer instruction and never
    /// writes shared memory.
    fn send_shared_memory_entry_to_local_bot(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let key = required_str(&params, &["key"])?;
        let shared_bot = self
            .shared_bots
            .bot(&shared_bot_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "shared bots: shared bot {shared_bot_id:?} does not exist"
                ))
            })?;
        let entry = self
            .shared_bots
            .memory_entries(&shared_bot_id)
            .map_err(failed)?
            .into_iter()
            .find(|entry| entry.key == key)
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "shared bots: no shared memory entry {key:?} in {shared_bot_id:?}"
                ))
            })?;
        let local_member_id = match self
            .shared_bots
            .local_membership(&shared_bot_id)
            .map_err(failed)?
        {
            Some(membership) => membership.member_id,
            None => self
                .shared_bots
                .owner_subject(&shared_bot_id)
                .map(|owner| owner.member_id)
                .unwrap_or_else(|_| shared_bot.owner_member_id.clone()),
        };
        let links = self.shared_bots.links(&shared_bot_id).map_err(failed)?;
        let local_bot_id = if let Some(requested) = optional_str(&params, &["localBotId"]) {
            if !links.iter().any(|link| link.local_bot_id == requested) {
                return Err(RpcError::Failed(
                    "shared bots: no local bot is linked to this Shared Bot".into(),
                ));
            }
            requested.to_string()
        } else {
            links
                .first()
                .map(|link| link.local_bot_id.clone())
                .ok_or_else(|| {
                    RpcError::Failed(
                        "shared bots: no local bot is linked to this Shared Bot".into(),
                    )
                })?
        };
        let bot = self
            .workspace
            .bot(&local_bot_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "shared bots: local bot {local_bot_id:?} does not exist"
                ))
            })?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it takes no turns",
                bot.id
            )));
        }
        let chat_id = match optional_str(&params, &["chatId"]) {
            Some(chat_id) => {
                let Some(existing) = self
                    .workspace
                    .chat(chat_id)
                    .map_err(failed)?
                    .filter(|chat| chat.is_bot_user_chat_of(&bot))
                else {
                    return Err(RpcError::Failed(format!(
                        "chat {chat_id} is not a conversation of bot {}",
                        bot.id
                    )));
                };
                if existing.archived {
                    return Err(RpcError::Failed(format!(
                        "chat {chat_id} is archived: it takes no turns"
                    )));
                }
                chat_id.to_string()
            }
            None => self.make_bot_chat(&bot, None, None, None)?,
        };
        let prompt = crate::shared_quote::format_shared_memory_quote(
            &shared_bot,
            &local_member_id,
            &entry,
            Utc::now(),
        );
        let queue_id = self
            .doc_host
            .queue_message(&chat_id, &prompt, Vec::new())
            .map_err(failed)?;
        RpcReply::value(&json!({
            "sharedBotId": shared_bot_id,
            "key": entry.key,
            "localBotId": local_bot_id,
            "chatId": chat_id,
            "queueId": queue_id,
            "prompt": prompt,
        }))
    }

    pub(super) async fn handle_shared_bots(
        &self,
        method: &str,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        match method {
            methods::CREATE_SHARED_BOT => self.create_shared_bot(params),
            methods::SHARED_BOT_INVITE => self.shared_bot_invite(params).await,
            methods::ACCEPT_SHARED_BOT_INVITE => self.accept_shared_bot_invite(params).await,
            methods::REVOKE_SHARED_BOT_MEMBER => self.revoke_shared_bot_member(params).await,
            methods::REVOKE_SHARED_BOT_MEMBER_DEVICE => {
                self.revoke_shared_bot_member_device(params).await
            }
            methods::LINK_SHARED_BOT_DEVICE | methods::ADD_SHARED_BOT_MEMBER_DEVICE => {
                self.link_shared_bot_device(params).await
            }
            methods::APPROVE_SHARED_BOT_MEMBER_DEVICE => {
                self.approve_shared_bot_member_device(params)
            }
            methods::LIST_SHARED_BOT_MEMBER_DEVICES => {
                self.list_shared_bot_member_devices(params)
            }
            methods::UPDATE_MY_SHARED_MEMBER_PROFILE => {
                self.update_my_shared_member_profile(params).await
            }
            methods::SUBMIT_SHARED_MESSAGE => self.submit_shared_message(params).await,
            methods::SUBMIT_SHARED_MEMORY_PROPOSAL => {
                self.submit_shared_memory_proposal(params).await
            }
            methods::DECLINE_SHARED_MEMORY_PROPOSAL => {
                self.decline_shared_memory_proposal(params)
            }
            methods::WITHDRAW_SHARED_MEMORY_PROPOSAL => {
                self.withdraw_shared_memory_proposal(params).await
            }
            methods::PULL_SHARED_BOT_DOCUMENT => self.pull_shared_bot_document(params),
            methods::PULL_SHARED_MEMORY_DOCUMENT => self.pull_shared_memory_document(params),
            methods::PULL_SHARED_BOT_REPLICA => self.pull_shared_bot_replica(params),
            methods::CREATE_SHARED_ROOM => self.create_shared_room(params),
            methods::UPDATE_SHARED_ROOM => self.update_shared_room(params),
            methods::SET_SHARED_ROOM_ARCHIVED => self.set_shared_room_archived(params),
            methods::GET_SHARED_BOTS => self.get_shared_bots(),
            methods::WATCH_SHARED_BOTS => self.watch_shared_bots(),
            methods::PREVIEW_SHARED_MESSAGE => self.preview_shared_message(params),
            methods::ENQUEUE_SHARED_OUTBOX_ITEM => self.enqueue_shared_outbox_item(params),
            methods::LIST_SHARED_OUTBOX => self.list_shared_outbox(params),
            methods::FLUSH_SHARED_OUTBOX => self.flush_shared_outbox(params).await,
            methods::DISCARD_SHARED_OUTBOX_ITEM => self.discard_shared_outbox_item(params),
            methods::LINK_SHARED_BOT => self.link_shared_bot(params),
            methods::UNLINK_SHARED_BOT => self.unlink_shared_bot(params),
            methods::SEND_SHARED_MESSAGE_TO_LOCAL_BOT => {
                self.send_shared_message_to_local_bot(params)
            }
            methods::PREVIEW_SHARED_MEMORY_EDIT => self.preview_shared_memory_edit(params),
            methods::APPLY_SHARED_MEMORY_EDIT => self.apply_shared_memory_edit(params),
            methods::ROLLBACK_SHARED_MEMORY_ENTRY => self.rollback_shared_memory_entry(params),
            methods::SEND_SHARED_MEMORY_ENTRY_TO_LOCAL_BOT => {
                self.send_shared_memory_entry_to_local_bot(params)
            }
            _ => Err(RpcError::BadParams(format!(
                "{method} is not a shared bot method"
            ))),
        }
    }

    async fn call_shared_peer(
        &self,
        device: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let links = self.peer_links.as_ref().ok_or_else(|| {
            RpcError::Failed(
                "this engine has no paired direct peer link; pair the devices first".into(),
            )
        })?;
        let client = links.client(device).await.map_err(failed)?;
        client.call(method, params).await.map_err(failed)
    }

    async fn shared_bot_invite(&self, params: Value) -> Result<RpcReply, RpcError> {
        let caller = zeron_rpc::caller();
        match caller {
            Caller::Local => {
                require_local()?;
                let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
                let member_id = required_str(&params, &["memberId"])?;
                let peer_device_id = required_str(&params, &["peerDeviceId"])?;
                if peer_device_id == self.doc_host.device_id() {
                    return Err(RpcError::BadParams(
                        "an invited member must be a paired peer device, not this owner device"
                            .into(),
                    ));
                }
                let links = self.peer_links.as_ref().ok_or_else(|| {
                    RpcError::Failed(
                        "this engine has no paired direct peer link; pair the devices first"
                            .into(),
                    )
                })?;
                if !links.has_peer(&peer_device_id) {
                    return Err(RpcError::Failed(format!(
                        "{peer_device_id} is not a paired peer device in this engine's host book; pair with it first"
                    )));
                }
                let owner = self
                    .shared_bots
                    .owner_subject(&shared_bot_id)
                    .map_err(failed)?;
                let grant: Option<DeviceGrant> = params
                    .get("grant")
                    .filter(|value| !value.is_null())
                    .map(|value| parse_object(value, "grant"))
                    .transpose()?;
                let member = self
                    .shared_bots
                    .invite_member_with_grant(
                        &owner,
                        &shared_bot_id,
                        &member_id,
                        &peer_device_id,
                        grant.as_ref().map(|grant| grant.user_id.as_str()),
                        grant.as_ref(),
                    )
                    .map_err(failed)?;
                let mut snapshot = self
                    .shared_bots
                    .export_snapshot(&shared_bot_id)
                    .map_err(failed)?;
                if !snapshot.bot.share_memory {
                    snapshot.memory_proposals.clear();
                }
                let owner_anchor = self
                    .shared_bots
                    .owner_device_grant(&shared_bot_id)
                    .map_err(failed)?;
                let (owner_user_id, owner_device_grant) = match owner_anchor {
                    Some((user_id, grant)) => (Some(user_id.to_string()), Some(grant)),
                    None => (None, None),
                };
                let invite = json!({
                    "sharedBotId": shared_bot_id,
                    "memberId": member.member_id,
                    "peerDeviceId": member.peer_device_id,
                    "ownerDeviceId": self.doc_host.device_id(),
                    "ownerUserId": owner_user_id,
                    "userId": owner_user_id,
                    "ownerDeviceGrant": owner_device_grant,
                    "ownerMemberId": snapshot.bot.owner_member_id,
                    "bot": serde_json::to_value(&snapshot.bot).map_err(failed)?,
                    "members": serde_json::to_value(&snapshot.members).map_err(failed)?,
                    "devices": serde_json::to_value(&snapshot.devices).map_err(failed)?,
                    "profiles": serde_json::to_value(&snapshot.profiles).map_err(failed)?,
                    "rooms": serde_json::to_value(&snapshot.rooms).map_err(failed)?,
                    "messages": serde_json::to_value(&snapshot.messages).map_err(failed)?,
                    "memoryProposals": serde_json::to_value(&snapshot.memory_proposals)
                        .map_err(failed)?,
                });
                self.call_shared_peer(
                    &peer_device_id,
                    methods::SHARED_BOT_INVITE,
                    invite,
                )
                .await?;
                RpcReply::value(&member)
            }
            Caller::Peer {
                device: Some(owner_device),
            } => {
                let self_device = self.doc_host.device_id().to_string();
                if owner_device == self_device {
                    return Err(RpcError::Failed(
                        "a shared bot invitation must come from the owner device".into(),
                    ));
                }
                let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
                if let Some(claimed_owner) =
                    optional_str(&params, &["ownerDeviceId", "ownerDevice"])
                    && claimed_owner != owner_device
                {
                    return Err(reject_claim(
                        "ownerDeviceId",
                        claimed_owner,
                        &owner_device,
                        &self_device,
                    ));
                }
                let member_id = optional_str(&params, &["memberId"])
                    .map(str::to_string)
                    .or_else(|| {
                        params
                            .get("member")
                            .and_then(|member| optional_str(member, &["memberId"]))
                            .map(str::to_string)
                    })
                    .ok_or_else(|| RpcError::BadParams("an invite needs a memberId".into()))?;
                if let Some(claimed_device) = optional_str(&params, &["peerDeviceId"])
                    && claimed_device != self_device
                {
                    return Err(RpcError::Failed(format!(
                        "shared bots: invitation peerDeviceId {claimed_device:?} is not this device {self_device:?}"
                    )));
                }
                let owner_member_id = optional_str(&params, &["ownerMemberId"])
                    .map(str::to_string)
                    .unwrap_or_else(|| "owner".into());
                let mut snapshot = SharedBotSnapshot {
                    bot: match params.get("bot").filter(|bot| !bot.is_null()) {
                        Some(bot) => parse_object(bot, "bot")?,
                        None => SharedBot {
                            id: shared_bot_id.clone(),
                            title: shared_bot_id.clone(),
                            owner_member_id: owner_member_id.clone(),
                            owner_device_id: owner_device.clone(),
                            status: SharedBotStatus::Active,
                            share_messages: true,
                            share_memory: true,
                        },
                    },
                    members: match params.get("members").and_then(Value::as_array) {
                        Some(members) => members
                            .iter()
                            .map(|member| parse_object(member, "member"))
                            .collect::<Result<Vec<SharedBotMember>, _>>()?,
                        None => Vec::new(),
                    },
                    devices: match params.get("devices").and_then(Value::as_array) {
                        Some(devices) => devices
                            .iter()
                            .map(|device| parse_object(device, "device"))
                            .collect::<Result<Vec<SharedBotMemberDevice>, _>>()?,
                        None => Vec::new(),
                    },
                    profiles: match params.get("profiles").and_then(Value::as_array) {
                        Some(profiles) => profiles
                            .iter()
                            .map(|profile| parse_object(profile, "profile"))
                            .collect::<Result<Vec<SharedMemberProfile>, _>>()?,
                        None => Vec::new(),
                    },
                    rooms: match params.get("rooms").and_then(Value::as_array) {
                        Some(rooms) => rooms
                            .iter()
                            .map(|room| parse_object::<SharedRoom>(room, "room"))
                            .collect::<Result<Vec<_>, _>>()?,
                        None => Vec::new(),
                    },
                    messages: match params.get("messages").and_then(Value::as_array) {
                        Some(messages) => messages
                            .iter()
                            .map(|message| parse_object(message, "message"))
                            .collect::<Result<Vec<_>, _>>()?,
                        None => Vec::new(),
                    },
                    memory_proposals: match params
                        .get("memoryProposals")
                        .and_then(Value::as_array)
                    {
                        Some(proposals) => proposals
                            .iter()
                            .map(|proposal| parse_object(proposal, "memoryProposal"))
                            .collect::<Result<Vec<_>, _>>()?,
                        None => Vec::new(),
                    },
                };
                if snapshot.bot.id != shared_bot_id {
                    return Err(RpcError::BadParams(
                        "the invited bot does not match sharedBotId".into(),
                    ));
                }
                if !snapshot
                    .members
                    .iter()
                    .any(|member| member.role == SharedBotRole::Owner)
                {
                    snapshot.members.push(SharedBotMember {
                        shared_bot_id: shared_bot_id.clone(),
                        member_id: snapshot.bot.owner_member_id.clone(),
                        peer_device_id: owner_device.clone(),
                        user_id: None,
                        role: SharedBotRole::Owner,
                        state: SharedMemberState::Active,
                        joined_at: None,
                        revoked_at: None,
                    });
                }
                let owner = snapshot
                    .members
                    .iter()
                    .find(|member| member.role == SharedBotRole::Owner)
                    .cloned()
                    .ok_or_else(|| RpcError::Failed("the invite has no owner member".into()))?;
                if owner.state != SharedMemberState::Active
                    || owner.peer_device_id != *owner_device
                    || owner.member_id != snapshot.bot.owner_member_id
                {
                    return Err(RpcError::Failed(format!(
                        "shared bots: the invite owner member is not bound to the authenticated owner device {owner_device:?}"
                    )));
                }
                let invited = snapshot
                    .members
                    .iter()
                    .find(|member| {
                        member.member_id == member_id && member.role == SharedBotRole::Member
                    })
                    .cloned();
                let invited = match invited {
                    Some(member) => member,
                    None => {
                        let member = SharedBotMember {
                            shared_bot_id: shared_bot_id.clone(),
                            member_id: member_id.clone(),
                            peer_device_id: self_device.clone(),
                            user_id: None,
                            role: SharedBotRole::Member,
                            state: SharedMemberState::Invited,
                            joined_at: None,
                            revoked_at: None,
                        };
                        snapshot.members.push(member.clone());
                        member
                    }
                };
                if invited.peer_device_id != self_device {
                    return Err(RpcError::Failed(format!(
                        "shared bots: invited member {member_id:?} is bound to peer device {:?}, not {self_device:?}",
                        invited.peer_device_id
                    )));
                }
                if invited.state != SharedMemberState::Invited {
                    return Err(RpcError::Failed(format!(
                        "shared bots: invited member {member_id:?} is not in the invited state"
                    )));
                }
                let owner_anchor = owner_anchor_from_value(&params, &owner_device)?;
                self.shared_bots
                    .record_invite(
                        &shared_bot_id,
                        &owner_device,
                        &member_id,
                        snapshot,
                    )
                    .map_err(failed)?;
                if let Some((owner_user_id, owner_device_public_key, owner_device_grant)) =
                    owner_anchor
                {
                    self.shared_bots
                        .set_local_owner_trust_anchor(
                            &shared_bot_id,
                            &owner_user_id,
                            &owner_device_public_key,
                            owner_device_grant.as_ref(),
                        )
                        .map_err(failed)?;
                }
                RpcReply::value(&invited)
            }
            _ => Err(RpcError::Failed(
                "SharedBotInvite needs this device's own app or an authenticated owner peer".into(),
            )),
        }
    }

    async fn accept_shared_bot_invite(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                let claimed = optional_str(&params, &["memberId"]).map(str::to_string);
                let membership = self
                    .shared_bots
                    .local_membership(&shared_bot_id)
                    .map_err(failed)?
                    .ok_or_else(|| {
                        RpcError::Failed(format!(
                            "shared bots: no local invitation for {shared_bot_id:?}"
                        ))
                    })?;
                if let Some(claimed) = claimed.as_deref()
                    && claimed != membership.member_id
                {
                    return Err(reject_claim(
                        "memberId",
                        claimed,
                        &membership.member_id,
                        &self.doc_host.device_id(),
                    ));
                }
                if membership.state == SharedMemberState::Revoked {
                    return Err(RpcError::Failed(format!(
                        "shared bots: member {:?} is revoked",
                        membership.member_id
                    )));
                }
                if let Some(claimed_owner) = optional_str(&params, &["ownerDeviceId"])
                    && claimed_owner != membership.owner_device_id
                {
                    return Err(RpcError::Failed(format!(
                        "shared bots: invite owner {claimed_owner:?} does not match the recorded owner {:?}",
                        membership.owner_device_id
                    )));
                }
                let response = self
                    .call_shared_peer(
                        &membership.owner_device_id,
                        methods::ACCEPT_SHARED_BOT_INVITE,
                        json!({
                            "sharedBotId": shared_bot_id,
                            "memberId": membership.member_id,
                        }),
                    )
                    .await?;
                if let Some((owner_user_id, owner_device_public_key, owner_device_grant)) =
                    owner_anchor_from_response(&response, &membership.owner_device_id)?
                {
                    self.shared_bots
                        .set_local_owner_trust_anchor(
                            &shared_bot_id,
                            &owner_user_id,
                            &owner_device_public_key,
                            owner_device_grant.as_ref(),
                        )
                        .map_err(failed)?;
                }
                let updated = self
                    .shared_bots
                    .set_local_membership_state(
                        &shared_bot_id,
                        SharedMemberState::Active,
                        Utc::now(),
                    )
                    .map_err(failed)?;
                if let Some(sync) = &self.shared_bot_sync {
                    let _ = sync.pull_once(&updated).await;
                }
                RpcReply::value(&response)
            }
            Caller::Peer {
                device: Some(peer_device),
            } => {
                let claimed = optional_str(&params, &["memberId"]).map(str::to_string);
                let (member, device, _subject) = self
                    .shared_bots
                    .subject_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                if member.state == SharedMemberState::Revoked {
                    return Err(RpcError::Failed(format!(
                        "shared bots: member {:?} is revoked",
                        member.member_id
                    )));
                }
                if device.state == SharedMemberState::Revoked {
                    return Err(RpcError::Failed(format!(
                        "shared bots: device {:?} is revoked",
                        device.device_id
                    )));
                }
                let accepted = if member.state == SharedMemberState::Invited {
                    let owner = self
                        .shared_bots
                        .owner_subject(&shared_bot_id)
                        .map_err(failed)?;
                    self.shared_bots
                        .transition_member(
                            &owner,
                            &shared_bot_id,
                            &member.member_id,
                            SharedMemberState::Active,
                            Utc::now(),
                        )
                        .map_err(failed)?
                } else {
                    member
                };
                let mut accepted_value = serde_json::to_value(&accepted).map_err(failed)?;
                if let Some(object) = accepted_value.as_object_mut()
                    && let Some((user_id, grant)) = self
                        .shared_bots
                        .owner_device_grant(&shared_bot_id)
                        .map_err(failed)?
                {
                    let user_id = user_id.to_string();
                    object.insert(
                        "ownerUserId".into(),
                        Value::String(user_id.clone()),
                    );
                    object.insert("userId".into(), Value::String(user_id));
                    object.insert(
                        "ownerDeviceGrant".into(),
                        serde_json::to_value(&grant).map_err(failed)?,
                    );
                }
                RpcReply::value(&accepted_value)
            }
            _ => Err(RpcError::Failed(
                "AcceptSharedBotInvite needs this device's own app or an authenticated member peer"
                    .into(),
            )),
        }
    }

    async fn revoke_shared_bot_member(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                let member_id = if let Some(member_id) = optional_str(&params, &["memberId"]) {
                    member_id.to_string()
                } else if let Some(peer_device) = optional_str(&params, &["peerDeviceId"]) {
                    self.shared_bots
                        .members(&shared_bot_id)
                        .map_err(failed)?
                        .into_iter()
                        .find(|member| {
                            member.role == SharedBotRole::Member
                                && member.peer_device_id == peer_device
                        })
                        .map(|member| member.member_id)
                        .ok_or_else(|| {
                            RpcError::Failed(format!(
                                "shared bots: no member is bound to peer device {peer_device:?}"
                            ))
                        })?
                } else {
                    return Err(RpcError::BadParams(
                        "RevokeSharedBotMember needs a memberId or peerDeviceId".into(),
                    ));
                };
                let owner = self
                    .shared_bots
                    .owner_subject(&shared_bot_id)
                    .map_err(failed)?;
                let revoked = self
                    .shared_bots
                    .transition_member(
                        &owner,
                        &shared_bot_id,
                        &member_id,
                        SharedMemberState::Revoked,
                        Utc::now(),
                    )
                    .map_err(failed)?;
                // Best-effort immediate notice to the member. The owner's pull
                // refusal is authoritative even if this notice cannot land.
                if let Some(links) = self.peer_links.clone()
                    && links.has_peer(&revoked.peer_device_id)
                {
                    let peer_device = revoked.peer_device_id.clone();
                    let owner_device = self.doc_host.device_id().to_string();
                    let notice = json!({
                        "sharedBotId": shared_bot_id,
                        "memberId": revoked.member_id,
                        "ownerDeviceId": owner_device,
                    });
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(2), async {
                            let client = links.client(&peer_device).await?;
                            client
                                .call(methods::REVOKE_SHARED_BOT_MEMBER, notice)
                                .await
                        })
                        .await;
                    });
                }
                RpcReply::value(&revoked)
            }
            Caller::Peer {
                device: Some(owner_device),
            } => {
                let membership = self
                    .shared_bots
                    .local_membership(&shared_bot_id)
                    .map_err(failed)?
                    .ok_or_else(|| {
                        RpcError::Failed(
                            "shared bots: this device has no replica for that shared bot".into(),
                        )
                    })?;
                if membership.owner_device_id != owner_device {
                    return Err(RpcError::Failed(format!(
                        "shared bots: only the owner device {:?} may revoke this membership, not {owner_device:?}",
                        membership.owner_device_id
                    )));
                }
                if let Some(claimed_member) = optional_str(&params, &["memberId"])
                    && claimed_member != membership.member_id
                {
                    return Err(reject_claim(
                        "memberId",
                        claimed_member,
                        &membership.member_id,
                        &owner_device,
                    ));
                }
                if let Some(claimed_owner) = optional_str(&params, &["ownerDeviceId"])
                    && claimed_owner != membership.owner_device_id
                {
                    return Err(reject_claim(
                        "ownerDeviceId",
                        claimed_owner,
                        &membership.member_id,
                        &owner_device,
                    ));
                }
                let updated = self
                    .shared_bots
                    .set_local_membership_state(
                        &shared_bot_id,
                        SharedMemberState::Revoked,
                        Utc::now(),
                    )
                    .map_err(failed)?;
                let member = self
                    .shared_bots
                    .member(&shared_bot_id, &updated.member_id)
                    .map_err(failed)?
                    .ok_or_else(|| {
                        RpcError::Failed("shared bots: the revoked member row is missing".into())
                    })?;
                RpcReply::value(&member)
            }
            _ => Err(RpcError::Failed(
                "RevokeSharedBotMember needs this device's own app or the authenticated owner peer"
                    .into(),
            )),
        }
    }

    async fn revoke_shared_bot_member_device(
        &self,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let member_id = required_str(&params, &["memberId"])?;
        let device_id = required_str(&params, &["deviceId"])?;
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                let owner = self
                    .shared_bots
                    .owner_subject(&shared_bot_id)
                    .map_err(failed)?;
                let revoked = self
                    .shared_bots
                    .revoke_member_device(
                        &owner,
                        &shared_bot_id,
                        &member_id,
                        &device_id,
                        Utc::now(),
                    )
                    .map_err(failed)?;
                if let Some(links) = self.peer_links.as_ref()
                    && links.has_peer(&device_id)
                {
                    let owner_device = self.doc_host.device_id().to_string();
                    let notice = json!({
                        "sharedBotId": shared_bot_id,
                        "memberId": member_id,
                        "deviceId": device_id,
                        "ownerDeviceId": owner_device,
                    });
                    let links = links.clone();
                    let peer_device = device_id.clone();
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(2), async {
                            let client = links.client(&peer_device).await?;
                            client
                                .call(methods::REVOKE_SHARED_BOT_MEMBER_DEVICE, notice)
                                .await
                        })
                        .await;
                    });
                }
                RpcReply::value(&revoked)
            }
            Caller::Peer {
                device: Some(owner_device),
            } => {
                let membership = self
                    .shared_bots
                    .local_membership(&shared_bot_id)
                    .map_err(failed)?
                    .ok_or_else(|| {
                        RpcError::Failed(
                            "shared bots: this device has no replica for that shared bot".into(),
                        )
                    })?;
                if membership.owner_device_id != owner_device {
                    return Err(RpcError::Failed(format!(
                        "shared bots: only the owner device {:?} may revoke this device binding, not {owner_device:?}",
                        membership.owner_device_id
                    )));
                }
                if let Some(claimed_member) = optional_str(&params, &["memberId"])
                    && claimed_member != membership.member_id
                {
                    return Err(reject_claim(
                        "memberId",
                        claimed_member,
                        &membership.member_id,
                        &owner_device,
                    ));
                }
                let local_device = membership
                    .device_id
                    .clone()
                    .unwrap_or_else(|| self.doc_host.device_id().to_string());
                if let Some(claimed_device) = optional_str(&params, &["deviceId"])
                    && claimed_device != local_device
                {
                    return Err(reject_claim(
                        "deviceId",
                        claimed_device,
                        &local_device,
                        &owner_device,
                    ));
                }
                let updated = self
                    .shared_bots
                    .set_local_device_revoked(
                        &shared_bot_id,
                        &member_id,
                        &local_device,
                        Utc::now(),
                    )
                    .map_err(failed)?;
                RpcReply::value(&json!({
                    "sharedBotId": shared_bot_id,
                    "memberId": updated.member_id,
                    "deviceId": local_device,
                    "state": updated.state.as_str(),
                }))
            }
            _ => Err(RpcError::Failed(
                "RevokeSharedBotMemberDevice needs this device's own app or the authenticated owner peer"
                    .into(),
            )),
        }
    }

    async fn link_shared_bot_device(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let request_value = params.get("request").cloned().unwrap_or_else(|| params.clone());
        let mut request: SharedBotDeviceLinkRequest =
            parse_object(&request_value, "request").unwrap_or_default();
        if request.shared_bot_id.trim().is_empty() {
            request.shared_bot_id = shared_bot_id.clone();
        }
        if request.member_id.trim().is_empty()
            && let Some(member_id) = optional_str(&params, &["memberId"])
        {
            request.member_id = member_id.to_string();
        }
        let grant_value = params
            .get("grant")
            .filter(|value| !value.is_null())
            .or_else(|| request_value.get("grant").filter(|value| !value.is_null()))
            .ok_or_else(|| {
                RpcError::BadParams(
                    "LinkSharedBotDevice needs the new device's DeviceGrant".into(),
                )
            })?;
        let grant: DeviceGrant = parse_object(grant_value, "grant")?;
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                let owner = self
                    .shared_bots
                    .owner_subject(&shared_bot_id)
                    .map_err(failed)?;
                let device = self
                    .shared_bots
                    .link_member_device(
                        &owner,
                        &shared_bot_id,
                        &request,
                        &grant,
                        Utc::now(),
                    )
                    .map_err(failed)?;
                RpcReply::value(&device)
            }
            Caller::Peer {
                device: Some(peer_device),
            } => {
                // The newly added device presents the request over its fresh
                // direct pair connection, so the authenticated peer must be
                // exactly that device row before anything is saved.
                if request.device_id.trim().is_empty() || peer_device != request.device_id {
                    return Err(RpcError::Failed(format!(
                        "shared bots: authenticated peer device {peer_device:?} does not match the device row being added {:?}",
                        request.device_id
                    )));
                }
                let owner = self
                    .shared_bots
                    .owner_subject(&shared_bot_id)
                    .map_err(failed)?;
                let device = self
                    .shared_bots
                    .link_member_device(
                        &owner,
                        &shared_bot_id,
                        &request,
                        &grant,
                        Utc::now(),
                    )
                    .map_err(failed)?;
                RpcReply::value(&device)
            }
            _ => Err(RpcError::Failed(
                "LinkSharedBotDevice needs this device's own app or an authenticated new member device"
                    .into(),
            )),
        }
    }

    fn approve_shared_bot_member_device(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let grant_value = params
            .get("grant")
            .filter(|value| !value.is_null())
            .ok_or_else(|| {
                RpcError::BadParams(
                    "ApproveSharedBotMemberDevice needs the legacy device's DeviceGrant".into(),
                )
            })?;
        let grant: DeviceGrant = parse_object(grant_value, "grant")?;
        let device_id = optional_str(&params, &["deviceId"])
            .map(str::to_string)
            .unwrap_or_else(|| grant.device_id.clone());
        let member_id = optional_str(&params, &["memberId"])
            .map(str::to_string)
            .or_else(|| {
                self.shared_bots
                    .member_devices(&shared_bot_id, None)
                    .ok()
                    .and_then(|devices| {
                        devices
                            .into_iter()
                            .find(|device| device.device_id == device_id)
                            .map(|device| device.member_id)
                    })
            })
            .ok_or_else(|| RpcError::BadParams("ApproveSharedBotMemberDevice needs a memberId".into()))?;
        let owner = self
            .shared_bots
            .owner_subject(&shared_bot_id)
            .map_err(failed)?;
        let device = self
            .shared_bots
            .approve_legacy_member_device(
                &owner,
                &shared_bot_id,
                &member_id,
                &device_id,
                &grant,
                Utc::now(),
            )
            .map_err(failed)?;
        RpcReply::value(&device)
    }

    fn list_shared_bot_member_devices(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let member_id = optional_str(&params, &["memberId"]);
        let devices = self
            .shared_bots
            .member_devices(&shared_bot_id, member_id)
            .map_err(failed)?;
        RpcReply::value(&json!({
            "sharedBotId": shared_bot_id,
            "devices": devices,
        }))
    }

    async fn update_my_shared_member_profile(
        &self,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                if let Some(membership) = self
                    .shared_bots
                    .local_membership(&shared_bot_id)
                    .map_err(failed)?
                {
                    require_active_member(
                        &self
                            .shared_bots
                            .member(&shared_bot_id, &membership.member_id)
                            .map_err(failed)?
                            .unwrap_or(SharedBotMember {
                                shared_bot_id: shared_bot_id.clone(),
                                member_id: membership.member_id.clone(),
                                peer_device_id: self.doc_host.device_id().to_string(),
                                user_id: membership.user_id.clone(),
                                role: SharedBotRole::Member,
                                state: membership.state,
                                joined_at: None,
                                revoked_at: None,
                            }),
                    )?;
                    let profile = parse_profile(&params, &membership.member_id)?;
                    let response = self
                        .call_shared_peer(
                            &membership.owner_device_id,
                            methods::UPDATE_MY_SHARED_MEMBER_PROFILE,
                            json!({
                                "sharedBotId": shared_bot_id,
                                "memberId": membership.member_id,
                                "profile": profile,
                            }),
                        )
                        .await?;
                    if let Some(sync) = &self.shared_bot_sync {
                        let _ = sync.pull_once(&membership).await;
                    }
                    return RpcReply::value(&response);
                }
                if self
                    .shared_bots
                    .is_local_owner(&shared_bot_id)
                    .map_err(failed)?
                {
                    let owner = self
                        .shared_bots
                        .owner_subject(&shared_bot_id)
                        .map_err(failed)?;
                    let profile = parse_profile(&params, &owner.member_id)?;
                    let written = self
                        .shared_bots
                        .write_profile(&owner, &shared_bot_id, profile)
                        .map_err(failed)?;
                    return RpcReply::value(&written);
                }
                Err(RpcError::Failed(format!(
                    "shared bots: no local membership for {shared_bot_id:?}"
                )))
            }
            Caller::Peer {
                device: Some(peer_device),
            } => {
                let claimed = optional_str(&params, &["memberId"]).map(str::to_string);
                let (member, device, subject) = self
                    .shared_bots
                    .subject_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                require_active_member(&member)?;
                require_active_member_device(&device)?;
                let profile = parse_profile(&params, &member.member_id)?;
                let written = self
                    .shared_bots
                    .write_profile(&subject, &shared_bot_id, profile)
                    .map_err(failed)?;
                RpcReply::value(&written)
            }
            _ => Err(RpcError::Failed(
                "UpdateMySharedMemberProfile needs this device's own app or an authenticated member peer"
                    .into(),
            )),
        }
    }

    /// `SubmitSharedMemoryProposal`: a member device's app submits one proposed
    /// edit, redacted at the sender and again on the owner. The owner pins the
    /// author from the authenticated peer and deduplicates by member + key.
    /// Local owner submissions go straight to the owner store.
    async fn submit_shared_memory_proposal(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let (key, body, idempotency_key, base_revision, note) =
            memory_proposal_fields(&params)?;
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                if let Some(membership) = self
                    .shared_bots
                    .local_membership(&shared_bot_id)
                    .map_err(failed)?
                {
                    check_local_member_active(&membership)?;
                    check_claimed_member(
                        &params,
                        None,
                        &membership.member_id,
                        &self.doc_host.device_id(),
                    )?;
                    let body = redact_memory_proposal_text(&body)?;
                    let note = redact_memory_proposal_text(&note)?;
                    let response = self
                        .call_shared_peer(
                            &membership.owner_device_id,
                            methods::SUBMIT_SHARED_MEMORY_PROPOSAL,
                            json!({
                                "sharedBotId": shared_bot_id,
                                "memberId": membership.member_id,
                                "idempotencyKey": idempotency_key,
                                "key": key,
                                "body": body,
                                "baseRevision": base_revision,
                                "note": note,
                            }),
                        )
                        .await?;
                    if let Some(sync) = &self.shared_bot_sync {
                        let _ = sync.pull_once(&membership).await;
                    }
                    return RpcReply::value(&response);
                }
                if self
                    .shared_bots
                    .is_local_owner(&shared_bot_id)
                    .map_err(failed)?
                {
                    let owner = self
                        .shared_bots
                        .owner_subject(&shared_bot_id)
                        .map_err(failed)?;
                    check_claimed_member(
                        &params,
                        None,
                        &owner.member_id,
                        &owner.peer_device_id,
                    )?;
                    let proposal = self
                        .shared_bots
                        .submit_memory_proposal(
                            &owner,
                            &shared_bot_id,
                            &idempotency_key,
                            &key,
                            &body,
                            base_revision,
                            &note,
                        )
                        .map_err(failed)?;
                    return RpcReply::value(&proposal);
                }
                Err(RpcError::Failed(format!(
                    "shared bots: no local membership for {shared_bot_id:?}"
                )))
            }
            Caller::Peer {
                device: Some(peer_device),
            } => {
                let claimed = optional_str(&params, &["memberId"]).map(str::to_string);
                let (member, device, subject) = self
                    .shared_bots
                    .subject_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                require_active_member(&member)?;
                require_active_member_device(&device)?;
                check_claimed_member(&params, None, &member.member_id, &peer_device)?;
                let proposal = self
                    .shared_bots
                    .submit_memory_proposal(
                        &subject,
                        &shared_bot_id,
                        &idempotency_key,
                        &key,
                        &body,
                        base_revision,
                        &note,
                    )
                    .map_err(failed)?;
                RpcReply::value(&proposal)
            }
            _ => Err(RpcError::Failed(
                "SubmitSharedMemoryProposal needs this device's own app or an authenticated member peer"
                    .into(),
            )),
        }
    }

    /// `DeclineSharedMemoryProposal`: the local owner declines an open proposal.
    fn decline_shared_memory_proposal(&self, params: Value) -> Result<RpcReply, RpcError> {
        require_local()?;
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let proposal_id = required_str(&params, &["proposalId", "id"])?;
        let owner = self.local_memory_owner_subject(&shared_bot_id)?;
        let proposal = self
            .shared_bots
            .decline_memory_proposal(&owner, &shared_bot_id, &proposal_id)
            .map_err(failed)?;
        RpcReply::value(&proposal)
    }

    /// `WithdrawSharedMemoryProposal`: a member device's app withdraws an open
    /// proposal authored by the same member device.
    async fn withdraw_shared_memory_proposal(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let proposal_id = required_str(&params, &["proposalId", "id"])?;
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                if let Some(membership) = self
                    .shared_bots
                    .local_membership(&shared_bot_id)
                    .map_err(failed)?
                {
                    check_local_member_active(&membership)?;
                    check_claimed_member(
                        &params,
                        None,
                        &membership.member_id,
                        &self.doc_host.device_id(),
                    )?;
                    let response = self
                        .call_shared_peer(
                            &membership.owner_device_id,
                            methods::WITHDRAW_SHARED_MEMORY_PROPOSAL,
                            json!({
                                "sharedBotId": shared_bot_id,
                                "memberId": membership.member_id,
                                "proposalId": proposal_id,
                            }),
                        )
                        .await?;
                    if let Some(sync) = &self.shared_bot_sync {
                        let _ = sync.pull_once(&membership).await;
                    }
                    return RpcReply::value(&response);
                }
                if self
                    .shared_bots
                    .is_local_owner(&shared_bot_id)
                    .map_err(failed)?
                {
                    let owner = self
                        .shared_bots
                        .owner_subject(&shared_bot_id)
                        .map_err(failed)?;
                    check_claimed_member(
                        &params,
                        None,
                        &owner.member_id,
                        &owner.peer_device_id,
                    )?;
                    let proposal = self
                        .shared_bots
                        .withdraw_memory_proposal(&owner, &shared_bot_id, &proposal_id)
                        .map_err(failed)?;
                    return RpcReply::value(&proposal);
                }
                Err(RpcError::Failed(format!(
                    "shared bots: no local membership for {shared_bot_id:?}"
                )))
            }
            Caller::Peer {
                device: Some(peer_device),
            } => {
                let claimed = optional_str(&params, &["memberId"]).map(str::to_string);
                let (member, device, subject) = self
                    .shared_bots
                    .subject_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                require_active_member(&member)?;
                require_active_member_device(&device)?;
                check_claimed_member(&params, None, &member.member_id, &peer_device)?;
                let proposal = self
                    .shared_bots
                    .withdraw_memory_proposal(&subject, &shared_bot_id, &proposal_id)
                    .map_err(failed)?;
                RpcReply::value(&proposal)
            }
            _ => Err(RpcError::Failed(
                "WithdrawSharedMemoryProposal needs this device's own app or an authenticated member peer"
                    .into(),
            )),
        }
    }

    async fn submit_shared_message(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let draft_value = params.get("draft").filter(|value| value.is_object());
        let idempotency_key = draft_string(&params, draft_value, &["idempotencyKey"])
            .ok_or_else(|| {
                RpcError::BadParams("a shared message submission needs an idempotencyKey".into())
            })?
            .to_string();
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                if let Some(membership) = self
                    .shared_bots
                    .local_membership(&shared_bot_id)
                    .map_err(failed)?
                {
                    if membership.state == SharedMemberState::Revoked {
                        return Err(RpcError::Failed(format!(
                            "shared bots: member {:?} is revoked; submissions are stopped",
                            membership.member_id
                        )));
                    }
                    if membership.state != SharedMemberState::Active {
                        return Err(RpcError::Failed(format!(
                            "shared bots: member {:?} is not active yet",
                            membership.member_id
                        )));
                    }
                    let self_device = self.doc_host.device_id().to_string();
                    let mut draft = parse_draft(&params, &membership.member_id, &self_device)?;
                    let filtered = crate::shared_redaction::SharedRedactionFilter::global()
                        .filter_draft_for_send(&draft)
                        .map_err(|blocked| failed(blocked))?;
                    draft.kind = filtered.payload.kind;
                    draft.text = filtered.payload.text;
                    draft.reply_to = filtered.payload.reply_to;
                    let response = self
                        .call_shared_peer(
                            &membership.owner_device_id,
                            methods::SUBMIT_SHARED_MESSAGE,
                            json!({
                                "sharedBotId": shared_bot_id,
                                "memberId": membership.member_id,
                                "idempotencyKey": idempotency_key,
                                "draft": draft,
                            }),
                        )
                        .await?;
                    if let Some(sync) = &self.shared_bot_sync {
                        let _ = sync.pull_once(&membership).await;
                    }
                    return RpcReply::value(&response);
                }
                if self
                    .shared_bots
                    .is_local_owner(&shared_bot_id)
                    .map_err(failed)?
                {
                    let owner = self
                        .shared_bots
                        .owner_subject(&shared_bot_id)
                        .map_err(failed)?;
                    let draft = parse_draft(
                        &params,
                        &owner.member_id,
                        &owner.peer_device_id,
                    )?;
                    let message = self
                        .shared_bots
                        .submit_message(
                            &owner,
                            &shared_bot_id,
                            &idempotency_key,
                            draft,
                        )
                        .map_err(failed)?;
                    return RpcReply::value(&message);
                }
                Err(RpcError::Failed(format!(
                    "shared bots: no local membership for {shared_bot_id:?}"
                )))
            }
            Caller::Peer {
                device: Some(peer_device),
            } => {
                let claimed = optional_str(&params, &["memberId"]).map(str::to_string);
                let (member, device, subject) = self
                    .shared_bots
                    .subject_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                require_active_member(&member)?;
                require_active_member_device(&device)?;
                let draft = parse_draft(&params, &member.member_id, &peer_device)?;
                let message = self
                    .shared_bots
                    .submit_message(
                        &subject,
                        &shared_bot_id,
                        &idempotency_key,
                        draft,
                    )
                    .map_err(failed)?;
                RpcReply::value(&message)
            }
            _ => Err(RpcError::Failed(
                "SubmitSharedMessage needs this device's own app or an authenticated member peer"
                    .into(),
            )),
        }
    }

    fn pull_subject(
        &self,
        shared_bot_id: &str,
        params: &Value,
        resource: SharedResourceKind,
    ) -> Result<SharedSubject, RpcError> {
        let claimed = optional_str(params, &["memberId"]).map(str::to_string);
        match zeron_rpc::caller() {
            Caller::Local => {
                require_local()?;
                if self
                    .shared_bots
                    .is_local_owner(shared_bot_id)
                    .map_err(failed)?
                {
                    let owner = self
                        .shared_bots
                        .owner_subject(shared_bot_id)
                        .map_err(failed)?;
                    if let Some(claimed) = claimed.as_deref()
                        && claimed != owner.member_id
                    {
                        return Err(RpcError::Failed(format!(
                            "shared bots: {claimed:?} is not the owner member of this device's shared bot"
                        )));
                    }
                    return Ok(owner);
                }
                Err(RpcError::Failed(
                    "shared bot documents are pulled from their owner device".into(),
                ))
            }
            Caller::Peer {
                device: Some(peer_device),
            } => {
                let (member, device, subject) = self
                    .shared_bots
                    .subject_by_device(shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                require_active_member(&member)?;
                require_active_member_device(&device)?;
                if !check_shared_acl(&subject, resource, SharedAction::Read) {
                    return Err(RpcError::Failed(format!(
                        "shared bots: subject {:?} may not read {:?}",
                        subject.member_id, resource
                    )));
                }
                Ok(subject)
            }
            _ => Err(RpcError::Failed(
                "shared bot documents are only served to an authenticated paired member device"
                    .into(),
            )),
        }
    }

    fn pull_shared_bot_document(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let _subject = self.pull_subject(
            &shared_bot_id,
            &params,
            SharedResourceKind::MemberManagement,
        )?;
        let mut snapshot = self
            .shared_bots
            .export_snapshot(&shared_bot_id)
            .map_err(failed)?;
        if !snapshot.bot.share_messages {
            snapshot.messages.clear();
        }
        if !snapshot.bot.share_memory {
            snapshot.memory_proposals.clear();
        }
        let doc = crate::shared_bots_sync::snapshot_to_document(
            self.doc_host.device_id(),
            &snapshot,
        )
        .map_err(failed)?;
        let bytes = doc.to_bytes().map_err(failed)?;
        let encoded = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            &bytes,
        );
        RpcReply::value(&json!({
            "sharedBotId": shared_bot_id,
            "bytes": encoded,
            "revision": doc.generation(),
        }))
    }

    fn pull_shared_memory_document(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let _subject = self.pull_subject(
            &shared_bot_id,
            &params,
            SharedResourceKind::SharedMemory,
        )?;
        let bot = self
            .shared_bots
            .bot(&shared_bot_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!("shared bots: shared bot {shared_bot_id:?} does not exist"))
            })?;
        let mut snapshot = self
            .shared_bots
            .export_memory(&shared_bot_id)
            .map_err(failed)?;
        if !bot.share_memory {
            snapshot.entries.clear();
        }
        let doc = crate::shared_bots_sync::memory_to_document(
            self.doc_host.device_id(),
            &snapshot,
        )
        .map_err(failed)?;
        let bytes = doc.to_bytes().map_err(failed)?;
        let encoded = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            &bytes,
        );
        RpcReply::value(&json!({
            "sharedBotId": shared_bot_id,
            "bytes": encoded,
            "revision": doc.generation(),
        }))
    }

    fn pull_shared_bot_replica(&self, params: Value) -> Result<RpcReply, RpcError> {
        let shared_bot_id = required_str(&params, &["sharedBotId", "botId"])?;
        let peer_device = match zeron_rpc::caller() {
            Caller::Peer {
                device: Some(peer_device),
            } => peer_device,
            Caller::Peer { device: None } => {
                return Err(RpcError::Failed(
                    "shared bot replica releases are only served to an authenticated paired member device"
                        .into(),
                ));
            }
            _ => {
                return Err(RpcError::Failed(
                    "shared bot replica releases are peer-served read-only and never answered as a local write"
                        .into(),
                ));
            }
        };
        // Direct pairing is required; Shared Bot membership never substitutes
        // for an existing pinned link/book entry.
        let links = self.peer_links.as_ref().ok_or_else(|| {
            RpcError::Failed(
                "this engine has no paired direct peer link; pair the devices first".into(),
            )
        })?;
        if !links.has_peer(&peer_device) {
            return Err(RpcError::Failed(format!(
                "{peer_device} is not a paired direct peer device in this engine's host book; Shared Bot membership does not create a pairing"
            )));
        }
        let claimed = optional_str(&params, &["memberId"]).map(str::to_string);
        let (member, device, subject) = self
            .shared_bots
            .subject_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
            .map_err(failed)?;
        require_active_member(&member)?;
        require_active_member_device(&device)?;
        if !check_shared_acl(
            &subject,
            SharedResourceKind::MemberManagement,
            SharedAction::Read,
        ) {
            return Err(RpcError::Failed(format!(
                "shared bots: subject {:?} may not read verified releases",
                subject.member_id
            )));
        }
        let Some(release) = self
            .shared_bots
            .verified_latest_release(&shared_bot_id)
            .map_err(failed)?
        else {
            return RpcReply::value(&json!({
                "status": "unavailable",
                "sharedBotId": shared_bot_id,
            }));
        };
        let (snapshot, _) = self
            .shared_bots
            .decode_release_snapshots(&release)
            .map_err(failed)?;
        let active_in_release = snapshot.devices.iter().any(|device| {
            device.device_id == peer_device
                && device.state == SharedMemberState::Active
                && !device.legacy
                && snapshot.members.iter().any(|member| {
                    member.member_id == device.member_id
                        && member.state == SharedMemberState::Active
                })
        });
        if !active_in_release {
            return Err(RpcError::Failed(format!(
                "shared bots: peer device {peer_device:?} is not an active member device in the latest verified release"
            )));
        }
        let have_epoch = params
            .get("haveEpoch")
            .and_then(Value::as_u64)
            .or_else(|| params.get("epoch").and_then(Value::as_u64));
        let have_generation = params
            .get("haveGeneration")
            .and_then(Value::as_u64)
            .or_else(|| params.get("generation").and_then(Value::as_u64));
        if have_epoch == Some(release.epoch)
            && have_generation
                .map(|generation| generation >= release.generation)
                .unwrap_or(false)
        {
            return RpcReply::value(&json!({
                "status": "unchanged",
                "sharedBotId": shared_bot_id,
                "epoch": release.epoch,
                "generation": release.generation,
            }));
        }
        let release_value = serde_json::to_value(&release).map_err(failed)?;
        let mut response = json!({
            "status": "available",
            "sharedBotId": shared_bot_id,
            "epoch": release.epoch,
            "generation": release.generation,
            "release": release_value,
        });
        if let Value::Object(release_object) = &release_value {
            let fields = [
                "sharedBotId",
                "epoch",
                "generation",
                "ownerDeviceId",
                "ownerUserId",
                "issuedAt",
                "botDigest",
                "memoryDigest",
                "botSnapshot",
                "memorySnapshot",
                "signature",
            ];
            let extra: Vec<(String, Value)> = fields
                .into_iter()
                .filter_map(|field| {
                    release_object
                        .get(field)
                        .map(|value| (field.to_string(), value.clone()))
                })
                .collect();
            if let Some(object) = response.as_object_mut() {
                for (field, value) in extra {
                    object.insert(field, value);
                }
            }
        }
        RpcReply::value(&response)
    }
}
