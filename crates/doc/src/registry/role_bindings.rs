//! Workflow-role bindings (ADR 0046 §5, issues #241, #310, #365, #387 and #641):
//! which subbot fills `implementer`, `reviewer`, … and what that role runs.
//!
//! The key is `(bot, role)`: a bot's own row is `<botId>/<role>` and the shared
//! seed row is `<role>` (no bot). A row holds two independent facts — the
//! subbot that acts (`subbotId`) and the model the role runs (`model`).
//!
//! Since issue #641 resolution reads **only** a bot's own row. The account-level
//! row is a seed copied onto a bot when it is created, and a one-time snapshot
//! migration copies it onto every existing bot so what each bot resolved before
//! the change stays what it resolves after it. There is no live account layer
//! and no per-template level (issue #365).
//!
//! Per-field LWW like every other row: the person's devices write it, and every
//! run reads the bot's own row.

use super::*;

pub const KIND_ROLE_BINDINGS: &str = "roles";

/// The marker row recording that the account→per-bot role-binding snapshot has
/// run (issue #641). One marker for the account, synced like every other row.
pub const ROLE_BINDINGS_TO_BOTS_MIGRATION: &str = "role-bindings-to-bots-v1";

/// The marker row recording that existing per-role model overrides were
/// cleared (issue #689): a workflow role binds a subbot, and what it runs
/// comes from that subbot or the bot's threads model. One-shot, synced like
/// the other migration markers, so a model a preset writes later through the
/// API is not cleared on the next launch.
pub const ROLE_MODEL_OVERRIDES_CLEARED_MIGRATION: &str = "role-model-overrides-cleared-v1";

/// The row id one binding is written under: `<botId>/<role>` for an override,
/// `<role>` for the account's answer. Both halves trimmed and lower-cased, so
/// two devices writing one role's case variants land on one row.
pub fn role_binding_id(bot_id: Option<&str>, role: &str) -> String {
    let role = role.trim().to_lowercase();
    match bot_id.map(str::trim).filter(|bot| !bot.is_empty()) {
        Some(bot) => format!("{}/{}", bot.to_lowercase(), role),
        None => role,
    }
}

