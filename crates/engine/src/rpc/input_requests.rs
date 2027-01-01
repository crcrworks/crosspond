//! Engine RPC surface for the durable input/approval ledger and "Always
//! allow" grants (issue #745).

use std::collections::HashSet;

use serde_json::json;
use zeron_proto::vault::{SecretKind, SecretMaterial, SecretStatus};
use zeron_proto::{
    InputActor, InputGrantSpec, InputRequestMetadata, InputRequestRecord, InputRequestStatus,
    InputTarget, UserInputAnswer, UserInputKind, UserInputQuestion,
};
use zeron_rpc::{Caller, RpcError, RpcReply};

use super::EngineRpc;

/// The actor a call arrives as, recorded on the ledger row. Local/peer callers
/// are the person's devices; an agent token names only its own chat.
pub(super) fn actor_from_caller(device_id: &str) -> InputActor {
    match zeron_rpc::caller() {
        Caller::Local => InputActor::human(Some(device_id.to_string()), "app"),
        Caller::Peer { device } => InputActor::human(device, "peer"),
        Caller::Agent { chat } => {
            let mut actor = InputActor::agent(chat);
            actor.client = Some("mcp".into());
            actor
        }
        Caller::Unknown => InputActor::unknown(),
    }
}

impl EngineRpc {
    pub(super) fn list_input_requests(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            descendants: Option<bool>,
            #[serde(default)]
            include_resolved: bool,
        }
        let p: Params = super::parse_params(params)?;
        // An agent sees its own conversation's subtree, never another's.
        let (chat_id, descendants) = match zeron_rpc::caller() {
            Caller::Agent { chat } => {
                let Some(chat) = chat else {
                    return Err(RpcError::Failed(
                        "this agent's connection names no chat: it reaches no chat's pending \
                         input requests"
                            .into(),
                    ));
                };
                (Some(chat), true)
            }
            _ => (p.chat_id, p.descendants.unwrap_or(true)),
        };
        let requests = self
            .doc_host
            .list_input_requests(chat_id.as_deref(), descendants, p.include_resolved)
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        let now = crate::now_ms();
        let pending = requests.iter().filter(|r| r.status.is_pending()).count();
        let approvals = requests
            .iter()
            .filter(|r| r.status.is_pending() && r.kind.is_approval())
            .count();
        let questions = pending.saturating_sub(approvals);
        let _ = now;
        RpcReply::value(&json!({
            "requests": requests,
            "pending": pending,
            "approvals": approvals,
            "questions": questions,
        }))
    }

    pub(super) async fn respond_input_rpc(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            chat_id: String,
            request_id: String,
            #[serde(default)]
            answers: Vec<UserInputAnswer>,
            #[serde(default)]
            grant: Option<InputGrantSpec>,
        }
        let p: Params = super::parse_params(params)?;
        let actor = actor_from_caller(self.doc_host.device_id());
        let command_id = self
            .doc_host
            .queue_command_with_transfers(
                &p.chat_id,
                zeron_doc::SessionCommandPayload::RespondInput {
                    request_id: p.request_id,
                    answers: p.answers,
                    actor: Some(actor),
                    grant: p.grant,
                },
                Vec::new(),
            )
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        self.await_command(&p.chat_id, &command_id).await;
        RpcReply::value(&json!({ "commandId": command_id }))
    }

    pub(super) fn cancel_input_request(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            request_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let actor = actor_from_caller(self.doc_host.device_id());
        let row = ledger
            .cancel(&p.request_id, actor, crate::now_ms())
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        // Close the transcript card and release a live waiting run, so cancel
        // really means "the run/consumer no longer waits on it".
        let _ = self.doc_host.resolve_input_part(&row.chat_id, &row.id, &[]);
        let _ = self.sessions.cancel_pending_input(&row.chat_id, &row.id);
        RpcReply::value(&json!({ "request": row }))
    }

    /// Ask the person for a secret in one chat's composer (a Vault card).
    /// The request carries only what the card shows; the value is entered in
    /// the app and written straight into the Local Vault by
    /// `respond_vault_secret`.
    pub(super) fn request_vault_secret(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            service: String,
            #[serde(default)]
            label: Option<String>,
            #[serde(default)]
            kind: Option<String>,
            #[serde(default)]
            reason: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let chat_id = match zeron_rpc::caller() {
            Caller::Agent { chat: Some(chat) } => {
                if let Some(named) = p.chat_id.as_deref().filter(|c| !c.is_empty())
                    && named != chat
                {
                    return Err(RpcError::Failed(
                        "an agent asks for a Vault secret only in its own chat".into(),
                    ));
                }
                chat
            }
            Caller::Agent { chat: None } => {
                return Err(RpcError::Failed(
                    "this agent's connection names no chat: it cannot ask for a Vault secret"
                        .into(),
                ));
            }
            _ => p.chat_id.filter(|c| !c.is_empty()).ok_or_else(|| {
                RpcError::Failed("a Vault secret card needs a chat to appear in".into())
            })?,
        };
        let chat = self
            .workspace
            .chat(&chat_id)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .ok_or_else(|| RpcError::Failed("no such chat for a Vault secret card".into()))?;
        let service = validate_vault_service(&p.service)?;
        let label = validate_vault_text(p.label.as_deref(), "label", 80)?;
        let reason = validate_vault_text(p.reason.as_deref(), "reason", 300)?;
        let kind = validate_vault_kind(p.kind.as_deref())?;
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let now = crate::now_ms();
        // A repeated ask for the same service/label in the same chat waits on
        // the card already there instead of minting duplicates.
        let scope: HashSet<String> = [chat_id.clone()].into_iter().collect();
        if let Some(existing) = ledger
            .list(Some(&scope), true, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .into_iter()
            .find(|row| {
                row.kind == UserInputKind::VaultSecret
                    && row.metadata.vault_service.as_deref() == Some(service.as_str())
                    && row.metadata.vault_label == label
            })
        {
            return RpcReply::value(&json!({ "request": existing }));
        }
        let request_id = crate::new_id();
        let title = match &label {
            Some(label) => format!("Enter the {label} secret for {service}"),
            None => format!("Enter the {service} secret"),
        };
        let expires_at = now + crate::input_ledger::DEFAULT_INPUT_TTL_MS;
        let metadata = InputRequestMetadata {
            source_chat_id: Some(chat_id.clone()),
            source_run_id: None,
            source_bot_id: chat.bot_id.clone(),
            parent_chat_id: chat.parent_chat_id.clone(),
            target: Some(InputTarget::new("vault", service.clone())),
            reason: reason.clone(),
            requires_human: true,
            expires_at: Some(expires_at),
            consumer: None,
            title: Some(title.clone()),
            command: None,
            cwd: None,
            actions: Vec::new(),
            vault_service: Some(service.clone()),
            vault_kind: Some(kind.clone()),
            vault_label: label.clone(),
        };
        let question = UserInputQuestion {
            id: "q-vault-secret".into(),
            header: "Vault secret".into(),
            question: "This value is saved straight into this device's Local Vault. It never enters the chat, the model's context, or any log.".into(),
            options: Vec::new(),
            multi_select: false,
            prefill: None,
            multiline: false,
            note: reason,
            kind: UserInputKind::VaultSecret,
            metadata: Some(metadata.clone()),
        };
        let record = crate::input_ledger::record_from_questions(
            request_id,
            chat_id.clone(),
            None,
            chat.parent_chat_id.clone(),
            chat.bot_id.clone(),
            vec![question],
            now,
        );
        let (saved, _) = ledger
            .register(record, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        self.doc_host
            .emit_input_request(&chat_id, &saved)
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        RpcReply::value(&json!({ "request": saved }))
    }

    /// Poll a Vault secret card: returns the created reference when answered,
    /// a cancellation when closed without answering, and never the value.
    pub(super) fn get_vault_secret_request(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            request_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let now = crate::now_ms();
        self.doc_host.sync_expired_inputs(now);
        let row = ledger
            .get(&p.request_id, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .ok_or_else(|| RpcError::Failed("no such Vault secret request".into()))?;
        if row.kind != UserInputKind::VaultSecret {
            return Err(RpcError::Failed("no such Vault secret request".into()));
        }
        if let Caller::Agent { chat } = zeron_rpc::caller() {
            let Some(chat) = chat else {
                return Err(RpcError::Failed(
                    "this agent's connection names no chat: it reaches no Vault secret request"
                        .into(),
                ));
            };
            if row.chat_id != chat && row.metadata.source_chat_id.as_deref() != Some(chat.as_str())
            {
                return Err(RpcError::Failed(
                    "an agent reaches only a Vault secret request of its own chat".into(),
                ));
            }
        }
        let vault_secret_ref = row
            .answers
            .as_ref()
            .filter(|_| row.status == InputRequestStatus::Answered)
            .and_then(|answers| answers.iter().flat_map(|a| a.labels.iter()).next())
            .cloned();
        RpcReply::value(&json!({
            "request": vault_secret_request_view(&row),
            "status": row.status.as_str(),
            "vaultSecretRef": vault_secret_ref,
        }))
    }

    /// The person's masked card submit: write the typed value straight into
    /// this device's Local Vault, then close the card with only the created
    /// reference as its answer. The value is never put in the ledger, the
    /// transcript, a command, a response, or a log.
    pub(super) fn respond_vault_secret(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            request_id: String,
            secret: String,
        }
        let p: Params = super::parse_params(params)?;
        let actor = actor_from_caller(self.doc_host.device_id());
        if !actor.is_human() || !matches!(zeron_rpc::caller(), Caller::Local) {
            return Err(RpcError::Failed(
                "only the person can enter a Vault secret in Crosspond".into(),
            ));
        }
        if p.secret.is_empty() {
            return Err(RpcError::Failed("the secret value is empty".into()));
        }
        if p.secret.len() > 16 * 1024 {
            return Err(RpcError::Failed("the secret value is too long".into()));
        }
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let now = crate::now_ms();
        self.doc_host.sync_expired_inputs(now);
        let row = ledger
            .get(&p.request_id, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .ok_or_else(|| RpcError::Failed("no such Vault secret request".into()))?;
        if row.kind != UserInputKind::VaultSecret {
            return Err(RpcError::Failed("no such Vault secret request".into()));
        }
        if !row.status.is_pending() {
            return Err(RpcError::Failed(format!(
                "input request is already {}",
                row.status.as_str()
            )));
        }
        let vault = self.local_vault()?;
        let service = row
            .metadata
            .vault_service
            .clone()
            .unwrap_or_else(|| "chat".into());
        let kind: SecretKind = row
            .metadata
            .vault_kind
            .as_deref()
            .unwrap_or("api_key")
            .parse()
            .unwrap_or(SecretKind::ApiKey);
        let label = row
            .metadata
            .vault_label
            .clone()
            .unwrap_or_else(|| format!("Chat secret ({service})"));
        let record_id = format!("chat-input-{}", row.id);
        let material = SecretMaterial::from_secret(p.secret);
        let view = vault
            .put_secret_with_id(
                &record_id,
                kind,
                &service,
                &label,
                Default::default(),
                &material,
                SecretStatus::Active,
            )
            .map_err(|err| {
                RpcError::Failed(format!("Local Vault could not store the secret: {err}"))
            })?;
        let question_id = row
            .questions
            .first()
            .map(|q| q.id.clone())
            .unwrap_or_else(|| "q-vault-secret".into());
        let answers = vec![UserInputAnswer {
            question_id,
            labels: vec![view.id.clone()],
        }];
        let updated = match ledger.resolve(&row.id, answers.clone(), actor, None, now) {
            Ok(updated) => updated,
            Err(err) => {
                // Do not leave an orphaned record if the card settled between
                // the read and the resolve.
                let _ = vault.delete_secret(&record_id);
                return Err(RpcError::Failed(err.to_string()));
            }
        };
        let _ = self
            .doc_host
            .resolve_input_part(&row.chat_id, &row.id, &answers);
        RpcReply::value(&json!({
            "request": vault_secret_request_view(&updated),
            "vaultSecretRef": view.id,
        }))
    }

    /// Ask the person to authorise one command with administrator
    /// privileges. The card carries the command and folder it will run in;
    /// the password is entered only in the app's masked field and never
    /// crosses this surface back.
    pub(super) fn request_privileged_command(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            command: String,
            #[serde(default)]
            cwd: Option<String>,
            #[serde(default)]
            reason: Option<String>,
            #[serde(default)]
            timeout_ms: Option<u64>,
        }
        let p: Params = super::parse_params(params)?;
        let chat_id = match zeron_rpc::caller() {
            Caller::Agent { chat: Some(chat) } => {
                if let Some(named) = p.chat_id.as_deref().filter(|c| !c.is_empty())
                    && named != chat
                {
                    return Err(RpcError::Failed(
                        "an agent asks to run a privileged command only in its own chat".into(),
                    ));
                }
                chat
            }
            Caller::Agent { chat: None } => {
                return Err(RpcError::Failed(
                    "this agent's connection names no chat: it cannot ask to run a privileged command"
                        .into(),
                ));
            }
            _ => p.chat_id.filter(|c| !c.is_empty()).ok_or_else(|| {
                RpcError::Failed("a privileged command card needs a chat to appear in".into())
            })?,
        };
        let command = p.command.trim().to_owned();
        if command.is_empty() {
            return Err(RpcError::Failed("The command is empty".into()));
        }
        if command.chars().count() > 32_000 {
            return Err(RpcError::Failed("The command is too long".into()));
        }
        let reason = validate_command_reason(p.reason.as_deref())?;
        let chat = self
            .workspace
            .chat(&chat_id)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .ok_or_else(|| RpcError::Failed("no such chat for a privileged command card".into()))?;
        let chat_cwd = Some(chat.clone())
            .filter(|chat| chat.device_id == self.doc_host.device_id())
            .and_then(|chat| chat.cwd);
        let cwd = super::resolve_open_terminal_cwd(
            p.cwd,
            chat_cwd,
            None,
            &self.repos.scratch_root(),
        )
        .map_err(RpcError::Failed)?;
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let now = crate::now_ms();
        let scope: HashSet<String> = [chat_id.clone()].into_iter().collect();
        if let Some(existing) = ledger
            .list(Some(&scope), true, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .into_iter()
            .find(|row| {
                row.kind == UserInputKind::PrivilegedCommand
                    && row.metadata.command.as_deref() == Some(command.as_str())
                    && row.metadata.cwd.as_deref() == Some(cwd.as_str())
            })
        {
            return RpcReply::value(&json!({ "request": privileged_command_request_view(&existing) }));
        }
        let request_id = crate::new_id();
        let title = format!("Run with administrator privileges: {command}");
        let expires_at = now + crate::input_ledger::DEFAULT_INPUT_TTL_MS;
        let metadata = InputRequestMetadata {
            source_chat_id: Some(chat_id.clone()),
            source_run_id: None,
            source_bot_id: chat.bot_id.clone(),
            parent_chat_id: chat.parent_chat_id.clone(),
            target: Some(InputTarget::new("command", command.clone())),
            reason: reason.clone(),
            requires_human: true,
            expires_at: Some(expires_at),
            consumer: None,
            title: Some(title.clone()),
            command: Some(command.clone()),
            cwd: Some(cwd.clone()),
            actions: Vec::new(),
            vault_service: None,
            vault_kind: None,
            vault_label: None,
        };
        let timeout_ms = p
            .timeout_ms
            .map(|t| t.min(crate::commands::MAX_TIMEOUT.as_millis() as u64))
            .or(Some(crate::commands::DEFAULT_TIMEOUT.as_millis() as u64));
        let mut metadata = metadata;
        metadata.actions = vec![zeron_proto::InputAction::new(
            format!("timeout-{}", timeout_ms.unwrap_or(120_000)),
            "Run once",
            "succeed",
        )];
        let question = UserInputQuestion {
            id: "q-privileged-command".into(),
            header: "Administrator command".into(),
            question: "This command runs once with administrator privileges using the password you type here. The password is used in memory only, never saved in the Vault, and cleared from sudo's cache afterwards.".into(),
            options: Vec::new(),
            multi_select: false,
            prefill: None,
            multiline: false,
            note: reason,
            kind: UserInputKind::PrivilegedCommand,
            metadata: Some(metadata.clone()),
        };
        let record = crate::input_ledger::record_from_questions(
            request_id,
            chat_id.clone(),
            None,
            chat.parent_chat_id.clone(),
            chat.bot_id.clone(),
            vec![question],
            now,
        );
        let (saved, _) = ledger
            .register(record, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        self.doc_host
            .emit_input_request(&chat_id, &saved)
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        RpcReply::value(&json!({ "request": privileged_command_request_view(&saved) }))
    }

    /// Poll a privileged-command card: returns its status and, once the run
    /// finishes, its exit status and output — never the password.
    pub(super) fn get_privileged_command_request(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            request_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let now = crate::now_ms();
        self.doc_host.sync_expired_inputs(now);
        let row = ledger
            .get(&p.request_id, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .ok_or_else(|| RpcError::Failed("no such privileged command request".into()))?;
        if row.kind != UserInputKind::PrivilegedCommand {
            return Err(RpcError::Failed("no such privileged command request".into()));
        }
        if let Caller::Agent { chat } = zeron_rpc::caller() {
            let Some(chat) = chat else {
                return Err(RpcError::Failed(
                    "this agent's connection names no chat: it reaches no privileged command request"
                        .into(),
                ));
            };
            if row.chat_id != chat && row.metadata.source_chat_id.as_deref() != Some(chat.as_str())
            {
                return Err(RpcError::Failed(
                    "an agent reaches only a privileged command request of its own chat".into(),
                ));
            }
        }
        RpcReply::value(&json!({
            "request": privileged_command_request_view(&row),
            "status": row.status.as_str(),
        }))
    }

    /// The person's masked card submit: clear sudo's timestamp, run the
    /// command once with the password passed in memory to the one-shot
    /// askpass helper, and record only its exit status and output. The
    /// password is never stored, logged, or returned.
    pub(super) fn respond_privileged_command(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            request_id: String,
            secret: String,
        }
        let p: Params = super::parse_params(params)?;
        let actor = actor_from_caller(self.doc_host.device_id());
        if !actor.is_human() || !matches!(zeron_rpc::caller(), Caller::Local) {
            return Err(RpcError::Failed(
                "only the person can authorise a privileged command in Crosspond".into(),
            ));
        }
        let mut secret = crate::privileged::SecretString::new(p.secret);
        if secret.as_str().is_empty() {
            return Err(RpcError::Failed("the password is empty".into()));
        }
        if secret.as_str().len() > 16 * 1024 {
            return Err(RpcError::Failed("the password is too long".into()));
        }
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let now = crate::now_ms();
        self.doc_host.sync_expired_inputs(now);
        let row = ledger
            .get(&p.request_id, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .ok_or_else(|| RpcError::Failed("no such privileged command request".into()))?;
        if row.kind != UserInputKind::PrivilegedCommand {
            return Err(RpcError::Failed("no such privileged command request".into()));
        }
        if !row.status.is_pending() {
            return Err(RpcError::Failed(format!(
                "input request is already {}",
                row.status.as_str()
            )));
        }
        let command = row
            .metadata
            .command
            .clone()
            .ok_or_else(|| RpcError::Failed("the privileged command card names no command".into()))?;
        let cwd = row
            .metadata
            .cwd
            .clone()
            .unwrap_or_else(|| "~".into());
        let timeout_ms = row
            .questions
            .first()
            .and_then(|q| q.metadata.as_ref())
            .and_then(|m| m.actions.first())
            .and_then(|a| a.id.strip_prefix("timeout-"))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(crate::commands::DEFAULT_TIMEOUT.as_millis() as u64);
        let timeout = std::time::Duration::from_millis(timeout_ms)
            .min(crate::commands::MAX_TIMEOUT);
        let question_id = row
            .questions
            .first()
            .map(|q| q.id.clone())
            .unwrap_or_else(|| "q-privileged-command".into());
        let answers = vec![UserInputAnswer {
            question_id: question_id.clone(),
            labels: vec!["approved".into()],
        }];
        let updated = ledger
            .resolve(&row.id, answers.clone(), actor.clone(), None, now)
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        let _ = self
            .doc_host
            .resolve_input_part(&row.chat_id, &row.id, &answers);
        let _ = self.sessions.cancel_pending_input(&row.chat_id, &row.id);
        let host = self.doc_host.clone();
        let commands = self.commands.clone();
        let ledger_task = ledger.clone();
        let row_id = row.id.clone();
        let row_chat = row.chat_id.clone();
        let secret = secret.take();
        tokio::spawn(async move {
            let outcome = commands
                .run_privileged(&cwd, &command, timeout, secret)
                .await;
            let label = match &outcome {
                Ok(o) => serde_json::to_string(o).unwrap_or_else(|_| "{}".into()),
                Err(err) => serde_json::to_string(&serde_json::json!({ "error": err }))
                    .unwrap_or_else(|_| "{}".into()),
            };
            let answers = vec![UserInputAnswer {
                question_id,
                labels: vec!["approved".into(), label],
            }];
            let now = crate::now_ms();
            let _ = ledger_task.update_answered(&row_id, answers.clone(), now);
            let _ = host.resolve_input_part(&row_chat, &row_id, &answers);
        });
        RpcReply::value(&json!({
            "request": privileged_command_request_view(&updated),
            "status": "running",
        }))
    }

    pub(super) fn list_input_grants(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            active: bool,
        }
        let p: Params = super::parse_params(params)?;
        let Some(ledger) = self.doc_host.input_ledger() else {
            return RpcReply::value(&json!({ "grants": [] }));
        };
        let now = crate::now_ms();
        let grants = if p.active {
            ledger.active_grants(now)
        } else {
            ledger.grants(now)
        }
        .map_err(|err| RpcError::Failed(err.to_string()))?;
        RpcReply::value(&json!({ "grants": grants }))
    }

    pub(super) fn revoke_input_grant(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            id: String,
        }
        let p: Params = super::parse_params(params)?;
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let grant = ledger
            .revoke_grant(&p.id, crate::now_ms())
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        RpcReply::value(&json!({ "grant": grant }))
    }
}

fn validate_vault_service(raw: &str) -> Result<String, RpcError> {
    let service = raw.trim();
    if service.is_empty() || service.len() > 64 {
        return Err(RpcError::Failed(
            "a Vault secret card needs a service name (1 to 64 characters)".into(),
        ));
    }
    if !service
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(RpcError::Failed(
            "the Vault secret service may use only letters, digits, '-', '_' and '.'".into(),
        ));
    }
    Ok(service.to_owned())
}

fn validate_command_reason(raw: Option<&str>) -> Result<Option<String>, RpcError> {
    let Some(text) = raw.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > 300 {
        return Err(RpcError::Failed(
            "the reason is too long (at most 300 characters)".into(),
        ));
    }
    if text.chars().any(char::is_control) {
        return Err(RpcError::Failed(
            "the reason cannot contain control characters".into(),
        ));
    }
    Ok(Some(text.to_owned()))
}

fn validate_vault_text(raw: Option<&str>, field: &str, max: usize) -> Result<Option<String>, RpcError> {
    let Some(text) = raw.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.len() > max {
        return Err(RpcError::Failed(format!(
            "the Vault secret {field} is too long (at most {max} characters)"
        )));
    }
    if text.chars().any(char::is_control) {
        return Err(RpcError::Failed(format!(
            "the Vault secret {field} cannot contain control characters"
        )));
    }
    Ok(Some(text.to_owned()))
}

fn validate_vault_kind(raw: Option<&str>) -> Result<String, RpcError> {
    let kind = raw.map(str::trim).filter(|k| !k.is_empty()).unwrap_or("api_key");
    if kind.len() > 32
        || !kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(RpcError::Failed(
            "the Vault secret kind may use only lowercase letters, digits and '_'".into(),
        ));
    }
    Ok(kind.to_owned())
}

