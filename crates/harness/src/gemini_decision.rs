//! Google's Gemini Decision 2 over the Gemini Decisions API
//! (`POST /v1beta/decisions`).
//!
//! A decision model is not a coding agent: it answers a batch of typed
//! `choice`, `noul` and `score` questions against shared input and never
//! holds a conversation. Crosspond uses it for workflow judged stages (the
//! Decision Model setting, ADR 0091), so this harness advertises the model
//! with [`zeron_proto::ModelKind::Decision`], answers its API key from
//! Settings → Providers, and refuses chat turns by name.

use async_trait::async_trait;
use futures::stream::BoxStream;

use zeron_proto::{
    AgentEvent, HarnessId, Model, ModelKind, ReasoningLevel, RunRequest, SteeringMode,
};

use crate::{Harness, HarnessError, RunControls};

/// The Decisions API model id this harness offers.
pub const MODEL_ID: &str = "gemini-decision-2";
/// The model's display name.
pub const MODEL_LABEL: &str = "Gemini Decision 2";
/// The Gemini Developer API origin.
pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// The endpoint path under the API origin.
pub const DECISIONS_PATH: &str = "/v1beta/decisions";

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
        .filter(|b| !b.is_empty())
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

/// The model catalog row for Gemini Decision 2.
pub fn model() -> Model {
    Model {
        id: MODEL_ID.to_string(),
        label: MODEL_LABEL.to_string(),
        description: Some(
            "Google's typed decision model — choice, yes/no and rubric questions".into(),
        ),
        provider: None,
        kind: ModelKind::Decision,
        reasoning_levels: Vec::new(),
        options: Vec::new(),
        default: true,
    }
}

/// The harness descriptor and model catalog entry for Gemini Decision 2.
#[derive(Clone)]
pub struct GeminiDecisionHarness {
    base_url: Option<String>,
    http: reqwest::Client,
}

impl Default for GeminiDecisionHarness {
    fn default() -> Self {
        Self::new()
    }
}

impl GeminiDecisionHarness {
    pub fn new() -> Self {
        Self {
            base_url: None,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        }
    }

    /// A harness pointed at a specific API origin (a mock server in tests).
    pub fn with_base_url(mut self, base: impl Into<String>) -> Self {
        self.base_url = Some(base.into());
        self
    }

    /// `POST /v1beta/decisions` with the key in `x-goog-api-key`, returning
    /// the response's `answers` map (and the parsed response alongside it
    /// through the error text on refusal).
    pub async fn decide(
        &self,
        key: &str,
        input: &str,
        questions: serde_json::Value,
    ) -> Result<serde_json::Value, HarnessError> {
        if key.trim().is_empty() {
            return Err(HarnessError::Protocol(
                "Gemini Decision 2 has no API key on this device — add one in Settings → Providers under Gemini Decision"
                    .into(),
            ));
        }
        let url = decisions_url(self.base_url.as_deref());
        let body = serde_json::json!({
            "model": MODEL_ID,
            "input": input,
            "questions": questions,
        });
        let response = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .header("x-goog-api-key", key)
            .json(&body)
            .send()
            .await
            .map_err(|error| {
                let error = error.without_url();
                HarnessError::Protocol(format!("Gemini Decision 2 could not be reached: {error}"))
            })?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let message = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| {
                    v.pointer("/error/message")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| format!("Gemini Decision 2 answered {status}"));
            return Err(HarnessError::Protocol(message));
        }
        let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
            HarnessError::Protocol(format!(
                "Gemini Decision 2 returned invalid JSON: {error}"
            ))
        })?;
        parsed.get("answers").cloned().ok_or_else(|| {
            HarnessError::Protocol(
                "Gemini Decision 2 returned no `answers` map".into(),
            )
        })
    }
}

#[async_trait]
impl Harness for GeminiDecisionHarness {
    fn id(&self) -> HarnessId {
        HarnessId::GeminiDecision
    }

    fn display_name(&self) -> &str {
        "Gemini Decision"
    }

    fn supports_steering(&self) -> bool {
        false
    }

    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }

    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[]
    }

    fn fallback_models(&self) -> Vec<Model> {
        vec![model()]
    }

    fn decision_needs_api_key(&self) -> bool {
        true
    }

    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![model()])
    }

    async fn decide(
        &self,
        key: Option<&str>,
        input: &str,
        questions: serde_json::Value,
    ) -> Result<serde_json::Value, HarnessError> {
        GeminiDecisionHarness::decide(self, key.unwrap_or_default(), input, questions).await
    }

    async fn run(
        &self,
        _request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        Err(HarnessError::Protocol(
            "Gemini Decision 2 answers structured decision questions and cannot hold a \
             conversation; pick it only in the Decision Model setting"
                .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catalog_lists_gemini_decision_2_as_a_decision_model() {
        let harness = GeminiDecisionHarness::new();
        let models = harness.models().await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, MODEL_ID);
        assert_eq!(models[0].kind, ModelKind::Decision);
        assert!(models[0].default);
        assert_eq!(harness.id().as_str(), "gemini-decision");
    }

    #[tokio::test]
    async fn decide_posts_to_v1beta_decisions_with_the_key_and_gemini_decision_2() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let mut content_length = 0usize;
            let mut header_end = None;
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none() {
                    if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(at + 4);
                        let head = String::from_utf8_lossy(&raw[..at]);
                        content_length = head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                    }
                }
                if let Some(at) = header_end
                    && raw.len() >= at + content_length
                {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&raw[..header_end.unwrap()]).to_string();
            let body = String::from_utf8_lossy(&raw[header_end.unwrap()..]).to_string();
            let reply_body = serde_json::json!({
                "answers": {
                    "verdict": { "type": "choice", "choice": "advance", "confidence": 0.9 }
                }
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply_body.len(),
                reply_body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            (head, body)
        });
        let harness = GeminiDecisionHarness::new()
            .with_base_url(format!("http://{addr}"));
        let answers = harness
            .decide(
                "AIza-test-key",
                "the work",
                serde_json::json!({"verdict": {"type": "choice", "instructions": "choose", "criteria": {"advance": "go"}}}),
            )
            .await
            .unwrap();
        assert_eq!(answers["verdict"]["choice"], "advance");
        let (head, body) = server.await.unwrap();
        let lower = head.to_lowercase();
        assert!(lower.starts_with("post /v1beta/decisions "), "{head}");
        assert!(lower.contains("x-goog-api-key: aiza-test-key"), "{head}");
        let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(sent["model"], MODEL_ID);
        assert_eq!(sent["input"], "the work");
        assert_eq!(sent["questions"]["verdict"]["type"], "choice");
    }

    #[tokio::test]
    async fn decide_without_a_key_names_settings_providers() {
        let harness = GeminiDecisionHarness::new();
        let error = harness
            .decide("", "input", serde_json::json!({}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("Settings → Providers"), "{error}");
    }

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
    }
}
