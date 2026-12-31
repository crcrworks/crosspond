//! The Decision Model harness: one harness that answers typed decision
//! questions, over the decision providers [`zeron_proto::decision`] lists.
//!
//! A decision model is not a coding agent: it answers a batch of `choice`,
//! `noul` and `score` questions against shared input and never holds a
//! conversation. Crosspond uses it for workflow judged stages (the Decision
//! Model setting, ADR 0091), so this harness advertises its models with
//! [`zeron_proto::ModelKind::Decision`], answers their API keys from
//! Settings → Providers, and refuses chat turns by name.
//!
//! What is vendor-specific lives in one [`Provider`] impl per API
//! ([`gemini`], [`jev`]): the endpoint, how the shared input and the canonical
//! questions map onto its request, how its answers come back, and how its key
//! travels. This module is the harness: the identity, the catalog built from
//! the table, the provider a call resolves to, and the one HTTP client they
//! share. Everything the three crates agree on (id, label, key shape, model)
//! is the table in `crates/proto`, never a list kept here.

use async_trait::async_trait;
use futures::stream::BoxStream;

use zeron_proto::decision::{
    DECISION_PROVIDERS, DecisionProvider, decision_default_model, decision_provider_for,
};
use zeron_proto::{
    AgentEvent, HarnessId, Model, ModelKind, ReasoningLevel, RunRequest, SteeringMode,
};

use crate::{Harness, HarnessError, RunControls};

mod gemini;
mod jev;

/// One decision API: how its request is built from the canonical question
/// shape, how its answers are read back, and how its key travels.
///
/// `pub(crate)`: the table in `crates/proto` is the public contract, a vendor's
/// field names are not.
pub(crate) trait Provider: Send + Sync {
    /// The provider row this impl serves (`crates/proto`'s table).
    fn provider(&self) -> &'static DecisionProvider;

    /// The API origin, honouring this provider's env overrides (tests and
    /// proxies), with the default origin otherwise.
    fn base_url(&self) -> String;

    /// The full endpoint URL for `base` (the default [`Provider::base_url`]
    /// when none), accepting a value that already names the endpoint.
    fn url(&self, base: Option<&str>) -> String;

    /// How the key travels: the header and its value.
    fn auth(&self, key: &str) -> (&'static str, String);

    /// The request body, built from the model id, the shared input and the
    /// canonical questions — the one place a vendor's field names live.
    fn request(&self, model: &str, input: &str, questions: &serde_json::Value)
    -> serde_json::Value;

    /// The `answers` map from the response body, or a refusal naming this
    /// provider and never carrying the key.
    fn answers(
        &self,
        status: reqwest::StatusCode,
        body: &str,
    ) -> Result<serde_json::Value, HarnessError>;
}

static GEMINI: gemini::Gemini = gemini::Gemini;
static JEV: jev::Jev = jev::Jev;

/// The impls, one per [`DECISION_PROVIDERS`] row, in that order — a `static`
/// so a slice of them is `&'static` wherever it is asked for.
static PROVIDERS: [&'static dyn Provider; 2] = [&GEMINI, &JEV];

/// One impl per [`DECISION_PROVIDERS`] row, in its order.
fn providers() -> &'static [&'static dyn Provider] {
    &PROVIDERS
}

/// The base URL `provider_id`'s API calls go to, honouring its env overrides —
/// what the account layer's key check reaches the same host with. Empty for a
/// provider this harness does not reach.
pub fn api_base(provider_id: &str) -> String {
    providers()
        .iter()
        .find(|provider| provider.provider().id == provider_id)
        .map(|provider| provider.base_url())
        .unwrap_or_default()
}

/// The Decision Model harness and its catalog of decision models.
#[derive(Clone)]
pub struct DecisionHarness {
    base_url: Option<String>,
    http: reqwest::Client,
}

impl Default for DecisionHarness {
    fn default() -> Self {
        Self::new()
    }
}

impl DecisionHarness {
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

    /// The model id a call under `model` sends: a listed model id as it is, a
    /// provider's id as that provider's model, a pinned release
    /// (`jev-1.16.0`) as itself, and no model at all as the catalog's default.
    fn model_id(provider: &DecisionProvider, model: Option<&str>) -> String {
        match model.map(str::trim).filter(|model| !model.is_empty()) {
            Some(model) if model.eq_ignore_ascii_case(provider.id) => provider.model.to_string(),
            Some(model) => model.to_string(),
            None => decision_default_model().to_string(),
        }
    }