/// A secret-free view of a Vault card row for the bot-facing poll: no
/// questions' full metadata is needed, and the only answer ever shown is the
/// created reference (or a cancellation).
fn privileged_command_request_view(row: &InputRequestRecord) -> serde_json::Value {
    let result = row
        .answers
        .as_ref()
        .filter(|_| row.status == InputRequestStatus::Answered)
        .and_then(|answers| answers.iter().flat_map(|a| a.labels.iter()).nth(1))
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
    json!({
        "id": row.id,
        "chatId": row.chat_id,
        "kind": row.kind.as_str(),
        "status": row.status.as_str(),
        "command": row.metadata.command,
        "cwd": row.metadata.cwd,
        "reason": row.metadata.reason,
        "title": row.title,
        "requiresHuman": row.requires_human,
        "result": result,
        "answeredBy": row.answered_by,
        "answeredAt": row.answered_at,
        "createdAt": row.created_at,
        "expiresAt": row.expires_at,
    })
}

fn vault_secret_request_view(row: &InputRequestRecord) -> serde_json::Value {
    let vault_secret_ref = row
        .answers
        .as_ref()
        .filter(|_| row.status == InputRequestStatus::Answered)
        .and_then(|answers| answers.iter().flat_map(|a| a.labels.iter()).next());
    json!({
        "id": row.id,
        "chatId": row.chat_id,
        "kind": row.kind.as_str(),
        "status": row.status.as_str(),
        "service": row.metadata.vault_service,
        "secretKind": row.metadata.vault_kind,
        "label": row.metadata.vault_label,
        "reason": row.metadata.reason,
        "requiresHuman": row.requires_human,
        "vaultSecretRef": vault_secret_ref,
        "answeredBy": row.answered_by,
        "answeredAt": row.answered_at,
        "createdAt": row.created_at,
        "expiresAt": row.expires_at,
    })
}

