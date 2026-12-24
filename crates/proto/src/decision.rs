//! The decision providers one harness can reach: a typed-decision API, the key
//! it takes, and the model id it answers under.
//!
//! A decision model is not a coding agent: it answers a batch of `choice`,
//! `noul` and `score` questions over shared input and never holds a
//! conversation (ADR 0091). More than one vendor speaks that shape — Google's
//! Decisions API and TypeSafe AI's System One, and later others — so the
//! harness is one (`HarnessId::DecisionModel`) and a vendor is a row here. The
//! engine's account layer reads [`DecisionProvider::id`] as the slot's provider
//! group and its API key's `{provider}:key:` prefix, the harness reads
//! [`DecisionProvider::model`] and the label, and Settings draws the label and
//! [`DecisionProvider::key_shape`]. Pure.

/// One API the Decision Model harness can reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecisionProvider {
    /// The account group's id: the slot's store key and the API key's
    /// `{provider}:key:` prefix (`gemini`, `jev`).
    pub id: &'static str,
    /// Who issues the key, as Settings says it.
    pub label: &'static str,
    /// The key's visible shape, the Add-key field's placeholder.
    pub key_shape: &'static str,
    /// The model id this provider answers under, as the catalog lists it.
    pub model: &'static str,
    /// The catalog row's label.
    pub model_label: &'static str,
    /// The catalog row's description, in the person's words.
    pub model_description: &'static str,
}

/// The providers Crosspond reaches, in display order: Google Gemini's
/// Decisions API first (it is the model a binding that names none keeps
/// deciding with), then TypeSafe AI's Jev.
pub const DECISION_PROVIDERS: [DecisionProvider; 2] = [
    DecisionProvider {
        id: "gemini",
        label: "Google Gemini",
        key_shape: "AIza…",
        model: "gemini-decision-2",
        model_label: "Gemini Decision 2",
        model_description: "Google's typed decision model — choice, yes/no and rubric questions",
    },
    DecisionProvider {
        id: "jev",
        label: "TypeSafe AI Jev",
        key_shape: "apikey_…",
        model: "jev-latest",
        model_label: "Jev (jev-latest)",
        model_description: "TypeSafe AI's System One decision model — choice, noul and score questions",
    },
];

/// The provider row `id` names, if any. Pure.
pub fn decision_provider(id: &str) -> Option<&'static DecisionProvider> {
    let id = id.trim();
    DECISION_PROVIDERS.iter().find(|provider| provider.id == id)
}

/// The provider a model id belongs to: a listed model id, a provider's own id,
/// or one of that provider's other releases (`jev-1.16.0`, `jev-preview`,
/// `gemini-decision-1`). A binding may name the provider or its model; both
/// resolve here, and a word this build does not know is `None` (refused by name
/// where it is used, never swapped for another provider). Pure.
///
/// The release rule is the listed model's own family (`jev` for `jev-latest`,
/// `gemini-decision` for `gemini-decision-2`) followed by a version
/// (`1.16.0`, `1`) or one of the vendor's release words (`latest`, `preview`) —
/// so a conversational model that merely starts with a vendor's name
/// (`gemini-2.5-pro`) is not mistaken for a decision model.
pub fn decision_provider_for(model: &str) -> Option<&'static DecisionProvider> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    if let Some(provider) = DECISION_PROVIDERS
        .iter()
        .find(|provider| provider.model.eq_ignore_ascii_case(model))
    {
        return Some(provider);
    }
    if let Some(provider) = decision_provider(model) {
        return Some(provider);
    }
    let lower = model.to_ascii_lowercase();
    DECISION_PROVIDERS.iter().find(|provider| {
        let family = model_family(provider.model);
        let Some(tail) = lower
            .strip_prefix(&family)
            .and_then(|rest| rest.strip_prefix('-'))
        else {
            return false;
        };
        is_release(tail)
    })
}

/// A listed model id's family: its segments without the trailing release ones
/// (`gemini-decision-2` → `gemini-decision`, `jev-latest` → `jev`). Pure.
fn model_family(model: &str) -> String {
    const RELEASE_WORDS: [&str; 2] = ["latest", "preview"];
    let mut segments: Vec<&str> = model.split('-').collect();
    while let Some(last) = segments.last().copied() {
        let numeric = !last.is_empty() && last.chars().all(|c| c.is_ascii_digit());
        let word = RELEASE_WORDS.contains(&last.to_ascii_lowercase().as_str());
        if numeric || word {
            segments.pop();
        } else {
            break;
        }
    }
    segments.join("-")
}

/// Whether `tail` names another release of a listed model: a dotted version
/// (`1.16.0`), a bare number (`1`) or a release word (`latest`, `preview`).
fn is_release(tail: &str) -> bool {
    const RELEASE_WORDS: [&str; 2] = ["latest", "preview"];
    if RELEASE_WORDS.contains(&tail) {
        return true;
    }
    !tail.is_empty()
        && tail
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

/// The model id a decision binding that names no model decides with: the
/// catalog's default. Frozen at Gemini's, so an existing `{harness,
/// model: null}` binding keeps judging with the model it judges with today.
/// Pure.
pub fn decision_default_model() -> &'static str {
    DECISION_PROVIDERS[0].model
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_has_a_distinct_id_and_model() {
        let ids: Vec<&str> = DECISION_PROVIDERS.iter().map(|p| p.id).collect();
        let models: Vec<&str> = DECISION_PROVIDERS.iter().map(|p| p.model).collect();
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "{ids:?}");
        let mut unique = models.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), models.len(), "{models:?}");
        for provider in DECISION_PROVIDERS {
            assert_eq!(
                provider.id,
                provider.id.to_ascii_lowercase(),
                "{provider:?}"
            );
            assert!(!provider.label.is_empty() && !provider.key_shape.is_empty());
        }
    }

    #[test]
    fn a_model_id_a_provider_id_and_a_versioned_release_all_resolve() {
        assert_eq!(
            decision_provider_for("gemini-decision-2").map(|p| p.id),
            Some("gemini")
        );
        assert_eq!(
            decision_provider_for("jev-latest").map(|p| p.id),
            Some("jev")
        );
        assert_eq!(decision_provider_for("jev").map(|p| p.id), Some("jev"));
        assert_eq!(
            decision_provider_for("gemini").map(|p| p.id),
            Some("gemini")
        );
        assert_eq!(
            decision_provider_for("jev-1.14.0").map(|p| p.id),
            Some("jev")
        );
        assert_eq!(
            decision_provider_for("jev-1.16.0").map(|p| p.id),
            Some("jev")
        );
        assert_eq!(
            decision_provider_for(" JEV-LATEST ").map(|p| p.id),
            Some("jev")
        );
        assert!(decision_provider_for("").is_none());
        assert!(decision_provider_for("openai-decisions").is_none());
        // The `-` stem rule does not invent a provider from a lookalike.
        assert!(decision_provider_for("jeverly").is_none());
        assert!(decision_provider_for("gemini-2.5-pro").is_none());
    }

    #[test]
    fn the_default_model_is_the_one_a_nameless_binding_already_uses() {
        // A saved `{harness: "gemini-decision", model: null}` binding must keep
        // deciding with Gemini's model; see the Decision Model spec, §7.3.
        assert_eq!(decision_default_model(), "gemini-decision-2");
    }
}