    /// `POST` one provider's decision endpoint with the key in its own header,
    /// returning the response's `answers` map.
    pub async fn decide_for(
        &self,
        key: Option<&str>,
        model: Option<&str>,
        input: &str,
        questions: serde_json::Value,
    ) -> Result<serde_json::Value, HarnessError> {
        let named = model.map(str::trim).filter(|model| !model.is_empty());
        let provider = match named {
            Some(model) => decision_provider_for(model),
            None => decision_provider_for(decision_default_model()),
        }
        .ok_or_else(|| {
            let offered = DECISION_PROVIDERS
                .iter()
                .map(|provider| provider.model)
                .collect::<Vec<_>>()
                .join(", ");
            HarnessError::Protocol(format!(
                "`{}` is not a decision model this device offers: it offers {offered}",
                named.unwrap_or_default()
            ))
        })?;
        let api = providers()
            .iter()
            .find(|api| api.provider().id == provider.id)
            .copied()
            .ok_or_else(|| {
                HarnessError::Protocol(format!(
                    "{} is listed as a decision provider with no API behind it in this build",
                    provider.label
                ))
            })?;
        let model = Self::model_id(provider, named);
        let key = key.map(str::trim).filter(|key| !key.is_empty());
        let Some(key) = key else {
            return Err(HarnessError::Protocol(format!(
                "{} ({model}) has no API key on this device — add one in Settings → Providers \
                 under Decision Model → {}",
                provider.label, provider.label
            )));
        };
        let url = api.url(self.base_url.as_deref());
        let (header, value) = api.auth(key);
        let body = api.request(&model, input, &questions);
        let response = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .header(header, value)
            .json(&body)
            .send()
            .await
            .map_err(|error| {
                let error = error.without_url();
                HarnessError::Protocol(format!(
                    "{} ({model}) could not be reached: {error}",
                    provider.label
                ))
            })?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        api.answers(status, &text).map_err(|error| match error {
            // The impl's refusal says what the API answered; the provider and
            // the model ride along so a refusal always names whose API and
            // which model (a pinned release included) failed.
            HarnessError::Protocol(message) => {
                HarnessError::Protocol(format!("{} ({model}) {message}", provider.label))
            }
            other => other,
        })
    }
}

#[async_trait]
impl Harness for DecisionHarness {
    fn id(&self) -> HarnessId {
        HarnessId::DecisionModel
    }

    fn display_name(&self) -> &str {
        "Decision Model"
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
        DECISION_PROVIDERS
            .iter()
            .map(|provider| Model {
                id: provider.model.to_string(),
                label: provider.model_label.to_string(),
                description: Some(provider.model_description.to_string()),
                provider: None,
                kind: ModelKind::Decision,
                reasoning_levels: Vec::new(),
                options: Vec::new(),
                default: provider.model == decision_default_model(),
            })
            .collect()
    }

    /// The providers this harness answers for: the account layer and the
    /// engine ask this rather than comparing a harness id.
    fn decision_providers(&self) -> &'static [DecisionProvider] {
        &DECISION_PROVIDERS
    }

