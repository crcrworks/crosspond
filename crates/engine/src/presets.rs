//! Preset recipes (issue #640, phase 2 of #634): resolving a saved preset,
//! cleaning what it declares, and the pure parts shared by the IPC surface.
//!
//! A preset is stored as a synced registry row (kind `presets`). Its declared
//! items are a bot's main model (`backend`), its `threads` setting, and
//! workflow role bindings (with an optional model per role). Applying one
//! overwrites only these declared items — the preview and apply work lives at
//! the IPC edge (`crate::rpc::presets`) where the bot and role rows can be read
//! and checked.

use zeron_proto::{BotBinding, Preset, PresetRoleBinding, RoleBinding, Subbot};

use crate::EngineError;

/// Find a preset by id, unique id prefix, or exact name (case-insensitive).
/// Refused by name, never guessed: empty, ambiguous, or missing are all errors.
pub fn resolve<'a>(presets: &'a [Preset], named: &str) -> Result<&'a Preset, EngineError> {
    let named = named.trim();
    if named.is_empty() {
        return Err(EngineError::Other("a preset name or id is required".into()));
    }
    if let Some(exact) = presets.iter().find(|preset| preset.id == named) {
        return Ok(exact);
    }
    let prefix: Vec<&Preset> = presets
        .iter()
        .filter(|preset| preset.id.starts_with(named))
        .collect();
    if prefix.len() == 1 {
        return Ok(prefix[0]);
    }
    let by_name: Vec<&Preset> = presets
        .iter()
        .filter(|preset| preset.name.trim().eq_ignore_ascii_case(named))
        .collect();
    match (prefix.as_slice(), by_name.as_slice()) {
        (_, [one]) => return Ok(one),
        ([], []) => {}
        (many, []) if many.len() > 1 => {
            return Err(EngineError::Other(format!(
                "{named} fits {} presets: {} — name one by its full id",
                many.len(),
                many.iter()
                    .map(|preset| preset.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        (_, many) if many.len() > 1 => {
            return Err(EngineError::Other(format!(
                "{named} names {} presets: {} — use the id",
                many.len(),
                many.iter()
                    .map(|preset| preset.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        _ => {}
    }
    let available: Vec<String> = presets
        .iter()
        .map(|preset| format!("{} ({})", preset.name.trim(), preset.id))
        .collect();
    let hint = if available.is_empty() {
        "no preset exists yet".to_string()
    } else {
        format!("available: {}", available.join(", "))
    };
    Err(EngineError::Other(format!(
        "no such preset: {named} ({hint})"
    )))
}

/// A preset's display name, as one line.
pub fn clean_name(name: &str) -> Result<String, String> {
    let name = Subbot::one_line(name);
    if name.is_empty() {
        return Err("a preset needs a name".into());
    }
    Ok(name)
}

/// A preset's description, as one line; an empty description is none.
pub fn clean_description(description: Option<&str>) -> Result<Option<String>, String> {
    Subbot::clean_description(description)
}

/// A caller-supplied preset id: trimmed, non-empty, one path-free token, and
/// short enough to sit in a row key and an id field.
pub fn clean_id(id: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("a preset needs an id".into());
    }
    if id.len() > 64 {
        return Err("a preset id is at most 64 bytes".into());
    }
    if id.chars().any(|c| c.is_whitespace() || c == '/') {
        return Err(format!(
            "`{id}` cannot name a preset: an id is one token with no spaces or slashes"
        ));
    }
    Ok(id.to_string())
}

/// A readable id derived from a preset's name, used when the caller names no
/// id. Uniqueness is settled by the caller, which can see the existing rows.
pub fn id_from_name(name: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !slug.is_empty() {
            slug.push('-');
            dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug.push_str("preset");
    }
    if slug.len() > 48 {
        slug.truncate(48);
        while slug.ends_with('-') {
            slug.pop();
        }
    }
    slug
}

/// Clean and validate the role list a preset declares: one entry per role
/// (case-insensitive, duplicate refused by name), each naming a subbot, a
/// model, or both. Order is by role so listings and previews are stable.
pub fn clean_roles(roles: Vec<PresetRoleBinding>) -> Result<Vec<PresetRoleBinding>, String> {
    let mut cleaned: Vec<PresetRoleBinding> = Vec::new();
    for mut binding in roles {
        let role = RoleBinding::clean_role(&binding.role)?;
        let subbot_id = binding
            .subbot_id
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
        if subbot_id.is_none() && binding.model.is_none() {
            return Err(format!(
                "preset role `{role}` declares neither a subbot nor a model"
            ));
        }
        if cleaned
            .iter()
            .any(|existing: &PresetRoleBinding| existing.role.eq_ignore_ascii_case(&role))
        {
            return Err(format!(
                "preset role `{role}` is declared more than once — one entry per role"
            ));
        }
        binding.role = role;
        binding.subbot_id = subbot_id;
        cleaned.push(binding);
    }
    cleaned.sort_by(|a, b| a.role.to_lowercase().cmp(&b.role.to_lowercase()));
    Ok(cleaned)
}

/// A binding the device must offer: checked by the caller against its harness
/// catalogue. This just names which parts of a preset carry one.
pub fn declared_bindings(preset: &Preset) -> Vec<(&'static str, &BotBinding)> {
    let mut out = Vec::new();
    if let Some(binding) = preset.backend.as_ref() {
        out.push(("backend", binding));
    }
    if let Some(binding) = preset.threads.as_ref().and_then(|threads| threads.model.as_ref()) {
        out.push(("threads.model", binding));
    }
    for binding in &preset.roles {
        if let Some(model) = binding.model.as_ref() {
            // The role name is validated separately; this tag is for errors.
            let _ = binding.role.as_str();
            out.push(("role.model", model));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(role: &str, subbot: Option<&str>, model: Option<&str>) -> PresetRoleBinding {
        PresetRoleBinding {
            role: role.into(),
            subbot_id: subbot.map(str::to_string),
            model: model.map(|id| BotBinding {
                harness: zeron_proto::HarnessId::Mock,
                model: Some(id.into()),
                reasoning: None,
            }),
        }
    }

    #[test]
    fn roles_are_cleaned_deduped_and_sorted() {
        let cleaned = clean_roles(vec![
            role(" Reviewer ", Some(" critic "), None),
            role("composer", None, Some("mock-1")),
        ])
        .unwrap();
        assert_eq!(cleaned[0].role, "composer");
        assert_eq!(cleaned[1].role, "Reviewer");
        assert_eq!(cleaned[1].subbot_id.as_deref(), Some("critic"));
        let duplicate = clean_roles(vec![
            role("reviewer", Some("a"), None),
            role("REVIEWER", Some("b"), None),
        ])
        .unwrap_err();
        assert!(duplicate.contains("more than once"), "{duplicate}");
        let empty = clean_roles(vec![role("reviewer", None, None)]).unwrap_err();
        assert!(empty.contains("neither"), "{empty}");
    }

    #[test]
    fn slug_and_resolution_are_deterministic() {
        assert_eq!(id_from_name("My Dev Recipe"), "my-dev-recipe");
        assert_eq!(id_from_name("???"), "preset");
        let presets = zeron_proto::bundled_presets(chrono::Utc::now());
        assert_eq!(resolve(&presets, "development").unwrap().id, "development");
        assert_eq!(resolve(&presets, "dev").unwrap().id, "development");
        assert_eq!(resolve(&presets, "Development").unwrap().id, "development");
        assert!(resolve(&presets, "nope").is_err());
    }
}
