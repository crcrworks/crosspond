//! Pull-only sync of owner-hosted Shared Bot documents to member replicas
//! (Shared Bot v1, PR 3).
//!
//! Reuses the existing pinned peer links (`PeerLinks`), the `DocsStore`
//! snapshot IDs, and the `RegistryDoc` row/document format. A member never
//! originates shared rows for an owner-hosted bot: the background pull loop
//! asks the owner for its current Shared Bot document and Shared Memory
//! document over the paired direct `/device/ws` link, stores each as a
//! pull-only `RegistryDoc` snapshot in this device's `DocsStore`, and installs
//! the extracted rows into the local replica (where local shared writes are
//! refused). A revocation refusal from the owner stops the loop for that
//! membership and records `revoked` locally.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use zeron_doc::RegistryDoc;
use zeron_proto::{
    KIND_SHARED_BOT_MEMBER_DEVICES, KIND_SHARED_BOT_MEMBERS, KIND_SHARED_BOTS,
    KIND_SHARED_MEMBER_PROFILES, KIND_SHARED_MEMORY_ENTRIES, KIND_SHARED_MEMORY_PROPOSALS,
    KIND_SHARED_MEMORY_REVISIONS, KIND_SHARED_MESSAGES, KIND_SHARED_ROOMS, SharedBot,
    SharedBotMember, SharedBotMemberDevice, SharedBotRelease, SharedMemberProfile, SharedMemberState,
    SharedMemoryEntry, SharedMemoryProposal, SharedMemoryRevision, SharedMessage, SharedOutboxState,
    SharedRoom,
};
use zeron_rpc::methods;
use zeron_sync::DocsStore;

use crate::peer_links::PeerLinks;
use crate::shared_bots::{
    LocalSharedMembership, SharedBotMemorySnapshot, SharedBotSnapshot, SharedBotStore,
    SharedBotSyncSource, SharedMessageDraft,
};
use crate::shared_redaction::SharedRedactionFilter;
use crate::EngineError;

/// `DocsStore` snapshot ids used for a member's pull-only Shared Bot and
/// Shared Memory checkpoints.
pub const SHARED_BOT_DOC_SNAPSHOT_PREFIX: &str = "shared-bot-doc-";
pub const SHARED_BOT_MEMORY_SNAPSHOT_PREFIX: &str = "shared-bot-memory-";

const POLL_INTERVAL: Duration = Duration::from_millis(150);

/// A single direct RPC to the owner or a peer is bounded so an unreachable
/// owner cannot stall the pull loop or block peer fallback. A timeout or
/// transport error is the only case that permits peer fallback (§6.3).
const DEVICE_CALL_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug)]
enum DeviceCallError {
    Transport(String),
    Revoked(String),
    Refused(String),
}

impl DeviceCallError {
    fn message(&self) -> &str {
        match self {
            Self::Transport(message) | Self::Revoked(message) | Self::Refused(message) => message,
        }
    }

    fn into_engine(self) -> EngineError {
        other(self.message())
    }
}

fn classify_rpc_error(device: &str, error: zeron_rpc::RpcError) -> DeviceCallError {
    let text = format!("{device}: {error}");
    if matches!(&error, zeron_rpc::RpcError::Failed(message) if message.to_ascii_lowercase().contains("revoked")) {
        return DeviceCallError::Revoked(text);
    }
    match error {
        zeron_rpc::RpcError::Transport(_) | zeron_rpc::RpcError::Closed => {
            DeviceCallError::Transport(text)
        }
        _ => DeviceCallError::Refused(text),
    }
}

fn release_revokes_local_device(
    snapshot: &SharedBotSnapshot,
    membership: &LocalSharedMembership,
    self_device: &str,
) -> bool {
    let member_revoked = snapshot.members.iter().any(|member| {
        member.member_id == membership.member_id && member.state == SharedMemberState::Revoked
    });
    let local_device_ids: Vec<&str> = [
        membership.device_id.as_deref(),
        Some(self_device),
    ]
    .into_iter()
    .flatten()
    .filter(|id| !id.trim().is_empty())
    .collect();
    let device_revoked = snapshot.devices.iter().any(|device| {
        device.member_id == membership.member_id
            && local_device_ids.contains(&device.device_id.as_str())
            && device.state == SharedMemberState::Revoked
    });
    member_revoked || device_revoked
}

fn other(message: impl Into<String>) -> EngineError {
    EngineError::Other(format!("shared bots sync: {}", message.into()))
}