    fn decision_needs_api_key(&self) -> bool {
        !self.decision_providers().is_empty()
    }

    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(self.fallback_models())
    }

    async fn decide(
        &self,
        key: Option<&str>,
        input: &str,
        questions: serde_json::Value,
    ) -> Result<serde_json::Value, HarnessError> {
        self.decide_for(key, None, input, questions).await
    }

    async fn decide_for(
        &self,
        key: Option<&str>,
        model: Option<&str>,
        input: &str,
        questions: serde_json::Value,
    ) -> Result<serde_json::Value, HarnessError> {
        DecisionHarness::decide_for(self, key, model, input, questions).await
    }

    async fn run(
        &self,
        _request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        Err(HarnessError::Protocol(
            "a decision model answers structured decision questions and cannot hold a \
             conversation; pick it only in the Decision Model setting"
                .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catalog_lists_one_decision_row_per_provider_with_one_default() {
        let harness = DecisionHarness::new();
        let models = harness.models().await.unwrap();
        assert_eq!(models.len(), DECISION_PROVIDERS.len());
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gemini-decision-2", "jev-latest"]
        );
        assert_eq!(models[0].label, "Gemini Decision 2");
        assert_eq!(models[1].label, "Jev (jev-latest)");
        for model in &models {
            assert_eq!(model.kind, ModelKind::Decision, "{model:?}");
            assert!(model.description.is_some(), "{model:?}");
        }
        // A binding that names no model keeps deciding with the same model it
        // does today (`gemini-decision-2`), whatever the table's order.
        let defaults: Vec<&str> = models
            .iter()
            .filter(|model| model.default)
            .map(|model| model.id.as_str())
            .collect();
        assert_eq!(defaults, [decision_default_model()]);
        assert_eq!(harness.id().as_str(), "gemini-decision");
        assert_eq!(harness.display_name(), "Decision Model");
        assert!(harness.decision_needs_api_key());
        assert_eq!(harness.decision_providers().len(), DECISION_PROVIDERS.len());
    }

    #[test]
    fn every_table_row_has_one_provider_impl_in_the_table_s_order() {
        assert_eq!(providers().len(), DECISION_PROVIDERS.len());
        for (api, row) in providers().iter().zip(DECISION_PROVIDERS.iter()) {
            assert_eq!(api.provider().id, row.id);
            assert_eq!(api.provider().model, row.model);
        }
    }

    #[test]
    fn a_provider_id_sends_that_provider_s_listed_model() {
        let gemini = &DECISION_PROVIDERS[0];
        let jev = &DECISION_PROVIDERS[1];
        assert_eq!(DecisionHarness::model_id(gemini, None), "gemini-decision-2");
        assert_eq!(
            DecisionHarness::model_id(gemini, Some("jev-latest")),
            "jev-latest"
        );
        assert_eq!(DecisionHarness::model_id(jev, Some("jev")), "jev-latest");
        assert_eq!(
            DecisionHarness::model_id(jev, Some("jev-1.16.0")),
            "jev-1.16.0"
        );
        assert_eq!(
            DecisionHarness::model_id(jev, Some("  ")),
            "gemini-decision-2"
        );
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// One request, as it reached a local listener: its head and its body.
    struct Heard {
        head: String,
        body: String,
    }

    /// A local listener that answers one request with `reply` and hands back
    /// what it heard.
    async fn listen(reply: String) -> (String, tokio::task::JoinHandle<Heard>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let mut length = 0usize;
            let mut head_end = None;
            loop {
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if head_end.is_none()
                    && let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    head_end = Some(at + 4);
                    let head = String::from_utf8_lossy(&raw[..at]);
                    length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                }
                if let Some(at) = head_end
                    && raw.len() >= at + length
                {
                    break;
                }
            }
            let at = head_end.unwrap();
            let heard = Heard {
                head: String::from_utf8_lossy(&raw[..at]).to_string(),
                body: String::from_utf8_lossy(&raw[at..]).to_string(),
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.len(),
                reply
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            heard
        });
        (format!("http://{addr}"), server)
    }

    fn canonical() -> serde_json::Value {
        serde_json::json!({
            "verdict": {
                "type": "choice",
                "instructions": "which way?",
                "criteria": { "advance": "go on", "loopBack": "fix it" }
            },
            "criterion_0_pass": {
                "type": "noul",
                "instructions": "did it work?",
                "criteria": { "true_description": "it works", "false_description": "it does not" }
            }
        })
    }

    #[tokio::test]
    async fn decide_posts_gemini_s_own_shape_with_its_key_header() {
        let (base, server) = listen(
            serde_json::json!({
                "answers": { "verdict": { "type": "choice", "choice": "advance", "confidence": 0.9 } }
            })
            .to_string(),
        )
        .await;
        let harness = DecisionHarness::new().with_base_url(base);
        let answers = harness
            .decide(Some("AIza-test-key"), "the work", canonical())
            .await
            .unwrap();
        assert_eq!(answers["verdict"]["choice"], "advance");
        let heard = server.await.unwrap();
        let lower = heard.head.to_lowercase();
        assert!(
            lower.starts_with("post /v1beta/decisions "),
            "{}",
            heard.head
        );
        assert!(lower.contains("x-goog-api-key:"), "{}", heard.head);
        assert!(!lower.contains("authorization:"), "{}", heard.head);
        let sent: serde_json::Value = serde_json::from_str(&heard.body).unwrap();
        // `decide` is `decide_for` with the frozen default model.
        assert_eq!(sent["model"], "gemini-decision-2");
        assert_eq!(sent["input"], "the work");
        assert_eq!(sent["questions"]["verdict"]["type"], "choice");
        assert_eq!(
            sent["questions"]["criterion_0_pass"]["criteria"]["true_description"],
            "it works"
        );
    }

    #[tokio::test]
    async fn decide_for_jev_posts_state_and_true_false_with_a_bearer_key() {
        let (base, server) = listen(
            serde_json::json!({
                "model": "jev-1.14.0",
                "answers": {
                    "verdict": { "type": "choice", "choice": "advance", "confidence": 0.8 },
                    "criterion_0_pass": { "type": "noul", "noul": 0.71 },
                    "criterion_0_score": { "type": "score", "score": 2.63, "confidence": 0.6 }
                },
                "usage": { "input_tokens": 10, "output_tokens": 2 }
            })
            .to_string(),
        )
        .await;
        let harness = DecisionHarness::new().with_base_url(base);
        let mut questions = canonical();
        questions["criterion_0_score"] = serde_json::json!({
            "type": "score",
            "instructions": "how well?",
            "criteria": ["not at all", "barely", "with gaps", "it does", "beyond"]
        });
        let answers = harness
            .decide_for(
                Some("apikey_jev"),
                Some("jev-latest"),
                "the work",
                questions,
            )
            .await
            .unwrap();
        // A Jev `noul` has no `confidence` and a `score` may fall between two
        // levels: the answers map is returned as it is.
        assert_eq!(answers["criterion_0_pass"]["noul"], 0.71);
        assert!(answers["criterion_0_pass"].get("confidence").is_none());
        assert_eq!(answers["criterion_0_score"]["score"], 2.63);
        assert!(
            answers.get("model").is_none(),
            "the answered model is not part of the contract"
        );
        let heard = server.await.unwrap();
        let lower = heard.head.to_lowercase();
        assert!(lower.starts_with("post /v1/systemone "), "{}", heard.head);
        assert!(lower.contains("authorization: bearer"), "{}", heard.head);
        assert!(!lower.contains("x-goog-api-key"), "{}", heard.head);
        let sent: serde_json::Value = serde_json::from_str(&heard.body).unwrap();
        assert_eq!(sent["model"], "jev-latest");
        assert_eq!(sent["state"], "the work");
        assert!(sent.get("input").is_none());
        // Only a noul's criteria are renamed; a choice and a score are not.
        assert_eq!(
            sent["questions"]["criterion_0_pass"]["criteria"]["true"],
            "it works"
        );
        assert_eq!(
            sent["questions"]["criterion_0_pass"]["criteria"]["false"],
            "it does not"
        );
        assert_eq!(sent["questions"]["verdict"], canonical()["verdict"]);
        assert_eq!(
            sent["questions"]["criterion_0_score"]["criteria"][4],
            "beyond"
        );
    }

    #[tokio::test]
    async fn a_missing_key_names_settings_providers_and_the_provider() {
        let harness = DecisionHarness::new();
        let gemini = harness
            .decide(None, "input", canonical())
            .await
            .unwrap_err()
            .to_string();
        assert!(gemini.contains("Settings → Providers"), "{gemini}");
        assert!(gemini.contains("Google Gemini"), "{gemini}");
        let jev = harness
            .decide_for(Some("   "), Some("jev-latest"), "input", canonical())
            .await
            .unwrap_err()
            .to_string();
        assert!(jev.contains("Decision Model → TypeSafe AI Jev"), "{jev}");
        assert!(!jev.contains("Gemini"), "{jev}");
    }

    #[tokio::test]
    async fn a_model_no_provider_answers_is_refused_by_name() {
        let harness = DecisionHarness::new();
        let error = harness
            .decide_for(
                Some("a-key"),
                Some("jev-2-unheard-of"),
                "input",
                canonical(),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("`jev-2-unheard-of` is not a decision model"),
            "{error}"
        );
        assert!(error.contains("gemini-decision-2"), "{error}");
        assert!(error.contains("jev-latest"), "{error}");
    }

    #[tokio::test]
    async fn a_refusal_names_the_provider_the_model_and_never_the_key() {
        // A 401 from Jev's endpoint: the detail is Jev's own words, and the
        // key is nowhere in the message.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"detail":"Invalid API key"}"#;
            let response = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let harness = DecisionHarness::new().with_base_url(format!("http://{addr}"));
        let error = harness
            .decide_for(
                Some("apikey_secret"),
                Some("jev-latest"),
                "input",
                canonical(),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("TypeSafe AI Jev (jev-latest)"), "{error}");
        assert!(error.contains("Invalid API key"), "{error}");
        assert!(!error.contains("apikey_secret"), "{error}");
        served.await.unwrap();
    }
}
