//! The account's workflow-role bindings (ADR 0046 §5, issues #241 and #365):
//! which subbot fills `implementer`, `reviewer`, … — one row per role, shared
//! by every bot's workflows.
//!
//! A role is the same job whichever bot runs it, so the binding is the
//! account's, not one bot's: a person says which subbot answers for
//! `reviewer` once, in Settings → Bots, and every bot's workflow runs it. The
//! per-bot list a bot's row used to carry (issues #241, #310) is gone with it,
//! and so is the three-step resolution (a template's own binding → the
//! bot-wide one → the worker): one role, one answer, and an unbound role is
//! the acting bot's `worker`.
//!
//! A `roles` row is one role (its id the role name, lower-cased) holding the
//! subbot's id, per-field LWW like every other row: the person's devices write
//! it, and every run reads it.

use super::*;

pub const KIND_ROLE_BINDINGS: &str = "roles";

impl RegistryDoc {
    /// Every bound role, by the role as it was written, sorted so a listing
    /// reads the same on every call.
    pub fn role_bindings(&self) -> Vec<zeron_proto::RoleBinding> {
        let mut bindings: Vec<zeron_proto::RoleBinding> = self
            .overlay_rows(KIND_ROLE_BINDINGS)
            .into_iter()
            .filter_map(|row| {
                let subbot_id = row.fields.get("subbotId")?.as_str()?.trim().to_owned();
                if subbot_id.is_empty() {
                    return None;
                }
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
                Some(zeron_proto::RoleBinding { role, subbot_id })
            })
            .collect();
        bindings.sort_by(|a, b| a.role.to_lowercase().cmp(&b.role.to_lowercase()));
        bindings
    }

    /// The subbot bound to `role` for the account, or `None` — which is what
    /// falls back to the acting bot's `worker`. The role name matches the way
    /// every other person-typed name here does: trimmed and case-insensitive.
    pub fn role_subbot(&self, role: &str) -> Option<String> {
        self.role_bindings()
            .into_iter()
            .find(|binding| binding.answers(role))
            .map(|binding| binding.subbot_id)
    }

    /// Bind `role` to `subbot_id`, or unbind it with `None`. The row's id is
    /// the role lower-cased, so two devices writing one role's case variants
    /// land on one row rather than two.
    pub fn set_role_binding(
        &mut self,
        role: &str,
        subbot_id: Option<&str>,
    ) -> Result<(), DocError> {
        let id = role.trim().to_lowercase();
        if id.is_empty() {
            return Err(DocError::Schema("a role binding needs a role".into()));
        }
        match subbot_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(subbot_id) => {
                // An upsert: a role's first binding makes the row; re-binding
                // it writes over the one it held.
                self.write(
                    KIND_ROLE_BINDINGS,
                    &id,
                    OpKind::Upsert,
                    fields([
                        ("role", json!(role.trim())),
                        ("subbotId", json!(subbot_id)),
                        ("updatedAt", json!(Self::now_ms())),
                    ]),
                );
            }
            None => {
                // A clear only ever removes a row that is there: a "delete" of
                // a role nobody bound would be a tombstone for a row that
                // never existed.
                if self.row_exists(KIND_ROLE_BINDINGS, &id) {
                    self.delete_row_ops(&[(KIND_ROLE_BINDINGS, id.as_str())]);
                }
            }
        }
        Ok(())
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
                bound.push(zeron_proto::RoleBinding { role, subbot_id });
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