fn entity_fields<T: Serialize>(value: &T) -> Result<BTreeMap<String, Value>, EngineError> {
    match serde_json::to_value(value).map_err(|error| other(format!("encode failed: {error}")))? {
        Value::Object(map) => Ok(map.into_iter().collect()),
        _ => Err(other("shared row did not encode as an object")),
    }
}

fn row_entity<T: DeserializeOwned>(
    fields: BTreeMap<String, Value>,
) -> Result<T, EngineError> {
    serde_json::from_value(Value::Object(fields.into_iter().collect()))
        .map_err(|error| other(format!("decode failed: {error}")))
}

fn put_row<T: Serialize>(
    doc: &mut RegistryDoc,
    kind: &str,
    id: &str,
    value: &T,
) -> Result<(), EngineError> {
    let fields = entity_fields(value)?;
    doc.apply_peer_write(kind, id, fields, false)?;
    Ok(())
}

/// Encode a Shared Bot snapshot as the rows of a dedicated `RegistryDoc`.
/// This is the document carried by `PullSharedBotDocument` and written to the
/// member's checkpoint.
pub fn snapshot_to_document(
    owner_device: &str,
    snapshot: &SharedBotSnapshot,
) -> Result<RegistryDoc, EngineError> {
    let mut doc = RegistryDoc::new(owner_device);
    doc.set_local_only(true);
    put_row(&mut doc, KIND_SHARED_BOTS, &snapshot.bot.id, &snapshot.bot)?;
    for member in &snapshot.members {
        put_row(
            &mut doc,
            KIND_SHARED_BOT_MEMBERS,
            &member.member_id,
            member,
        )?;
    }
    for device in &snapshot.devices {
        put_row(
            &mut doc,
            KIND_SHARED_BOT_MEMBER_DEVICES,
            &format!("{}:{}", device.member_id, device.device_id),
            device,
        )?;
    }
    for profile in &snapshot.profiles {
        put_row(
            &mut doc,
            KIND_SHARED_MEMBER_PROFILES,
            &profile.member_id,
            profile,
        )?;
    }
    for room in &snapshot.rooms {
        put_row(&mut doc, KIND_SHARED_ROOMS, &room.id, room)?;
    }
    for message in &snapshot.messages {
        put_row(&mut doc, KIND_SHARED_MESSAGES, &message.id, message)?;
    }
    for proposal in &snapshot.memory_proposals {
        put_row(&mut doc, KIND_SHARED_MEMORY_PROPOSALS, &proposal.id, proposal)?;
    }
    Ok(doc)
}

/// Read a Shared Bot snapshot back from its dedicated `RegistryDoc`.
pub fn snapshot_from_document(doc: &RegistryDoc) -> Result<SharedBotSnapshot, EngineError> {
    let bot: SharedBot = doc
        .rows_of_kind(KIND_SHARED_BOTS)
        .into_iter()
        .find_map(|(_, fields)| row_entity::<SharedBot>(fields).ok())
        .ok_or_else(|| other("shared bot document has no bot row"))?;
    let members = doc
        .rows_of_kind(KIND_SHARED_BOT_MEMBERS)
        .into_iter()
        .map(|(_, fields)| row_entity::<SharedBotMember>(fields))
        .collect::<Result<Vec<_>, _>>()?;
    let devices = doc
        .rows_of_kind(KIND_SHARED_BOT_MEMBER_DEVICES)
        .into_iter()
        .map(|(_, fields)| row_entity::<SharedBotMemberDevice>(fields))
        .collect::<Result<Vec<_>, _>>()?;
    let profiles = doc
        .rows_of_kind(KIND_SHARED_MEMBER_PROFILES)
        .into_iter()
        .map(|(_, fields)| row_entity::<SharedMemberProfile>(fields))
        .collect::<Result<Vec<_>, _>>()?;
    let rooms = doc
        .rows_of_kind(KIND_SHARED_ROOMS)
        .into_iter()
        .map(|(_, fields)| row_entity::<SharedRoom>(fields))
        .collect::<Result<Vec<_>, _>>()?;
    let messages = doc
        .rows_of_kind(KIND_SHARED_MESSAGES)
        .into_iter()
        .map(|(_, fields)| row_entity::<SharedMessage>(fields))
        .collect::<Result<Vec<_>, _>>()?;
    let memory_proposals = doc
        .rows_of_kind(KIND_SHARED_MEMORY_PROPOSALS)
        .into_iter()
        .map(|(_, fields)| row_entity::<SharedMemoryProposal>(fields))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SharedBotSnapshot {
        bot,
        members,
        devices,
        profiles,
        rooms,
        messages,
        memory_proposals,
    })
}