/// The verdict word a resolved workflow card asks the workflow ledger to
/// record. Exposed for tests and the doc host's consumer hook.
pub fn workflow_verdict_for(
    kind: zeron_proto::UserInputKind,
    status: InputRequestStatus,
    answers: &[UserInputAnswer],
) -> Option<&'static str> {
    if !matches!(
        kind,
        zeron_proto::UserInputKind::WorkflowConfirm
            | zeron_proto::UserInputKind::WorkflowEscalate
            | zeron_proto::UserInputKind::WorkflowForceAdvance
    ) {
        return None;
    }
    let labels: Vec<String> = answers
        .iter()
        .flat_map(|a| a.labels.iter())
        .map(|l| l.trim().to_ascii_lowercase())
        .collect();
    if labels
        .iter()
        .any(|l| matches!(l.as_str(), "escalate" | "escalation"))
    {
        return Some("escalate");
    }
    if labels
        .iter()
        .any(|l| matches!(l.as_str(), "loopback" | "loop_back" | "no" | "deny"))
        || status == InputRequestStatus::Denied
    {
        return Some("loopBack");
    }
    if labels
        .iter()
        .any(|l| matches!(l.as_str(), "advance" | "yes" | "allow" | "approve"))
        || status == InputRequestStatus::Approved
    {
        return Some("advance");
    }
    None
}
