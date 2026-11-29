//! Commitments on the IPC: the durable ledger of open obligations, and who may
//! read or change it (issue #63, ADR 0018).
//!
//! A commitment is a bot's own debt, and its whole point is that durable truth
//! is not the model's memory: the row lives in `commitments.json`, is closed
//! with a resolution that can be audited, and is raised by the engine's
//! watchdog (`crate::commitments`), never by prose in a transcript.
//!
//! The gate is the automations' gate: an agent caller works as **the bot whose
//! conversation is calling**, and the `botId` it sent is replaced with that bot
//! before anything is read or written, so one bot can neither see nor close
//! another bot's obligations. A chat that is not a bot's own conversation (a
//! child thread, a person's chat) is refused by name. The app and a peer device
//! name the bot themselves — the first is what a later sidepane's "who is
//! waiting on what" reads through.

use chrono::Utc;
use zeron_proto::commitment::{
    Commitment, CommitmentRef, CommitmentResolution, CommitmentStatus, DEFAULT_CHECK_MINUTES,
};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

impl EngineRpc {
    /// `CreateCommitment {botId?, title, description?, checkAt?, refs?,
    /// sourceChatId?, sourceThreadId?}` → the row.
    pub(super) fn create_commitment(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            title: String,
            #[serde(default)]
            description: Option<String>,
            #[serde(default)]
            check_at: Option<chrono::DateTime<Utc>>,
            #[serde(default)]
            refs: Option<Vec<CommitmentRef>>,
            #[serde(default)]
            source_chat_id: Option<String>,
            #[serde(default)]
            source_thread_id: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
        // An agent makes its own bot's obligations, never another bot's — and
        // the conversation it is running in is where the obligation was raised.
        if let Some(calling) = super::bot_threads::calling_chat() {
            p.bot_id = Some(self.bot_conversation(&calling)?);
            p.source_chat_id = Some(calling);
        }
        let bot_id = p
            .bot_id
            .ok_or_else(|| RpcError::BadParams("a commitment needs a botId".into()))?;
        let bot = self
            .workspace
            .bot(&bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it owes nothing here",
                bot.id
            )));
        }
        let store = self.commitment_store()?;
        let now = Utc::now();
        let check_at = p.check_at.unwrap_or_else(|| {
            now + chrono::Duration::minutes(DEFAULT_CHECK_MINUTES)
        });
        let row = Commitment {
            id: format!("commitment-{}", crate::new_id()),
            bot_id: bot.id.clone(),
            title: p.title,
            description: p.description.unwrap_or_default(),
            status: CommitmentStatus::Pending,
            source_chat_id: p.source_chat_id,
            source_thread_id: p.source_thread_id,
            check_at,
            refs: p.refs.unwrap_or_default(),
            closing: None,
            wake: Default::default(),
            created_at: now,
            updated_at: now,
        };
        let stored = store.insert(row, now).map_err(RpcError::Failed)?;
        tracing::info!(commitment = %stored.id, bot = %stored.bot_id,
            "a commitment was written");
        RpcReply::value(&self.commitment_view(&stored))
    }

    /// `ListCommitments {botId?, status?, includeClosed?, limit?}` →
    /// `{commitments}`: who is waiting on what, soonest check first.
    pub(super) fn list_commitments(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            status: Option<String>,
            #[serde(default)]
            include_closed: bool,
            #[serde(default)]
            limit: Option<usize>,
        }
        let Some(store) = self.doc_host.commitments() else {
            return RpcReply::value(&serde_json::json!({ "commitments": [] }));
        };
        let mut p: Params = super::parse_params(params)?;
        // An agent reads its own bot's, whatever it named.
        if let Some(calling) = super::bot_threads::calling_chat() {
            p.bot_id = Some(self.bot_conversation(&calling)?);
        }
        let status = match p.status.as_deref() {
            Some(text) if !text.trim().is_empty() => Some(CommitmentStatus::parse(text).ok_or_else(
                || {
                    RpcError::BadParams(format!(
                        "unknown status `{text}`: use pending, inProgress, waitingUser, done or \
                         cancelled"
                    ))
                },
            )?),
            _ => None,
        };
        let mut rows: Vec<Commitment> = match p.bot_id.as_deref() {
            Some(bot_id) => store.of_bot(bot_id),
            None => store.all(),
        };
        rows.retain(|row| {
            status.is_none_or(|status| row.status == status)
                && (p.include_closed || row.is_open() || status.is_some())
        });
        rows.sort_by_key(|row| (row.check_at, row.created_at));
        let limit = p.limit.unwrap_or(200).clamp(1, 500);
        rows.truncate(limit);
        let rows: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| self.commitment_view(row))
            .collect();
        RpcReply::value(&serde_json::json!({ "commitments": rows }))
    }

    /// `UpdateCommitment {commitmentId, title?, description?, checkAt?, status?,
    /// refs?, sourceChatId?, sourceThreadId?}` → the row.
    ///
    /// Only the owner's open obligations change here; closing is
    /// [`Self::close_commitment`]'s because it needs a disposition.
    pub(super) fn update_commitment(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            commitment_id: String,
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            description: Option<String>,
            #[serde(default)]
            check_at: Option<chrono::DateTime<Utc>>,
            #[serde(default)]
            status: Option<String>,
            #[serde(default)]
            refs: Option<Vec<CommitmentRef>>,
            #[serde(default)]
            source_chat_id: Option<String>,
            #[serde(default)]
            source_thread_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let row = self.commitment_for_caller(&p.commitment_id)?;
        if !row.is_open() {
            return Err(RpcError::Failed(format!(
                "commitment {} is closed: it is not reopened (write a new one instead)",
                row.id
            )));
        }
        let status = match p.status.as_deref() {
            Some(text) if !text.trim().is_empty() => {
                let status = CommitmentStatus::parse(text).ok_or_else(|| {
                    RpcError::BadParams(format!(
                        "unknown status `{text}`: use pending, inProgress or waitingUser"
                    ))
                })?;
                if !status.is_open() {
                    return Err(RpcError::BadParams(format!(
                        "`{}` closes a commitment: use `close` with a resolution (done, \
                         cancelled, superseded)",
                        status.as_str()
                    )));
                }
                Some(status)
            }
            _ => None,
        };
        if let Some(title) = p.title.as_deref()
            && title.trim().is_empty()
        {
            return Err(RpcError::BadParams(
                "a commitment's title cannot be empty".into(),
            ));
        }
        let store = self.commitment_store()?;
        let changed = store
            .change(&row.id, |row| {
                if let Some(title) = p.title.as_deref() {
                    row.title = title.trim().chars().take(200).collect();
                }
                if let Some(description) = p.description.as_deref() {
                    row.description = description.trim().to_string();
                }
                if let Some(check_at) = p.check_at {
                    row.check_at = check_at;
                }
                if let Some(status) = status {
                    row.status = status;
                }
                if let Some(refs) = p.refs.clone() {
                    row.refs = refs;
                }
                if let Some(chat) = p.source_chat_id.clone() {
                    row.source_chat_id = Some(chat);
                }
                if let Some(thread) = p.source_thread_id.clone() {
                    row.source_thread_id = Some(thread);
                }
            })
            .is_some();
        let updated = if changed {
            store.get(&row.id)
        } else {
            None
        }
        .ok_or_else(|| RpcError::Failed(format!("no such commitment: {}", p.commitment_id)))?;
        tracing::info!(commitment = %updated.id, bot = %updated.bot_id,
            "a commitment was updated");
        RpcReply::value(&self.commitment_view(&updated))
    }

    /// `CloseCommitment {commitmentId, resolution, note?}` → the row.
    pub(super) fn close_commitment(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            commitment_id: String,
            resolution: String,
            #[serde(default)]
            note: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let row = self.commitment_for_caller(&p.commitment_id)?;
        let resolution = CommitmentResolution::parse(&p.resolution).ok_or_else(|| {
            RpcError::BadParams(format!(
                "unknown resolution `{}`: use done, cancelled or superseded",
                p.resolution
            ))
        })?;
        let store = self.commitment_store()?;
        let closed = store
            .close(&row.id, resolution, p.note, Utc::now())
            .map_err(RpcError::Failed)?;
        tracing::info!(commitment = %closed.id, bot = %closed.bot_id,
            resolution = resolution.as_str(), "a commitment was closed");
        RpcReply::value(&self.commitment_view(&closed))
    }

    fn commitment_store(&self) -> Result<crate::commitments::CommitmentStore, RpcError> {
        self.doc_host
            .commitments()
            .ok_or_else(|| RpcError::Failed("the commitment ledger is not wired here".into()))
    }

    /// One commitment by id, a unique id prefix, or its exact title — the same
    /// address automations take, so a bot that only knows what it is called can
    /// still close it. Scoped to the caller's own bot.
    fn resolve_commitment(&self, named: &str) -> Result<Commitment, RpcError> {
        let store = self.commitment_store()?;
        let named = named.trim();
        let scope: Option<String> = match super::bot_threads::calling_chat() {
            Some(calling) => Some(self.bot_conversation(&calling)?),
            None => None,
        };
        // (By id the row is found whatever the caller; `commitment_for_caller`
        // is what refuses another bot's, by name.)
        if let Some(row) = store.get(named) {
            return Ok(row);
        }
        let rows: Vec<Commitment> = store
            .all()
            .into_iter()
            .filter(|row| scope.as_deref().is_none_or(|bot| row.bot_id == bot))
            .collect();
        let by_prefix: Vec<&Commitment> = rows
            .iter()
            .filter(|row| row.id.starts_with(named))
            .collect();
        if by_prefix.len() == 1 {
            return Ok(by_prefix[0].clone());
        }
        if by_prefix.len() > 1 {
            return Err(RpcError::Failed(format!(
                "`{named}` fits {} commitments: name one by its whole id",
                by_prefix.len()
            )));
        }
        let by_title: Vec<&Commitment> = rows
            .iter()
            .filter(|row| row.title.eq_ignore_ascii_case(named))
            .collect();
        match by_title.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(RpcError::Failed(format!("no such commitment: {named}"))),
            many => {
                let ids: Vec<String> = many.iter().map(|row| row.id.clone()).collect();
                Err(RpcError::Failed(format!(
                    "`{named}` names {} commitments ({}): name one by id",
                    many.len(),
                    ids.join(", ")
                )))
            }
        }
    }

    /// One commitment an agent caller may touch: its own bot's, or it is
    /// refused by name (the same rule a thread and an automation follow).
    fn commitment_for_caller(&self, commitment_id: &str) -> Result<Commitment, RpcError> {
        let row = self.resolve_commitment(commitment_id)?;
        if let Some(calling) = super::bot_threads::calling_chat() {
            let bot = self.bot_conversation(&calling)?;
            if row.bot_id != bot {
                return Err(RpcError::Failed(format!(
                    "commitment {} is not {bot}'s",
                    row.id
                )));
            }
        }
        Ok(row)
    }

    /// The row as the list sees it: its state, whether it is due now, how
    /// overdue, and what it depends on.
    fn commitment_view(&self, row: &Commitment) -> serde_json::Value {
        let now = Utc::now();
        let mut value = serde_json::to_value(row).unwrap_or_default();
        let object = value.as_object_mut().expect("a row is an object");
        object.insert("open".into(), row.is_open().into());
        object.insert("due".into(), row.is_due(now).into());
        object.insert(
            "overdueMinutes".into(),
            if row.is_due(now) {
                now.signed_duration_since(row.check_at).num_minutes().into()
            } else {
                serde_json::Value::Null
            },
        );
        object.insert(
            "refsText".into(),
            row.refs
                .iter()
                .map(|reference| reference.summary())
                .collect::<Vec<String>>()
                .join(", ")
                .into(),
        );
        value
    }
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}