/// Encode the Shared Memory snapshot as the rows of its own `RegistryDoc`.
pub fn memory_to_document(
    owner_device: &str,
    snapshot: &SharedBotMemorySnapshot,
) -> Result<RegistryDoc, EngineError> {
    let mut doc = RegistryDoc::new(owner_device);
    doc.set_local_only(true);
    for entry in &snapshot.entries {
        put_row(&mut doc, KIND_SHARED_MEMORY_ENTRIES, &entry.key, entry)?;
    }
    for revision in &snapshot.revisions {
        put_row(
            &mut doc,
            KIND_SHARED_MEMORY_REVISIONS,
            &format!("{}@{}", revision.key, revision.revision),
            revision,
        )?;
    }
    Ok(doc)
}

/// Read the Shared Memory snapshot back from its dedicated `RegistryDoc`.
pub fn memory_from_document(
    doc: &RegistryDoc,
) -> Result<SharedBotMemorySnapshot, EngineError> {
    let entries = doc
        .rows_of_kind(KIND_SHARED_MEMORY_ENTRIES)
        .into_iter()
        .map(|(_, fields)| row_entity::<SharedMemoryEntry>(fields))
        .collect::<Result<Vec<_>, _>>()?;
    let mut revisions = doc
        .rows_of_kind(KIND_SHARED_MEMORY_REVISIONS)
        .into_iter()
        .map(|(_, fields)| row_entity::<SharedMemoryRevision>(fields))
        .collect::<Result<Vec<_>, _>>()?;
    revisions.sort_by(|a, b| a.key.cmp(&b.key).then(a.revision.cmp(&b.revision)));
    Ok(SharedBotMemorySnapshot {
        entries,
        revisions,
    })
}

fn decode_document_bytes(response: &Value) -> Result<Vec<u8>, EngineError> {
    let encoded = response
        .get("bytes")
        .and_then(Value::as_str)
        .ok_or_else(|| other("pull response did not carry document bytes"))?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| other(format!("invalid document bytes: {error}")))
}

fn is_revoked_error(error: &EngineError) -> bool {
    error.to_string().to_ascii_lowercase().contains("revoked")
}

fn is_room_unavailable_error(error: &EngineError) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    text.contains("room")
        && (text.contains("archived")
            || text.contains("does not exist")
            || text.contains("not found")
            || text.contains("invalid shared room"))
}

/// The member-side pull loop for Shared Bot replicas.
pub struct SharedBotSync {
    shared_bots: SharedBotStore,
    docs: Arc<DocsStore>,
    links: Arc<PeerLinks>,
    self_device: String,
    started: AtomicBool,
}

