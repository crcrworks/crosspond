//! TypeSafe AI's Jev — the System One typed-decision API:
//! `POST /v1/systemone`.
//!
//! Sources: <https://docs.typesafe.ai/api/system-one>,
//! <https://docs.typesafe.ai/primitives/{choice,noul,score}>,
//! <https://docs.typesafe.ai/models> and <https://docs.typesafe.ai/api/list-models>.
//!
//! Two field names differ from the canonical (Gemini's) shape, and both are
//! mapped here, never in the workflow code:
//!
//! | canonical | Jev |
//! | --- | --- |
//! | the shared input, top-level `input` | `state` (a string, object or array) |
//! | a `noul` criteria `true_description` / `false_description` | `true` / `false` |
//!
//! Everything else is the same: `choice` criteria are the option map, `score`
//! criteria the ordered level strings, `type` and `instructions` as they are.
//! The answer objects use the same field names as Gemini's (`choice` /
//! `probabilities` / `confidence`, `score` / `probabilities` / `legend`, `noul`)
//! with one difference: a Jev `noul` answer carries no `confidence`. `score` is
//! a float across the level indices, exactly as Gemini's is, so the caller's
//! rubric mapping is the same for both (see `crates/engine`'s
//! `decide_decision_review`: its `(0.0..=4.0)` mapping is right only because
//! that rubric has five levels).
//!
//! Keys are created in the TypeSafe console (<https://console.typesafe.ai/keys>)
//! and start with `apikey_`; the key travels as `Authorization: Bearer`. Models
//! are `jev-latest` (the listed default), `jev-preview`, and versioned ids such
//! as `jev-1.16.0`. Errors are FastAPI-style `{"detail": …}` — a string, or a
//! list of `{loc,msg,type}` for a 422 — and 429/529 are documented as
//! retryable (this build does not retry: a decision call that fails records its
//! refusal and the person can re-open the review).

use zeron_proto::decision::{DecisionProvider, decision_provider};

use crate::HarnessError;
use crate::decision::Provider;

/// The TypeSafe AI API origin.
pub const DEFAULT_BASE_URL: &str = "https://api.typesafe.ai";
/// The endpoint path under the API origin.
pub const SYSTEMONE_PATH: &str = "/v1/systemone";
/// The regional origin (US-only processing): reachable through the base-url
/// overrides, not a provider row of its own.
pub const REGIONAL_BASE_URL: &str = "https://api.us.typesafe.ai";

/// TypeSafe AI's Jev (System One).
pub(crate) struct Jev;

impl Provider for Jev {
    fn provider(&self) -> &'static DecisionProvider {
        decision_provider("jev").expect("the table lists Jev")
    }

    fn base_url(&self) -> String {
        api_base()
    }

    fn url(&self, base: Option<&str>) -> String {
        systemone_url(base)
    }

    fn auth(&self, key: &str) -> (&'static str, String) {
        ("Authorization", format!("Bearer {key}"))
    }

    /// Jev's field names: `state` for the shared input, `true`/`false` for a
    /// noul's criteria.
    fn request(
        &self,
        model: &str,
        input: &str,
        questions: &serde_json::Value,
    ) -> serde_json::Value {
        serde_json::json!({
            "model": model,
            "state": input,
            "questions": retype(questions),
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
                .and_then(|value| value.get("detail").cloned())
                .map(|detail| match detail {
                    // A 422's `detail` is the validation list.
                    serde_json::Value::String(text) => text,
                    other => other.to_string(),
                })
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| format!("answered {status}"));
            return Err(HarnessError::Protocol(message));
        }
        let parsed: serde_json::Value = serde_json::from_str(body)
            .map_err(|error| HarnessError::Protocol(format!("returned invalid JSON: {error}")))?;
        // The response's own `model` (the versioned id that answered) and
        // `usage` are dropped: `Harness::decide` returns the answers map, and
        // that is the frozen contract (logged at debug instead).
        if let Some(answering) = parsed.get("model").and_then(serde_json::Value::as_str) {
            tracing::debug!(model = answering, "a Jev decision answered");
        }
        parsed
            .get("answers")
            .cloned()
            .ok_or_else(|| HarnessError::Protocol("returned no `answers` map".into()))
    }
}

/// The canonical questions with Jev's two words swapped: a `noul`'s criteria
/// are `{true, false}`. Every other question is passed through as built.
fn retype(questions: &serde_json::Value) -> serde_json::Value {
    let Some(map) = questions.as_object() else {
        return questions.clone();
    };
    let mut out = serde_json::Map::with_capacity(map.len());
    for (id, question) in map {
        let mut question = question.clone();
        if question.get("type").and_then(serde_json::Value::as_str) == Some("noul")
            && let Some(criteria) = question.get_mut("criteria").and_then(|c| c.as_object_mut())
        {
            if let Some(pass) = criteria.remove("true_description") {
                criteria.insert("true".into(), pass);
            }
            if let Some(fail) = criteria.remove("false_description") {
                criteria.insert("false".into(), fail);
            }
        }
        out.insert(id.clone(), question);
    }
    serde_json::Value::Object(out)
}