impl RegistryDoc {
    /// Every binding — the account's and each bot's override — sorted by role
    /// then scope, so a listing reads the same on every call.
    pub fn role_bindings(&self) -> Vec<zeron_proto::RoleBinding> {
        let mut bindings: Vec<zeron_proto::RoleBinding> = self
            .overlay_rows(KIND_ROLE_BINDINGS)
            .into_iter()
            .filter_map(|row| {
                let role = row
                    .fields
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or(&row.id)
                    .trim()
                    .to_owned();
                if role.is_empty() {
                    return None;
                }
                // A row someone wrote by hand with no subbot is a model-only
                // override; the identity then falls to the layer below.
                let subbot_id = row
                    .fields
                    .get("subbotId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let bot_id = row
                    .fields
                    .get("botId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|bot| !bot.is_empty())
                    .map(str::to_string);
                let model = row
                    .fields
                    .get("model")
                    .filter(|value| !value.is_null())
                    .and_then(|value| serde_json::from_value::<zeron_proto::BotBinding>(value.clone()).ok());
                if subbot_id.is_empty() && model.is_none() {
                    // A row with neither fact says nothing: it is not a binding.
                    return None;
                }
                Some(zeron_proto::RoleBinding {
                    role,
                    subbot_id,
                    bot_id,
                    model,
                })
            })
            .collect();
        bindings.sort_by(|a, b| {
            a.role
                .to_lowercase()
                .cmp(&b.role.to_lowercase())
                .then_with(|| a.bot_id.is_some().cmp(&b.bot_id.is_some()))
                .then_with(|| a.bot_id.cmp(&b.bot_id))
        });
        bindings
    }

    /// The account-level seed binding for `role` (copied onto new bots), or `None`.
    pub fn account_role_binding(&self, role: &str) -> Option<zeron_proto::RoleBinding> {
        self.role_bindings()
            .into_iter()
            .find(|binding| binding.bot_id.is_none() && binding.answers(role))
    }

    /// `bot`'s own override for `role`, or `None` when it inherits the account's.
    pub fn bot_role_binding(&self, bot_id: &str, role: &str) -> Option<zeron_proto::RoleBinding> {
        self.role_bindings()
            .into_iter()
            .find(|binding| binding.overrides(bot_id) && binding.answers(role))
    }

    /// The subbot bound to `role` for the account (what issue #365's rows meant),
    /// or `None`. The role name matches the way every other person-typed name
    /// here does: trimmed and case-insensitive.
    pub fn role_subbot(&self, role: &str) -> Option<String> {
        self.account_role_binding(role)
            .map(|binding| binding.subbot_id)
            .filter(|id| !id.trim().is_empty())
    }

    /// Write one binding for the account or for `bot_id`, each fact left alone
    /// when the caller passes `None` for it: setting a role's model does not
    /// unassign its subbot, and clearing one keeps the other.
    ///
    /// `subbot` and `model` are one layer of `Option` deeper than the value
    /// they carry: `None` keeps the field, `Some(None)` clears it.
    pub fn write_role_binding(
        &mut self,
        bot_id: Option<&str>,
        role: &str,
        subbot: Option<Option<&str>>,
        model: Option<Option<&zeron_proto::BotBinding>>,
    ) -> Result<(), DocError> {
        let id = role_binding_id(bot_id, role);
        if id.is_empty() || id.ends_with('/') {
            return Err(DocError::Schema("a role binding needs a role".into()));
        }
        let bot = bot_id.map(str::trim).filter(|bot| !bot.is_empty());
        let held = self.overlay_row(KIND_ROLE_BINDINGS, &id);
        let held_subbot = held
            .as_ref()
            .and_then(|row| row.fields.get("subbotId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let held_model = held
            .as_ref()
            .and_then(|row| row.fields.get("model"))
            .filter(|value| !value.is_null())
            .cloned();
        let subbot = match subbot {
            Some(Some(named)) => named.trim().to_string(),
            Some(None) => String::new(),
            None => held_subbot,
        };
        let model = match model {
            Some(Some(binding)) => serde_json::to_value(binding)?,
            Some(None) => Value::Null,
            None => held_model.unwrap_or(Value::Null),
        };
        if subbot.is_empty() && model.is_null() {
            // Nothing left to say: the row goes rather than sitting empty, so
            // the role reads as unset in this scope and inherits the one below.
            if held.is_some() {
                self.delete_row_ops(&[(KIND_ROLE_BINDINGS, id.as_str())]);
            }
            return Ok(());
        }
        self.write(
            KIND_ROLE_BINDINGS,
            &id,
            OpKind::Upsert,
            fields([
                ("role", json!(role.trim())),
                ("botId", opt_str(bot)),
                ("subbotId", json!(subbot)),
                ("model", model),
                ("updatedAt", json!(Self::now_ms())),
            ]),
        );
        Ok(())
    }

    /// Copy every account-level seed binding onto one newly created bot, so
    /// its resolution is self-contained from birth (issue #641). Existing
    /// per-bot rows are never overwritten: a caller running this after writing
    /// a preset's roles only fills roles the preset did not declare.
    pub fn copy_account_role_bindings_to_bot(&mut self, bot_id: &str) -> usize {
        let bot_id = bot_id.trim();
        if bot_id.is_empty() {
            return 0;
        }
        let bindings = self.role_bindings();
        let seeds: Vec<zeron_proto::RoleBinding> = bindings
            .iter()
            .filter(|binding| binding.bot_id.is_none())
            .cloned()
            .collect();
        let mut written = 0usize;
        for seed in seeds {
            let existing = bindings
                .iter()
                .find(|binding| binding.overrides(bot_id) && binding.answers(&seed.role));
            let held_subbot = existing
                .map(|binding| binding.subbot_id.as_str())
                .unwrap_or_default()
                .trim();
            let held_model = existing.and_then(|binding| binding.model.as_ref());
            let subbot = if held_subbot.is_empty() {
                seed.subbot_id.trim()
            } else {
                held_subbot
            };
            let model = held_model.or(seed.model.as_ref());
            if existing.is_some() && held_subbot == subbot && held_model == model {
                continue;
            }
            if subbot.is_empty() && model.is_none() {
                continue;
            }
            let subbot = (!subbot.is_empty()).then_some(subbot);
            if self
                .write_role_binding(Some(bot_id), &seed.role, Some(subbot), Some(model))
                .is_ok()
            {
                written += 1;
            }
        }
        written
    }

    /// Snapshot the account's role bindings onto every existing bot, once
    /// (issue #641): each bot's per-bot row receives whatever fact it did not
    /// already override, so role resolution that used to fall through to the
    /// account resolves to the same actor and model now that resolution reads
    /// only the bot's own row. The account rows stay as creation seeds.
    ///
    /// Idempotent and one-shot: a synced marker row records completion, so a
    /// bot the person deliberately clears later is not re-seeded on the next
    /// launch. Returns the number of per-bot rows written.
    pub fn migrate_account_role_bindings_to_bots(&mut self) -> usize {
        if self
            .overlay_row_or_tombstone(super::KIND_MIGRATIONS, ROLE_BINDINGS_TO_BOTS_MIGRATION)
            .is_some()
        {
            return 0;
        }
        // A workspace that never had an account seed has nothing to snapshot;
        // leaving the marker absent keeps a fresh profile's first open free of
        // an extra write, and the first account-seed write through the RPC
        // records the marker then.
        if !self
            .role_bindings()
            .iter()
            .any(|binding| binding.bot_id.is_none())
        {
            return 0;
        }
        let mut written = 0usize;
        let bots: Vec<zeron_proto::Bot> = self.read_bots().unwrap_or_default();
        for bot in bots {
            written += self.copy_account_role_bindings_to_bot(&bot.id);
        }
        self.mark_role_bindings_snapshotted();
        written
    }

    /// Record that the account-seed snapshot has run (or that this workspace
    /// has no pre-upgrade account layer left to snapshot), so a later launch
    /// never re-seeds a bot the person deliberately cleared.
    pub fn mark_role_bindings_snapshotted(&mut self) {
        if self
            .overlay_row_or_tombstone(super::KIND_MIGRATIONS, ROLE_BINDINGS_TO_BOTS_MIGRATION)
            .is_some()
        {
            return;
        }
        self.write(
            super::KIND_MIGRATIONS,
            ROLE_BINDINGS_TO_BOTS_MIGRATION,
            OpKind::Upsert,
            fields([("completedAt", json!(Self::now_ms()))]),
        );
    }

    /// Clear every saved workflow-role model override, once (issue #689).
    /// A role's identity (`subbotId`) is kept; a row that only held a model is
    /// removed because it now says nothing. Both a bot's own binding and the
    /// account-level creation seed are cleared, so a new bot does not inherit a
    /// model override the bot detail can no longer edit. The API itself keeps
    /// accepting `model`, which presets still use. Idempotent and one-shot: a
    /// marker records completion even when nothing needed clearing, so a model
    /// written later through the API stays.
    pub fn migrate_clear_role_model_overrides(&mut self) -> usize {
        if self
            .overlay_row_or_tombstone(super::KIND_MIGRATIONS, ROLE_MODEL_OVERRIDES_CLEARED_MIGRATION)
            .is_some()
        {
            return 0;
        }
        let bindings = self.role_bindings();
        let mut cleared = 0usize;
        for binding in bindings.iter().filter(|binding| binding.model.is_some()) {
            if self
                .write_role_binding(
                    binding.bot_id.as_deref(),
                    &binding.role,
                    None,
                    Some(None),
                )
                .is_ok()
            {
                cleared += 1;
            }
        }
        self.write(
            super::KIND_MIGRATIONS,
            ROLE_MODEL_OVERRIDES_CLEARED_MIGRATION,
            OpKind::Upsert,
            fields([("completedAt", json!(Self::now_ms()))]),
        );
        cleared
    }

    /// Bind `role` to `subbot_id` for the account, or unbind its identity with
    /// `None` (issue #365's call, kept for the callers that mean exactly that).
    pub fn set_role_binding(
        &mut self,
        role: &str,
        subbot_id: Option<&str>,
    ) -> Result<(), DocError> {
        self.write_role_binding(None, role, Some(subbot_id), None)
    }

    /// Set (or clear, with `None`) what `role` runs, for the account or for one
    /// bot. Clearing an override hands the role back to the layer below; clearing
    /// the account's hands it to each bot's thread model.
    pub fn set_role_model(
        &mut self,
        bot_id: Option<&str>,
        role: &str,
        model: Option<&zeron_proto::BotBinding>,
    ) -> Result<(), DocError> {
        self.write_role_binding(bot_id, role, None, Some(model))
    }

    /// Bind (or clear) who fills `role`, in one scope — the account's or one
    /// bot's — leaving what the role runs as it was.
    pub fn set_role_subbot(
        &mut self,
        bot_id: Option<&str>,
        role: &str,
        subbot_id: Option<&str>,
    ) -> Result<(), DocError> {
        self.write_role_binding(bot_id, role, Some(subbot_id), None)
    }
}

/// A role binding as a bot's row kept one before issue #365: on the bot, with
/// an optional template that scoped it to one workflow.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyRoleBinding {
    role: String,
    subbot_id: String,
    #[serde(default)]
    template: Option<String>,
}

impl RegistryDoc {
    /// Lift the per-bot role bindings a workspace saved before issue #365 into
    /// the account's list, once.
    ///
    /// The old rows lived on each bot and carried an optional `template` (the
    /// per-workflow level) on top of a bot-wide fallback. The account's list has
    /// one level per role, so this folds the rows a bot kept **without** a
    /// template — the ones that actually answered a role before anyone bound it
    /// per workflow — in bot-id order, first writer wins, and drops the
    /// template-scoped ones with a log line naming what went (their workflows'
    /// roles revert to the bot-wide answer, or the worker). It is idempotent and
    /// a no-op once any role row exists — **a tombstone counts**, so a person who
    /// clears every binding in Settings → Bots gets an empty account, not the
    /// legacy ones lifted again on the next launch (issue #365's review): the
    /// bot rows keep their old `roles` field (nothing writes it any more, so
    /// nothing clears it), and a live-rows-only guard would re-lift them every
    /// time. `kind_has_any_row` is what sees the tombstone.
    pub fn migrate_legacy_role_bindings(&mut self) -> usize {
        if self.kind_has_any_row(KIND_ROLE_BINDINGS) {
            return 0;
        }
        let mut bots: Vec<String> = self
            .overlay_rows(KIND_BOTS)
            .into_iter()
            .map(|row| row.id)
            .collect();
        bots.sort();
        let mut bound: Vec<zeron_proto::RoleBinding> = Vec::new();
        let mut dropped = 0usize;
        for bot_id in bots {
            let Some(row) = self.overlay_row(KIND_BOTS, &bot_id) else {
                continue;
            };
            let Some(legacy) = row.fields.get("roles") else {
                continue;
            };
            let Ok(rows) = serde_json::from_value::<Vec<LegacyRoleBinding>>(legacy.clone()) else {
                continue;
            };
            for binding in rows {
                if binding
                    .template
                    .as_deref()
                    .map(str::trim)
                    .filter(|template| !template.is_empty())
                    .is_some()
                {
                    dropped += 1;
                    continue;
                }
                let role = binding.role.trim().to_string();
                let subbot_id = binding.subbot_id.trim().to_string();
                if role.is_empty()
                    || subbot_id.is_empty()
                    || bound.iter().any(|seen| seen.answers(&role))
                {
                    continue;
                }
                bound.push(zeron_proto::RoleBinding {
                    role,
                    subbot_id,
                    bot_id: None,
                    model: None,
                });
            }
        }
        if dropped > 0 {
            tracing::info!(
                dropped,
                "dropped per-workflow role bindings: roles are the account's now (issue #365)"
            );
        }
        for binding in &bound {
            if let Err(error) = self.set_role_binding(&binding.role, Some(&binding.subbot_id)) {
                tracing::warn!(role = %binding.role, %error, "a saved role binding could not be lifted");
            }
        }
        bound.len()
    }
}