impl SharedBotSync {
    pub fn new(
        shared_bots: SharedBotStore,
        docs: Arc<DocsStore>,
        links: Arc<PeerLinks>,
        self_device: impl Into<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            shared_bots,
            docs,
            links,
            self_device: self_device.into(),
            started: AtomicBool::new(false),
        })
    }

    /// Start pulling active local memberships until this sync value is dropped.
    /// Safe to call more than once; only the first starts the loop.
    pub fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(POLL_INTERVAL).await;
                let Some(sync) = weak.upgrade() else {
                    return;
                };
                sync.tick().await;
            }
        });
    }

    async fn tick(&self) {
        let memberships = match self.shared_bots.local_memberships() {
            Ok(memberships) => memberships,
            Err(error) => {
                tracing::warn!(%error, "shared bots sync: could not list local memberships");
                return;
            }
        };
        for membership in memberships {
            if membership.state != SharedMemberState::Active {
                continue;
            }
            if let Err(error) = self.pull_membership(&membership).await {
                tracing::debug!(
                    shared_bot = %membership.shared_bot_id,
                    owner = %membership.owner_device_id,
                    %error,
                    "shared bots sync: pull did not complete"
                );
                continue;
            }
            match self.flush_outbox_once(&membership).await {
                Ok(0) => {}
                Ok(_) => {
                    if let Err(error) = self.pull_membership(&membership).await {
                        tracing::debug!(
                            shared_bot = %membership.shared_bot_id,
                            owner = %membership.owner_device_id,
                            %error,
                            "shared bots sync: refresh after outbox flush did not complete"
                        );
                    }
                }
                Err(error) => tracing::debug!(
                    shared_bot = %membership.shared_bot_id,
                    owner = %membership.owner_device_id,
                    %error,
                    "shared bots sync: outbox flush did not complete"
                ),
            }
        }
    }

    /// Pull one membership immediately (best-effort refresh after an accepted
    /// write). Errors are returned so callers can decide whether to log them;
    /// the background loop also retries.
    pub async fn pull_once(&self, membership: &LocalSharedMembership) -> Result<(), EngineError> {
        self.pull_membership(membership).await
    }

    /// Submit every pending local outbox row for `membership` to the owner
    /// exactly as an idempotent `SubmitSharedMessage`. Returns how many rows
    /// were newly accepted this call. Rows are redacted again at the sender
    /// boundary before leaving; a blocked row keeps its pending state and no
    /// shared-log row is created. Network/owner-offline errors also leave rows
    /// pending, and a later flush retries the same idempotency keys so the
    /// owner returns the existing row instead of appending a duplicate.
    pub async fn flush_outbox_once(
        &self,
        membership: &LocalSharedMembership,
    ) -> Result<usize, EngineError> {
        self.flush_outbox_with_filter(membership, &SharedRedactionFilter::global())
            .await
    }

    pub(crate) async fn flush_outbox_with_filter(
        &self,
        membership: &LocalSharedMembership,
        filter: &SharedRedactionFilter,
    ) -> Result<usize, EngineError> {
        if membership.state == SharedMemberState::Revoked {
            return Err(other(format!(
                "member {:?} is revoked; submissions are stopped",
                membership.member_id
            )));
        }
        if membership.state != SharedMemberState::Active {
            return Err(other(format!(
                "member {:?} is not active yet",
                membership.member_id
            )));
        }
        let pending = self
            .shared_bots
            .outbox(&membership.shared_bot_id)?
            .into_iter()
            .filter(|item| item.state == SharedOutboxState::Pending)
            .collect::<Vec<_>>();
        let rooms = self.shared_bots.rooms(&membership.shared_bot_id)?;
        let mut accepted = 0usize;
        for item in pending {
            let room_active = rooms
                .iter()
                .any(|room| room.id == item.room_id && !room.is_archived());
            if !room_active {
                self.shared_bots.mark_outbox_blocked(
                    &membership.shared_bot_id,
                    &item.idempotency_key,
                )?;
                continue;
            }
            let mut draft = SharedMessageDraft {
                room_id: item.room_id.clone(),
                author_member_id: membership.member_id.clone(),
                author_device_id: self.self_device.clone(),
                kind: item.kind,
                text: item.payload.text.clone(),
                reply_to: item.payload.reply_to.clone(),
                created_at: chrono::Utc::now(),
            };
            let filtered = filter
                .filter_draft_for_send(&draft)
                .map_err(|blocked| other(format!("{blocked} (preview: {})", blocked.preview)))?;
            draft.kind = filtered.payload.kind;
            draft.text = filtered.payload.text;
            draft.reply_to = filtered.payload.reply_to;
            let response = match self
                .call_owner(
                    &membership.owner_device_id,
                    methods::SUBMIT_SHARED_MESSAGE,
                    serde_json::json!({
                        "sharedBotId": membership.shared_bot_id,
                        "memberId": membership.member_id,
                        "idempotencyKey": item.idempotency_key,
                        "draft": draft,
                    }),
                )
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    if is_revoked_error(&error) {
                        let _ = self.shared_bots.set_local_membership_state(
                            &membership.shared_bot_id,
                            SharedMemberState::Revoked,
                            chrono::Utc::now(),
                        );
                        return Err(error);
                    }
                    if is_room_unavailable_error(&error) {
                        self.shared_bots.mark_outbox_blocked(
                            &membership.shared_bot_id,
                            &item.idempotency_key,
                        )?;
                        continue;
                    }
                    return Err(error);
                }
            };
            let message: SharedMessage = serde_json::from_value(response).map_err(|error| {
                other(format!(
                    "owner response for outbox row {:?} was not a shared message: {error}",
                    item.idempotency_key
                ))
            })?;
            self.shared_bots.mark_outbox_accepted(
                &membership.shared_bot_id,
                &item.idempotency_key,
                &message,
            )?;
            accepted += 1;
        }
        Ok(accepted)
    }

    fn persist_release_documents(
        &self,
        shared_bot_id: &str,
        snapshot: &SharedBotSnapshot,
        memory: &SharedBotMemorySnapshot,
        changed: bool,
    ) -> Result<(), EngineError> {
        let mut doc = snapshot_to_document(&self.self_device, snapshot)?;
        doc.set_replica(true);
        let doc_id = format!("{SHARED_BOT_DOC_SNAPSHOT_PREFIX}{shared_bot_id}");
        let missing = self
            .docs
            .load_snapshot(&doc_id)
            .ok()
            .flatten()
            .is_none();
        if changed || missing {
            let bytes = doc.to_bytes()?;
            self.docs.save_snapshot(&doc_id, &bytes)?;
            doc.mark_saved();
        }
        let mut memory_doc = memory_to_document(&self.self_device, memory)?;
        memory_doc.set_replica(true);
        let memory_id = format!("{SHARED_BOT_MEMORY_SNAPSHOT_PREFIX}{shared_bot_id}");
        let missing = self
            .docs
            .load_snapshot(&memory_id)
            .ok()
            .flatten()
            .is_none();
        if changed || missing {
            let bytes = memory_doc.to_bytes()?;
            self.docs.save_snapshot(&memory_id, &bytes)?;
            memory_doc.mark_saved();
        }
        Ok(())
    }

    fn record_sync(
        &self,
        membership: &LocalSharedMembership,
        source: SharedBotSyncSource,
        peer_device_id: Option<&str>,
        epoch: Option<u64>,
        generation: Option<u64>,
    ) -> Result<(), EngineError> {
        self.shared_bots.record_local_sync_state(
            &membership.shared_bot_id,
            source,
            peer_device_id,
            epoch,
            generation,
            chrono::Utc::now(),
        )?;
        Ok(())
    }

    fn mark_local_revoked(&self, membership: &LocalSharedMembership) {
        if let Err(error) = self.shared_bots.set_local_membership_state(
            &membership.shared_bot_id,
            SharedMemberState::Revoked,
            chrono::Utc::now(),
        ) {
            tracing::warn!(
                shared_bot = %membership.shared_bot_id,
                %error,
                "shared bots sync: could not record local revocation"
            );
        }
    }

    async fn pull_membership(
        &self,
        membership: &LocalSharedMembership,
    ) -> Result<(), EngineError> {
        let latest = self
            .shared_bots
            .verified_latest_release(&membership.shared_bot_id)?;
        let release_response = match self
            .call_device_outcome(
                &membership.owner_device_id,
                methods::PULL_SHARED_BOT_REPLICA,
                serde_json::json!({
                    "sharedBotId": membership.shared_bot_id,
                    "memberId": membership.member_id,
                    "haveEpoch": latest.as_ref().map(|release| release.epoch),
                    "haveGeneration": latest.as_ref().map(|release| release.generation),
                }),
            )
            .await
        {
            Ok(response) => response,
            Err(DeviceCallError::Revoked(message)) => {
                self.mark_local_revoked(membership);
                return Err(other(message));
            }
            Err(DeviceCallError::Transport(message)) => {
                tracing::debug!(
                    shared_bot = %membership.shared_bot_id,
                    owner = %membership.owner_device_id,
                    %message,
                    "shared bots sync: owner unreachable; trying active paired peer fallback"
                );
                return self.pull_from_peer_fallback(membership, &message).await;
            }
            Err(DeviceCallError::Refused(message)) => return Err(other(message)),
        };
        let status = release_response
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match status {
            "available" | "changed" => {
                let release_value = release_response
                    .get("release")
                    .cloned()
                    .unwrap_or_else(|| release_response.clone());
                let release: SharedBotRelease =
                    serde_json::from_value(release_value).map_err(|error| {
                        other(format!("owner release did not decode: {error}"))
                    })?;
                if release.shared_bot_id != membership.shared_bot_id
                    || release.owner_device_id != membership.owner_device_id
                {
                    return Err(other(format!(
                        "owner returned a release for another shared bot or owner device"
                    )));
                }
                let changed = self.shared_bots.install_release_from_owner(&release)?;
                let (snapshot, memory) =
                    self.shared_bots.decode_release_snapshots(&release)?;
                self.persist_release_documents(
                    &membership.shared_bot_id,
                    &snapshot,
                    &memory,
                    changed,
                )?;
                let revoked =
                    release_revokes_local_device(&snapshot, membership, &self.self_device);
                self.record_sync(
                    membership,
                    SharedBotSyncSource::Owner,
                    None,
                    Some(release.epoch),
                    Some(release.generation),
                )?;
                if revoked {
                    self.mark_local_revoked(membership);
                    return Err(other(format!(
                        "owner release epoch {} generation {} revokes this device",
                        release.epoch, release.generation
                    )));
                }
                return Ok(());
            }
            "unchanged" => {
                let epoch = release_response
                    .get("epoch")
                    .and_then(Value::as_u64)
                    .or_else(|| latest.as_ref().map(|release| release.epoch));
                let generation = release_response
                    .get("generation")
                    .and_then(Value::as_u64)
                    .or_else(|| latest.as_ref().map(|release| release.generation));
                self.record_sync(
                    membership,
                    SharedBotSyncSource::Owner,
                    None,
                    epoch,
                    generation,
                )?;
                return Ok(());
            }
            "unavailable" => {
                // Legacy v1 Shared Bots have no signed release yet and stay on
                // the owner-only pull path until migrated. They never fall
                // back to a peer release stream.
            }
            _ => {
                return Err(other(format!(
                    "owner returned an unsupported replica status {:?}",
                    status
                )));
            }
        }

        let params = serde_json::json!({
            "sharedBotId": membership.shared_bot_id,
            "memberId": membership.member_id,
        });

        let doc_response = match self
            .call_owner(
                &membership.owner_device_id,
                methods::PULL_SHARED_BOT_DOCUMENT,
                params.clone(),
            )
            .await
        {
            Ok(response) => response,
            Err(error) => {
                if is_revoked_error(&error) {
                    self.mark_local_revoked(membership);
                }
                return Err(error);
            }
        };
        let doc_bytes = decode_document_bytes(&doc_response)?;
        let mut doc = RegistryDoc::from_bytes(&doc_bytes, &self.self_device)?;
        doc.set_replica(true);
        let snapshot = snapshot_from_document(&doc)?;
        let changed = self.shared_bots.install_replica_snapshot(&snapshot)?;
        let snapshot_id = format!(
            "{SHARED_BOT_DOC_SNAPSHOT_PREFIX}{}",
            membership.shared_bot_id
        );
        let missing = self
            .docs
            .load_snapshot(&snapshot_id)
            .ok()
            .flatten()
            .is_none();
        if changed || missing {
            let bytes = doc.to_bytes()?;
            self.docs.save_snapshot(&snapshot_id, &bytes)?;
            doc.mark_saved();
        }

        let memory_response = match self
            .call_owner(
                &membership.owner_device_id,
                methods::PULL_SHARED_MEMORY_DOCUMENT,
                params,
            )
            .await
        {
            Ok(response) => response,
            Err(error) => {
                if is_revoked_error(&error) {
                    self.mark_local_revoked(membership);
                }
                return Err(error);
            }
        };
        let memory_bytes = decode_document_bytes(&memory_response)?;
        let mut memory_doc = RegistryDoc::from_bytes(&memory_bytes, &self.self_device)?;
        memory_doc.set_replica(true);
        let memory = memory_from_document(&memory_doc)?;
        let memory_changed = self
            .shared_bots
            .install_replica_memory(&membership.shared_bot_id, &memory)?;
        let memory_id = format!(
            "{SHARED_BOT_MEMORY_SNAPSHOT_PREFIX}{}",
            membership.shared_bot_id
        );
        let missing = self
            .docs
            .load_snapshot(&memory_id)
            .ok()
            .flatten()
            .is_none();
        if memory_changed || missing {
            let bytes = memory_doc.to_bytes()?;
            self.docs.save_snapshot(&memory_id, &bytes)?;
            memory_doc.mark_saved();
        }
        self.record_sync(
            membership,
            SharedBotSyncSource::Owner,
            None,
            None,
            None,
        )?;
        Ok(())
    }

    fn peer_candidates(
        &self,
        membership: &LocalSharedMembership,
        local_release: &SharedBotRelease,
    ) -> Result<Vec<String>, EngineError> {
        let (snapshot, _) = self
            .shared_bots
            .decode_release_snapshots(local_release)?;
        let mut candidates = Vec::new();
        for device in &snapshot.devices {
            if device.state != SharedMemberState::Active || device.legacy {
                continue;
            }
            if device.device_id == self.self_device
                || device.device_id == membership.owner_device_id
            {
                continue;
            }
            if let Some(local_device) = membership.device_id.as_deref()
                && device.device_id == local_device
            {
                continue;
            }
            let member_active = snapshot.members.iter().any(|member| {
                member.member_id == device.member_id
                    && member.state == SharedMemberState::Active
            });
            if !member_active || !self.links.has_peer(&device.device_id) {
                continue;
            }
            if !candidates.contains(&device.device_id) {
                candidates.push(device.device_id.clone());
            }
        }
        Ok(candidates)
    }

    async fn pull_from_peer_fallback(
        &self,
        membership: &LocalSharedMembership,
        owner_error: &str,
    ) -> Result<(), EngineError> {
        // Candidates come only from the latest verified release this device
        // already holds, restricted to active non-legacy member devices (not
        // self, not owner) with an existing pinned direct pairing. Membership
        // never creates or auto-pairs a link.
        let Some(local_release) = self
            .shared_bots
            .verified_latest_release(&membership.shared_bot_id)?
        else {
            return Err(other(format!(
                "{owner_error}; peer fallback needs a verified local release and no peer candidate is usable"
            )));
        };
        let candidates = self.peer_candidates(membership, &local_release)?;
        if candidates.is_empty() {
            return Err(other(format!(
                "{owner_error}; no paired active member device is available for peer fallback"
            )));
        }
        let current = Some(&local_release);
        let have_epoch = Some(local_release.epoch);
        let have_generation = Some(local_release.generation);
        let mut available: Vec<(String, SharedBotRelease)> = Vec::new();
        let mut equivocated: Vec<(u64, u64)> = Vec::new();
        let mut confirmed_unchanged: Option<(String, u64, u64)> = None;
        let mut last_error = owner_error.to_string();
        for peer_device in candidates {
            let response = match self
                .call_device_outcome(
                    &peer_device,
                    methods::PULL_SHARED_BOT_REPLICA,
                    serde_json::json!({
                        "sharedBotId": membership.shared_bot_id,
                        "memberId": membership.member_id,
                        "haveEpoch": have_epoch,
                        "haveGeneration": have_generation,
                    }),
                )
                .await
            {
                Ok(response) => response,
                Err(DeviceCallError::Revoked(message)) => {
                    // A paired active member only refuses with `revoked` after
                    // its verified release says this device is revoked. Stop
                    // syncing and mark the local binding revoked.
                    self.mark_local_revoked(membership);
                    return Err(other(message));
                }
                Err(DeviceCallError::Transport(message))
                | Err(DeviceCallError::Refused(message)) => {
                    tracing::debug!(
                        shared_bot = %membership.shared_bot_id,
                        peer = %peer_device,
                        %message,
                        "shared bots sync: peer candidate did not answer"
                    );
                    last_error = message;
                    continue;
                }
            };
            let status = response
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match status {
                "available" | "changed" => {
                    let release_value = response
                        .get("release")
                        .cloned()
                        .unwrap_or_else(|| response.clone());
                    let release: SharedBotRelease =
                        match serde_json::from_value(release_value) {
                            Ok(release) => release,
                            Err(error) => {
                                last_error =
                                    format!("{peer_device}: release did not decode: {error}");
                                continue;
                            }
                        };
                    if release.shared_bot_id != membership.shared_bot_id
                        || release.owner_device_id != membership.owner_device_id
                    {
                        tracing::warn!(
                            shared_bot = %membership.shared_bot_id,
                            peer = %peer_device,
                            shared_bot_id = %release.shared_bot_id,
                            owner = %release.owner_device_id,
                            "shared bots sync: refusing a peer release for another shared bot or owner device"
                        );
                        last_error = format!(
                            "{peer_device}: release does not belong to this shared bot and owner device"
                        );
                        continue;
                    }
                    if let Err(error) = self.shared_bots.verify_release(&release) {
                        tracing::warn!(
                            shared_bot = %membership.shared_bot_id,
                            peer = %peer_device,
                            %error,
                            "shared bots sync: refusing an unverified peer release"
                        );
                        last_error = format!("{peer_device}: {error}");
                        continue;
                    }
                    if let Some(current) = current {
                        if release.epoch < current.epoch {
                            last_error = format!(
                                "{peer_device}: peer release epoch {} is older than {}",
                                release.epoch, current.epoch
                            );
                            continue;
                        }
                        if release.epoch > current.epoch {
                            tracing::warn!(
                                shared_bot = %membership.shared_bot_id,
                                peer = %peer_device,
                                current_epoch = current.epoch,
                                peer_epoch = release.epoch,
                                "shared bots sync: refusing to auto-adopt a peer's new epoch"
                            );
                            last_error = format!(
                                "{peer_device}: peer release cannot switch epoch from {} to {} without the owner",
                                current.epoch, release.epoch
                            );
                            continue;
                        }
                        if release.generation < current.generation {
                            last_error = format!(
                                "{peer_device}: peer release generation {} is older than {}",
                                release.generation, current.generation
                            );
                            continue;
                        }
                        if release.generation == current.generation
                            && (release.bot_digest != current.bot_digest
                                || release.memory_digest != current.memory_digest)
                        {
                            tracing::warn!(
                                shared_bot = %membership.shared_bot_id,
                                peer = %peer_device,
                                epoch = release.epoch,
                                generation = release.generation,
                                "shared bots sync: refusing a peer release with an equivocating digest"
                            );
                            last_error = format!(
                                "{peer_device}: peer release double-signature at epoch {} generation {}",
                                release.epoch, release.generation
                            );
                            continue;
                        }
                    }
                    let key = (release.epoch, release.generation);
                    if equivocated.contains(&key) {
                        last_error = format!(
                            "{peer_device}: peer release double-signature at epoch {} generation {}",
                            release.epoch, release.generation
                        );
                        continue;
                    }
                    if let Some((other_peer, existing)) = available
                        .iter()
                        .find(|(_, existing)| {
                            existing.epoch == release.epoch
                                && existing.generation == release.generation
                        })
                    {
                        if existing.bot_digest != release.bot_digest
                            || existing.memory_digest != release.memory_digest
                        {
                            tracing::warn!(
                                shared_bot = %membership.shared_bot_id,
                                peer = %peer_device,
                                other_peer = %other_peer,
                                epoch = release.epoch,
                                generation = release.generation,
                                "shared bots sync: refusing conflicting peer releases for the same epoch and generation"
                            );
                            last_error = format!(
                                "{peer_device}: peer release double-signature at epoch {} generation {}",
                                release.epoch, release.generation
                            );
                            equivocated.push(key);
                            available.retain(|(_, candidate)| {
                                candidate.epoch != release.epoch
                                    || candidate.generation != release.generation
                            });
                            continue;
                        }
                    }
                    available.push((peer_device, release));
                }
                "unchanged" => {
                    let epoch = response
                        .get("epoch")
                        .and_then(Value::as_u64)
                        .or(current.map(|release| release.epoch));
                    let generation = response
                        .get("generation")
                        .and_then(Value::as_u64)
                        .or(current.map(|release| release.generation));
                    match (current, epoch, generation) {
                        (Some(current), Some(epoch), Some(generation))
                            if epoch == current.epoch && generation == current.generation =>
                        {
                            confirmed_unchanged = Some((peer_device, epoch, generation));
                        }
                        _ => {
                            // A peer behind the local verified release answers
                            // `unchanged` because the caller's haveGeneration
                            // is newer. That does not verify the current
                            // replica and must not downgrade the recorded
                            // generation; keep the local copy and metadata.
                            last_error = format!(
                                "{peer_device}: peer answered unchanged for an older release"
                            );
                        }
                    }
                }
                "unavailable" => {}
                other => {
                    last_error = format!(
                        "{peer_device}: unsupported replica status {other:?}"
                    );
                }
            }
        }
        // Adopt the highest valid epoch/generation among all verified peers.
        // Peer ties in the same epoch/generation are the same owner-signed
        // release; differing digests were refused above.
        available.sort_by(|a, b| {
            b.1.epoch
                .cmp(&a.1.epoch)
                .then(b.1.generation.cmp(&a.1.generation))
        });
        for (peer_device, release) in available {
            match self.shared_bots.install_release(&release) {
                Ok(changed) => {
                    let (snapshot, memory) =
                        self.shared_bots.decode_release_snapshots(&release)?;
                    self.persist_release_documents(
                        &membership.shared_bot_id,
                        &snapshot,
                        &memory,
                        changed,
                    )?;
                    let revoked =
                        release_revokes_local_device(&snapshot, membership, &self.self_device);
                    self.record_sync(
                        membership,
                        SharedBotSyncSource::Peer,
                        Some(&peer_device),
                        Some(release.epoch),
                        Some(release.generation),
                    )?;
                    if revoked {
                        self.mark_local_revoked(membership);
                        return Err(other(format!(
                            "peer {peer_device} release epoch {} generation {} revokes this device",
                            release.epoch, release.generation
                        )));
                    }
                    return Ok(());
                }
                Err(error) => {
                    tracing::warn!(
                        shared_bot = %membership.shared_bot_id,
                        peer = %peer_device,
                        %error,
                        "shared bots sync: peer release was refused on install"
                    );
                    last_error = format!("{peer_device}: {error}");
                }
            }
        }
        if let Some((peer_device, epoch, generation)) = confirmed_unchanged {
            self.record_sync(
                membership,
                SharedBotSyncSource::Peer,
                Some(&peer_device),
                Some(epoch),
                Some(generation),
            )?;
            return Ok(());
        }
        Err(other(last_error))
    }

    async fn call_device_outcome(
        &self,
        device: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, DeviceCallError> {
        let call = async {
            let client = self
                .links
                .client(device)
                .await
                .map_err(|error| classify_rpc_error(device, error))?;
            client
                .call(method, params)
                .await
                .map_err(|error| classify_rpc_error(device, error))
        };
        match tokio::time::timeout(DEVICE_CALL_TIMEOUT, call).await {
            Ok(result) => result,
            Err(_) => Err(DeviceCallError::Transport(format!(
                "{device}: request timed out after {}s",
                DEVICE_CALL_TIMEOUT.as_secs()
            ))),
        }
    }

    async fn call_owner(
        &self,
        owner_device: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, EngineError> {
        self.call_device_outcome(owner_device, method, params)
            .await
            .map_err(DeviceCallError::into_engine)
    }
}
