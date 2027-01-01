//! Google Gemini's Decisions API: `POST /v1beta/decisions`.
//!
//! Source: <https://ai.google.dev/gemini-api/docs/decisions> and the API
//! reference <https://aistudio.google.com/api-reference/decisions/create-decision>.
//! The canonical question shape (`crates/engine`'s `decision_questions`) is
//! Gemini's own, so this impl maps nothing on the question side: it sends
//! `{model, input, questions}` and reads `answers` back.
//!
//! Limits this build stays inside: model ids `gemini-decision-1`/`-2` (only
//! `-2` is listed), 1–1000 questions keyed `[A-Za-z0-9_-]{1,64}`, a `choice`
//! with 2–255 options, a `score` with 2–255 ordered levels, and a `noul` whose
//! criteria are `true_description`/`false_description`. Errors come back as
//! `{"error": {"message": …}}`; a bad key is 400/403 with `API_KEY_INVALID` or
//! `PERMISSION_DENIED`.

use zeron_proto::decision::{DecisionProvider, decision_provider};

use crate::HarnessError;
use crate::decision::Provider;

/// The Gemini Developer API origin.
pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// The endpoint path under the API origin.
pub const DECISIONS_PATH: &str = "/v1beta/decisions";
/// The header the key travels in (never `?key=`: urls get logged).
pub const KEY_HEADER: &str = "x-goog-api-key";

/// Google's Decisions API.
pub(crate) struct Gemini;

impl Provider for Gemini {
    fn provider(&self) -> &'static DecisionProvider {
        decision_provider("gemini").expect("the table lists Gemini")
    }

    fn base_url(&self) -> String {
        api_base()
    }

    fn url(&self, base: Option<&str>) -> String {
        decisions_url(base)
    }

    fn auth(&self, key: &str) -> (&'static str, String) {
        (KEY_HEADER, key.to_string())
    }

    /// Gemini's own field names — the canonical shape, sent as it is built.
    fn request(
        &self,
        model: &str,
        input: &str,
        questions: &serde_json::Value,
    ) -> serde_json::Value {
        serde_json::json!({
            "model": model,
            "input": input,
            "questions": questions,
        })
    }

    fn answers(
        &self,
        status: reqwest::StatusCode,
        body: &str,
    ) -> Result<serde_json::Value, HarnessError> {
        if !status.is_success() {
            let message = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|value| {
                    value
                        .pointer("/error/message")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| format!("answered {status}"));
            return Err(HarnessError::Protocol(message));
        }
        let parsed: serde_json::Value = serde_json::from_str(body)
            .map_err(|error| HarnessError::Protocol(format!("returned invalid JSON: {error}")))?;
        parsed
            .get("answers")
            .cloned()
            .ok_or_else(|| HarnessError::Protocol("returned no `answers` map".into()))
    }
}

/// The Gemini API origin, overridable for tests and proxies. A value that
/// already includes `/v1beta/decisions` is accepted too.
pub fn api_base() -> String {
    const VARS: [&str; 11] = [
        "ZERON_GEMINI_DECISIONS_BASE_URL",
        "ZERON_GEMINI_DECISIONS_URL",
        "ZERON_GEMINI_API_BASE_URL",
        "ZERON_GEMINI_API_BASE",
        "GEMINI_DECISIONS_BASE_URL",
        "GEMINI_DECISIONS_API_BASE_URL",
        "GEMINI_API_BASE_URL",
        "GOOGLE_GEMINI_BASE_URL",
        "GOOGLE_GENAI_BASE_URL",
        "GEMINI_BASE_URL",
        "ZERON_DECISIONS_BASE_URL",
    ];
    for name in VARS {
        if let Ok(value) = std::env::var(name) {
            let value = value.trim().trim_end_matches('/');
            if value.is_empty() {
                continue;
            }
            if let Some(root) = value.strip_suffix(DECISIONS_PATH) {
                return root.trim_end_matches('/').to_string();
            }
            if let Some(root) = value.strip_suffix("/v1beta") {
                return root.trim_end_matches('/').to_string();
            }
            return value.to_string();
        }
    }
    DEFAULT_BASE_URL.to_string()
}

/// The full Decisions API URL for a base (the default [`api_base`] when none).
pub fn decisions_url(base: Option<&str>) -> String {
    let base = base
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .map(str::to_string)
        .unwrap_or_else(api_base);
    let mut trimmed = base.trim_end_matches('/');
    if let Some(root) = trimmed.strip_suffix(DECISIONS_PATH) {
        return format!("{}{}", root.trim_end_matches('/'), DECISIONS_PATH);
    }
    if let Some(root) = trimmed.strip_suffix("/v1beta") {
        trimmed = root.trim_end_matches('/');
    }
    format!("{trimmed}{DECISIONS_PATH}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_url_appends_the_v1beta_path_once() {
        assert_eq!(
            decisions_url(Some("http://127.0.0.1:9")),
            "http://127.0.0.1:9/v1beta/decisions"
        );
        assert_eq!(
            decisions_url(Some("http://127.0.0.1:9/v1beta/decisions")),
            "http://127.0.0.1:9/v1beta/decisions"
        );
        assert_eq!(
            decisions_url(Some("http://127.0.0.1:9/v1beta")),
            "http://127.0.0.1:9/v1beta/decisions"
        );
    }

    #[test]
    fn the_request_is_gemini_s_own_shape() {
        let questions = serde_json::json!({
            "verdict": {
                "type": "noul",
                "instructions": "did it work?",
                "criteria": { "true_description": "yes", "false_description": "no" },
            }
        });
        let body = Gemini.request("gemini-decision-2", "the work", &questions);
        assert_eq!(body["model"], "gemini-decision-2");
        assert_eq!(body["input"], "the work");
        assert_eq!(body["questions"], questions);
        assert!(body.get("state").is_none());
        // The Gemini `noul` keeps its own criteria words.
        assert_eq!(
            body["questions"]["verdict"]["criteria"]["true_description"],
            "yes"
        );
        assert_eq!(
            Gemini.auth("AIza-key"),
            ("x-goog-api-key", "AIza-key".to_string())
        );
    }

    #[test]
    fn a_refusal_carries_the_api_s_own_message() {
        let status = reqwest::StatusCode::FORBIDDEN;
        let error = Gemini
            .answers(status, r#"{"error":{"message":"API_KEY_INVALID"}}"#)
            .unwrap_err()
            .to_string();
        assert!(error.contains("API_KEY_INVALID"), "{error}");
        let error = Gemini
            .answers(reqwest::StatusCode::BAD_GATEWAY, "<html>")
            .unwrap_err()
            .to_string();
        assert!(error.contains("502"), "{error}");
        let error = Gemini
            .answers(reqwest::StatusCode::OK, r#"{"usage":{}}"#)
            .unwrap_err()
            .to_string();
        assert!(error.contains("answers"), "{error}");
    }
}
