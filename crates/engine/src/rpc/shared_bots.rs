//! Shared Bot v1 RPC surface: owner/member invites over existing pinned direct
//! peer links, owner-verified profile updates and message submissions, member
//! revocation, pull-only document/memory replica sync (PR 3), and the local
//! read-only `GetSharedBots` / `WatchSharedBots` projection (PR 4).

use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zeron_proto::{
    SharedAction, SharedBot, SharedBotMember, SharedBotRole, SharedBotStatus, SharedMemberProfile,
    SharedMemberState, SharedMessageKind, SharedResourceKind, SharedSubject, check_shared_acl,
};
use zeron_rpc::{Caller, RpcError, RpcReply, methods};

use super::EngineRpc;
use crate::shared_bots::{
    SharedBotDocumentView, SharedBotSnapshot, SharedBotStore, SharedMessageDraft,
};

fn failed(error: impl std::fmt::Display) -> RpcError {
    RpcError::Failed(error.to_string())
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

impl EngineRpc {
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

    pub(super) async fn handle_shared_bots(
        &self,
        method: &str,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        match method {
            methods::SHARED_BOT_INVITE => self.shared_bot_invite(params).await,
            methods::ACCEPT_SHARED_BOT_INVITE => self.accept_shared_bot_invite(params).await,
            methods::REVOKE_SHARED_BOT_MEMBER => self.revoke_shared_bot_member(params).await,
            methods::UPDATE_MY_SHARED_MEMBER_PROFILE => {
                self.update_my_shared_member_profile(params).await
            }
            methods::SUBMIT_SHARED_MESSAGE => self.submit_shared_message(params).await,
            methods::PULL_SHARED_BOT_DOCUMENT => self.pull_shared_bot_document(params),
            methods::PULL_SHARED_MEMORY_DOCUMENT => self.pull_shared_memory_document(params),
            methods::GET_SHARED_BOTS => self.get_shared_bots(),
            methods::WATCH_SHARED_BOTS => self.watch_shared_bots(),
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
                let member = self
                    .shared_bots
                    .invite_member(&owner, &shared_bot_id, &member_id, &peer_device_id)
                    .map_err(failed)?;
                let snapshot = self
                    .shared_bots
                    .export_snapshot(&shared_bot_id)
                    .map_err(failed)?;
                let invite = json!({
                    "sharedBotId": shared_bot_id,
                    "memberId": member.member_id,
                    "peerDeviceId": member.peer_device_id,
                    "ownerDeviceId": self.doc_host.device_id(),
                    "ownerMemberId": snapshot.bot.owner_member_id,
                    "bot": serde_json::to_value(&snapshot.bot).map_err(failed)?,
                    "members": serde_json::to_value(&snapshot.members).map_err(failed)?,
                    "profiles": serde_json::to_value(&snapshot.profiles).map_err(failed)?,
                    "messages": serde_json::to_value(&snapshot.messages).map_err(failed)?,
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
                    profiles: match params.get("profiles").and_then(Value::as_array) {
                        Some(profiles) => profiles
                            .iter()
                            .map(|profile| parse_object(profile, "profile"))
                            .collect::<Result<Vec<SharedMemberProfile>, _>>()?,
                        None => Vec::new(),
                    },
                    messages: match params.get("messages").and_then(Value::as_array) {
                        Some(messages) => messages
                            .iter()
                            .map(|message| parse_object(message, "message"))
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
                self.shared_bots
                    .record_invite(
                        &shared_bot_id,
                        &owner_device,
                        &member_id,
                        snapshot,
                    )
                    .map_err(failed)?;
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
                let member = self
                    .shared_bots
                    .member_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                if member.state == SharedMemberState::Revoked {
                    return Err(RpcError::Failed(format!(
                        "shared bots: member {:?} is revoked",
                        member.member_id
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
                RpcReply::value(&accepted)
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
                let member = self
                    .shared_bots
                    .member_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                require_active_member(&member)?;
                let profile = parse_profile(&params, &member.member_id)?;
                let subject = SharedSubject::from_member(&member);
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
                let member = self
                    .shared_bots
                    .member_by_device(&shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                require_active_member(&member)?;
                let draft = parse_draft(&params, &member.member_id, &peer_device)?;
                let subject = SharedSubject::from_member(&member);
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
                let member = self
                    .shared_bots
                    .member_by_device(shared_bot_id, &peer_device, claimed.as_deref())
                    .map_err(failed)?;
                require_active_member(&member)?;
                let subject = SharedSubject::from_member(&member);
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
}