/// The TypeSafe AI API origin, overridable for tests and proxies (the vendor's
/// own SDK variable among them). A value that already names the endpoint is
/// accepted too.
pub fn api_base() -> String {
    const VARS: [&str; 5] = [
        "ZERON_JEV_BASE_URL",
        "ZERON_JEV_SYSTEMONE_BASE_URL",
        "ZERON_DECISION_JEV_BASE_URL",
        "TYPESAFE_BASE_URL",
        "TYPESAFE_API_BASE_URL",
    ];
    for name in VARS {
        if let Ok(value) = std::env::var(name) {
            let value = value.trim().trim_end_matches('/');
            if value.is_empty() {
                continue;
            }
            if let Some(root) = value.strip_suffix(SYSTEMONE_PATH) {
                return root.trim_end_matches('/').to_string();
            }
            if let Some(root) = value.strip_suffix("/v1") {
                return root.trim_end_matches('/').to_string();
            }
            return value.to_string();
        }
    }
    DEFAULT_BASE_URL.to_string()
}

/// The full System One URL for a base (the default [`api_base`] when none).
pub fn systemone_url(base: Option<&str>) -> String {
    let base = base
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .map(str::to_string)
        .unwrap_or_else(api_base);
    let mut trimmed = base.trim_end_matches('/');
    if let Some(root) = trimmed.strip_suffix(SYSTEMONE_PATH) {
        return format!("{}{}", root.trim_end_matches('/'), SYSTEMONE_PATH);
    }
    if let Some(root) = trimmed.strip_suffix("/v1") {
        trimmed = root.trim_end_matches('/');
    }
    format!("{trimmed}{SYSTEMONE_PATH}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANONICAL: &str = r#"{
        "verdict": {
            "type": "choice",
            "instructions": "which way?",
            "criteria": { "advance": "go on", "loopBack": "fix it" }
        },
        "criterion_0_pass": {
            "type": "noul",
            "instructions": "did it work?",
            "criteria": { "true_description": "it works", "false_description": "it does not" }
        },
        "criterion_0_score": {
            "type": "score",
            "instructions": "how well?",
            "criteria": ["not at all", "barely", "with gaps", "it does", "beyond"]
        }
    }"#;

    #[test]
    fn the_request_renames_only_the_state_and_a_noul_s_criteria() {
        let questions: serde_json::Value = serde_json::from_str(CANONICAL).unwrap();
        let body = Jev.request("jev-latest", "the work", &questions);
        assert_eq!(body["model"], "jev-latest");
        assert_eq!(body["state"], "the work");
        assert!(body.get("input").is_none());
        // A choice and a score are untouched.
        assert_eq!(body["questions"]["verdict"], questions["verdict"]);
        assert_eq!(
            body["questions"]["criterion_0_score"],
            questions["criterion_0_score"]
        );
        // A noul's criteria are `true`/`false`.
        assert_eq!(
            body["questions"]["criterion_0_pass"]["criteria"]["true"],
            "it works"
        );
        assert_eq!(
            body["questions"]["criterion_0_pass"]["criteria"]["false"],
            "it does not"
        );
        assert!(
            body["questions"]["criterion_0_pass"]["criteria"]
                .get("true_description")
                .is_none()
        );
        assert_eq!(
            Jev.auth("apikey_x"),
            ("Authorization", "Bearer apikey_x".to_string())
        );
    }

    #[test]
    fn an_answer_keeps_the_answers_map_and_drops_jev_s_own_words() {
        let answers = Jev
            .answers(
                reqwest::StatusCode::OK,
                r#"{
                    "model": "jev-1.14.0",
                    "answers": {
                        "verdict": { "type": "choice", "choice": "advance", "confidence": 0.8 },
                        "criterion_0_pass": { "type": "noul", "noul": 0.71 },
                        "criterion_0_score": { "type": "score", "score": 2.63, "confidence": 0.6 }
                    },
                    "usage": { "input_tokens": 10, "output_tokens": 2 }
                }"#,
            )
            .unwrap();
        // A Jev `noul` has no `confidence`, and a `score` may fall between two
        // levels: both read as they are.
        assert_eq!(answers["criterion_0_pass"]["noul"], 0.71);
        assert!(answers["criterion_0_pass"].get("confidence").is_none());
        assert_eq!(answers["criterion_0_score"]["score"], 2.63);
        assert!(answers.get("model").is_none());
        assert!(answers.get("usage").is_none());
    }

    #[test]
    fn a_refusal_carries_the_detail_string_or_the_validation_list() {
        let error = Jev
            .answers(
                reqwest::StatusCode::UNAUTHORIZED,
                r#"{"detail":"Invalid API key"}"#,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("Invalid API key"), "{error}");
        let error = Jev
            .answers(
                reqwest::StatusCode::UNPROCESSABLE_ENTITY,
                r#"{"detail":[{"loc":["body","questions"],"msg":"too many","type":"value_error"}]}"#,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("too many"), "{error}");
        let error = Jev
            .answers(reqwest::StatusCode::TOO_MANY_REQUESTS, "")
            .unwrap_err()
            .to_string();
        assert!(error.contains("429"), "{error}");
    }

    #[test]
    fn systemone_url_appends_the_path_once() {
        assert_eq!(
            systemone_url(Some("http://127.0.0.1:9")),
            "http://127.0.0.1:9/v1/systemone"
        );
        assert_eq!(
            systemone_url(Some("http://127.0.0.1:9/v1/systemone")),
            "http://127.0.0.1:9/v1/systemone"
        );
        assert_eq!(
            systemone_url(Some("http://127.0.0.1:9/v1")),
            "http://127.0.0.1:9/v1/systemone"
        );
        assert_eq!(DEFAULT_BASE_URL, "https://api.typesafe.ai");
        assert_eq!(REGIONAL_BASE_URL, "https://api.us.typesafe.ai");
    }
}
