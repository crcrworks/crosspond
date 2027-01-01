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
    SharedMessageDraft,
};
use crate::shared_redaction::SharedRedactionFilter;
use crate::EngineError;

/// `DocsStore` snapshot ids used for a member's pull-only Shared Bot and
/// Shared Memory checkpoints.
pub const SHARED_BOT_DOC_SNAPSHOT_PREFIX: &str = "shared-bot-doc-";
pub const SHARED_BOT_MEMORY_SNAPSHOT_PREFIX: &str = "shared-bot-memory-";

const POLL_INTERVAL: Duration = Duration::from_millis(150);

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

    async fn pull_membership(
        &self,
        membership: &LocalSharedMembership,
    ) -> Result<(), EngineError> {
        let latest = self.shared_bots.latest_release(&membership.shared_bot_id)?;
        let release_response = match self
            .call_owner(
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
            Err(error) => {
                if is_revoked_error(&error) {
                    let _ = self.shared_bots.set_local_membership_state(
                        &membership.shared_bot_id,
                        SharedMemberState::Revoked,
                        chrono::Utc::now(),
                    );
                }
                return Err(error);
            }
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
                let changed = self.shared_bots.install_release_from_owner(&release)?;
                let (snapshot, memory) =
                    self.shared_bots.decode_release_snapshots(&release)?;
                let mut doc = snapshot_to_document(&self.self_device, &snapshot)?;
                doc.set_replica(true);
                let doc_id = format!(
                    "{SHARED_BOT_DOC_SNAPSHOT_PREFIX}{}",
                    membership.shared_bot_id
                );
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
                let mut memory_doc =
                    memory_to_document(&self.self_device, &memory)?;
                memory_doc.set_replica(true);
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
                if changed || missing {
                    let bytes = memory_doc.to_bytes()?;
                    self.docs.save_snapshot(&memory_id, &bytes)?;
                    memory_doc.mark_saved();
                }
                return Ok(());
            }
            "unchanged" => return Ok(()),
            "unavailable" => {
                // Legacy v1 Shared Bots have no signed release yet and stay on
                // the owner-only pull path until migrated.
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
                    let _ = self.shared_bots.set_local_membership_state(
                        &membership.shared_bot_id,
                        SharedMemberState::Revoked,
                        chrono::Utc::now(),
                    );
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
                    let _ = self.shared_bots.set_local_membership_state(
                        &membership.shared_bot_id,
                        SharedMemberState::Revoked,
                        chrono::Utc::now(),
                    );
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
        Ok(())
    }

    async fn call_owner(
        &self,
        owner_device: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, EngineError> {
        let client = self
            .links
            .client(owner_device)
            .await
            .map_err(|error| other(format!("{owner_device}: {error}")))?;
        client
            .call(method, params)
            .await
            .map_err(|error| other(format!("{owner_device}: {error}")))
    }
}
