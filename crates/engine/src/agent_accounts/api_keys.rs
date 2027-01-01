//! API keys for agents that keep a login per model provider — added in the
//! app instead of a CLI, stored exactly where and how each agent's own CLI
//! stores them (`zeron_proto::providers::api_key_options` says which):
//!
//! - **Pi** — `auth.json`'s provider entry `{"type": "api_key", "key"}`
//!   (pi-ai `envApiKeyAuth`'s login result; pi's `FileAuthStorageBackend`
//!   writes it 0600 under its proper-lockfile lock, as zeron does). Pi reads
//!   a key starting `!` as a shell command and expands `$VAR`s, so a key is
//!   only ever a plain token (see [`valid_key`]).
//! - **OpenCode 1.x** — `auth.json`'s entry `{"type": "api", "key"}` (its
//!   credential schema; 0600). **OpenCode 2.x** keeps every credential in
//!   its own database (`opencode.db`'s `credential` table; `auth.json` is
//!   imported once and never read again), so a key written to `auth.json`
//!   would do nothing: refused, with what to do instead.
//! - **Hermes** — its own credential pool, through its own CLI: `hermes
//!   auth add <provider> --type api-key`, the key on its STDIN (its
//!   `masked_secret_prompt` falls back to `getpass`, which reads stdin when
//!   the child has no terminal — it runs in a session of its own, so it
//!   never has one). Hermes writes and locks its pool itself.
//!
//! Each key is checked with its provider first (a models / key-info call
//! that costs nothing) and only saved once accepted. Like every login on
//! this device, a key added to Pi or OpenCode is also kept in its account
//! slot (owner-only, 0600) so switching away from it and back works.
//!
//! The key is a secret end to end: never logged, never in an error, never
//! in a list (a key row says `API key ····abcd`), never on a command line,
//! and never sent anywhere but its provider — `AddAgentApiKey` is answered
//! only over this device's own IPC (`zeron_rpc::local_only`), and a request
//! naming another device is refused rather than forwarded.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use zeron_proto::providers::api_key_option;
use zeron_proto::AgentApiKeyProvider;

use super::*;

/// A small authenticated request used to check a custom provider whose
/// models endpoint is public (it proves the key is accepted by the API).
#[derive(Clone)]
struct KeyProbe {
    path: String,
    body: serde_json::Value,
}

/// How a provider's key is checked: the cheapest authenticated call it has.
#[derive(Clone)]
struct KeyCheck {
    vendor: String,
    base: String,
    path: String,
    auth: KeyAuth,
    probes: Vec<KeyProbe>,
}

#[derive(Clone, Copy)]
enum KeyAuth {
    Bearer,
    /// Anthropic's `x-api-key` (+ `anthropic-version`).
    Anthropic,
    /// Google's `x-goog-api-key` (never the `?key=` query: urls get logged).
    Google,
}

fn key_check(provider: &str) -> Option<KeyCheck> {
    let check = |vendor: &str, base: &str, path: &str, auth: KeyAuth| KeyCheck {
        vendor: vendor.to_string(),
        base: base.to_string(),
        path: path.to_string(),
        auth,
        probes: Vec::new(),
    };
    Some(match provider {
        "openai" | "openai-api" => check(
            "OpenAI",
            "https://api.openai.com",
            "/v1/models",
            KeyAuth::Bearer,
        ),
        "anthropic" => check(
            "Anthropic",
            "https://api.anthropic.com",
            "/v1/models",
            KeyAuth::Anthropic,
        ),
        "openrouter" => check(
            "OpenRouter",
            "https://openrouter.ai",
            "/api/v1/key",
            KeyAuth::Bearer,
        ),
        "google" | "gemini" => check(
            "Google",
            "https://generativelanguage.googleapis.com",
            "/v1beta/models",
            KeyAuth::Google,
        ),
        // TypeSafe AI's documented account-scoped call: `GET /v1/models` with
        // the key as a bearer token answers 401 for a bad one.
        "typesafe" | "typesafe-ai" | "jev" => check(
            "TypeSafe",
            "https://api.typesafe.ai",
            "/v1/models",
            KeyAuth::Bearer,
        ),
        "xai" => check("xAI", "https://api.x.ai", "/v1/api-key", KeyAuth::Bearer),
        "groq" => check(
            "Groq",
            "https://api.groq.com",
            "/openai/v1/models",
            KeyAuth::Bearer,
        ),
        "deepseek" => check(
            "DeepSeek",
            "https://api.deepseek.com",
            "/models",
            KeyAuth::Bearer,
        ),
        "mistral" => check(
            "Mistral",
            "https://api.mistral.ai",
            "/v1/models",
            KeyAuth::Bearer,
        ),
        _ => return None,
    })
}

/// One built-in provider as Pi's own `builtinProviders()` reports it.
#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PiBuiltinJson {
    id: String,
    name: Option<String>,
    api_key: bool,
    check_base: Option<String>,
    check_api: Option<String>,
    #[serde(default)]
    probe_models: Vec<String>,
}

static PI_BUILTINS: OnceLock<Mutex<Option<(PathBuf, Vec<PiBuiltinJson>)>>> = OnceLock::new();

/// Locates Pi's `@earendil-works/pi-ai/dist/providers/all.js` from the
/// installed Pi executable (npm / mise layouts), or `PI_AI_MODULE` in tests.
fn find_pi_ai_module() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PI_AI_MODULE") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let exe = zeron_harness::PiHarness::new().resolve_executable().ok()?;
    let mut candidates = vec![std::fs::canonicalize(&exe).unwrap_or(exe.clone()), exe.clone()];
    // A bin shim (aube/mise) names its real target in a `target=` line.
    if let Ok(text) = std::fs::read_to_string(&exe) {
        for line in text.lines() {
            if let Some(target) = line.trim().strip_prefix("target=") {
                let target = target.trim();
                let path = if Path::new(target).is_absolute() {
                    PathBuf::from(target)
                } else {
                    exe.parent().unwrap_or(Path::new(".")).join(target)
                };
                candidates.push(path);
            }
        }
    }
    for candidate in candidates {
        if let Some(found) = find_pi_ai_near(&candidate) {
            return Some(found);
        }
    }
    None
}

fn find_pi_ai_near(path: &Path) -> Option<PathBuf> {
    let mut current = Some(path);
    let mut depth = 0;
    while let Some(p) = current {
        let dir = if p.is_dir() { p } else { p.parent().unwrap_or(p) };
        for rel in [
            "node_modules/@earendil-works/pi-ai/dist/providers/all.js",
            "@earendil-works/pi-ai/dist/providers/all.js",
            "../pi-ai/dist/providers/all.js",
            "pi-ai/dist/providers/all.js",
        ] {
            let candidate = dir.join(rel);
            if candidate.is_file() {
                return Some(std::fs::canonicalize(&candidate).unwrap_or(candidate));
            }
        }
        for mise in [dir.join("node_modules/.mise"), dir.join(".mise")] {
            if let Ok(entries) = std::fs::read_dir(&mise) {
                for entry in entries.flatten() {
                    let candidate = entry
                        .path()
                        .join("node_modules/@earendil-works/pi-ai/dist/providers/all.js");
                    if candidate.is_file() {
                        return Some(std::fs::canonicalize(&candidate).unwrap_or(candidate));
                    }
                }
            }
        }
        current = dir.parent();
        depth += 1;
        if depth > 10 {
            break;
        }
    }
    None
}

/// Pi's built-in provider catalog, read from Pi itself (cached by module path).
fn pi_builtin_catalog() -> Vec<PiBuiltinJson> {
    let Some(module) = find_pi_ai_module() else {
        return Vec::new();
    };
    let cache = PI_BUILTINS.get_or_init(|| Mutex::new(None));
    if let Ok(cache) = cache.lock()
        && let Some((path, list)) = cache.as_ref()
        && path == &module
    {
        return list.clone();
    }
    let script = r#"
import { pathToFileURL } from "node:url";
const { builtinProviders } = await import(pathToFileURL(process.argv[1]).href);
const preferred = ["openai-completions", "openai-responses", "anthropic-messages", "google-generative-ai", "mistral-conversations"];
const out = builtinProviders().map((p) => {
  const models = p.getModels?.() ?? [];
  const bases = {};
  for (const m of models) {
    if (m && m.baseUrl && m.api && !bases[m.api]) bases[m.api] = m.baseUrl;
  }
  const preferredApi = preferred.find((api) => bases[api]) ?? Object.keys(bases)[0] ?? null;
  const checkBase = (preferredApi ? bases[preferredApi] : null) ?? p.baseUrl ?? null;
  const checkApi = preferredApi ?? (p.baseUrl ? "openai-completions" : null);
  const ids = [];
  for (const m of models) {
    if ((m.type ?? "chat") !== "chat" || !m.id) continue;
    if (checkApi && m.api !== checkApi) continue;
    if (checkBase && m.baseUrl !== checkBase) continue;
    if (!ids.includes(m.id)) ids.push(m.id);
  }
  const probeModels = ids.length > 8 ? [...ids.slice(0, 4), ...ids.slice(-4)] : ids;
  return {
    id: p.id,
    name: p.name ?? null,
    apiKey: Boolean(p.auth?.apiKey),
    checkBase: checkBase ?? null,
    checkApi: checkApi ?? null,
    probeModels,
  };
});
process.stdout.write(JSON.stringify(out));
"#;
    let output = std::process::Command::new("node")
        .arg("--input-type=module")
        .arg("-e")
        .arg(script)
        .arg(&module)
        .output()
        .ok();
    let list = output
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<Vec<PiBuiltinJson>>(&o.stdout).ok())
        .unwrap_or_default();
    if let Ok(mut cache) = cache.lock() {
        *cache = Some((module, list.clone()));
    }
    list
}

#[derive(Clone)]
struct PiProvider {
    id: String,
    label: String,
    check: KeyCheck,
}

fn pi_title(id: &str) -> String {
    zeron_proto::providers::account_group_label(HarnessId::Pi, id)
}

fn pi_probe(api: &str, base: &str, model: &str) -> Option<KeyProbe> {
    let (path, body) = match api {
        "openai-completions" => (
            "/chat/completions",
            serde_json::json!({
                "model": model,
                "messages": [{ "role": "user", "content": "ping" }],
                "max_tokens": 1,
                "stream": false,
            }),
        ),
        "openai-responses" => (
            "/responses",
            serde_json::json!({ "model": model, "input": "ping", "max_output_tokens": 1 }),
        ),
        "anthropic-messages" => (
            if base.ends_with("/v1") { "/messages" } else { "/v1/messages" },
            serde_json::json!({
                "model": model,
                "max_tokens": 1,
                "messages": [{ "role": "user", "content": "ping" }],
            }),
        ),
        _ => return None,
    };
    Some(KeyProbe {
        path: path.to_string(),
        body,
    })
}

fn pi_empty_check(label: &str) -> KeyCheck {
    KeyCheck {
        vendor: label.to_string(),
        base: String::new(),
        path: String::new(),
        auth: KeyAuth::Bearer,
        probes: Vec::new(),
    }
}

fn pi_api_check(api: &str, base: &str, label: &str, probe_models: &[String]) -> KeyCheck {
    let mut base = base.trim_end_matches('/').to_string();
    if base.is_empty()
        || base.contains('{')
        || !(base.starts_with("https://") || base.starts_with("http://"))
    {
        return pi_empty_check(label);
    }
    let (path, auth) = match api {
        "anthropic-messages" => (
            if base.ends_with("/v1") { "/models" } else { "/v1/models" },
            KeyAuth::Anthropic,
        ),
        "google-generative-ai" => ("/models", KeyAuth::Google),
        "mistral-conversations" => {
            if !base.ends_with("/v1") {
                base.push_str("/v1");
            }
            ("/models", KeyAuth::Bearer)
        }
        "openai-completions" | "openai-responses" => ("/models", KeyAuth::Bearer),
        _ => return pi_empty_check(label),
    };
    let probes = probe_models
        .iter()
        .filter_map(|model| pi_probe(api, &base, model))
        .collect();
    KeyCheck {
        vendor: label.to_string(),
        base,
        path: path.to_string(),
        auth,
        probes,
    }
}

/// Pi's API-key providers beyond the fixed list: its built-in catalog (read
/// from Pi's installed `pi-ai` provider definitions), then
/// `$PI_CODING_AGENT_DIR/models.json` (custom providers and overrides), then
/// any extra API-key credential in `auth.json` (never OAuth logins). Only
/// definitions and display labels leave this function — never a key, header
/// or other configured value.
fn pi_providers(agent_dir: &Path) -> Vec<PiProvider> {
    let mut map: BTreeMap<String, PiProvider> = BTreeMap::new();
    let mut non_key_builtins: BTreeSet<String> = BTreeSet::new();
    for p in pi_builtin_catalog() {
        if !p.api_key {
            non_key_builtins.insert(p.id);
            continue;
        }
        let label = p.name.unwrap_or_else(|| pi_title(&p.id));
        let base = p.check_base.unwrap_or_default();
        let api = p.check_api.unwrap_or_default();
        let check = if base.is_empty() {
            pi_empty_check(&label)
        } else {
            pi_api_check(&api, &base, &label, &p.probe_models)
        };
        map.insert(
            p.id.clone(),
            PiProvider {
                id: p.id,
                label,
                check,
            },
        );
    }
    if let Some(config) = read_json(&agent_dir.join("models.json"))
        && let Some(providers) = config.get("providers").and_then(serde_json::Value::as_object)
    {
        for (id, cfg) in providers {
            let builtin = map.get(id);
            let first_model = cfg.get("models").and_then(serde_json::Value::as_array).and_then(|m| m.first());
            let label = str_field(cfg, "name")
                .or_else(|| builtin.map(|p| p.label.clone()))
                .unwrap_or_else(|| pi_title(id));
            let base = str_field(cfg, "baseUrl")
                .or_else(|| first_model.and_then(|m| str_field(m, "baseUrl")))
                .or_else(|| builtin.map(|p| p.check.base.clone()));
            let api = str_field(cfg, "api")
                .or_else(|| first_model.and_then(|m| str_field(m, "api")))
                .unwrap_or_else(|| "openai-completions".into());
            if let Some(base) = base {
                let mut probe_models: Vec<String> = cfg
                    .get("models")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|m| str_field(m, "id"))
                    .collect();
                if probe_models.len() > 8 {
                    let tail = probe_models.split_off(probe_models.len() - 4);
                    probe_models.truncate(4);
                    probe_models.extend(tail);
                }
                map.insert(
                    id.clone(),
                    PiProvider {
                        id: id.clone(),
                        label: label.clone(),
                        check: pi_api_check(&api, &base, &label, &probe_models),
                    },
                );
            }
        }
    }
    if let Some(auth) = read_json(&agent_dir.join("auth.json"))
        && let Some(entries) = auth.as_object()
    {
        for (id, entry) in entries {
            if map.contains_key(id)
                || api_key_option(HarnessId::Pi, id).is_some()
                || non_key_builtins.contains(id)
            {
                continue;
            }
            // Only stored API-key entries are key providers. An OAuth login
            // (`openai-codex`, Claude, Copilot) is a sign-in, not a key.
            if entry.get("type").and_then(serde_json::Value::as_str) != Some("api_key") {
                continue;
            }
            let label = pi_title(id);
            map.insert(
                id.clone(),
                PiProvider {
                    id: id.clone(),
                    label: label.clone(),
                    check: pi_empty_check(&label),
                },
            );
        }
    }
    map.retain(|id, _| api_key_option(HarnessId::Pi, id).is_none());
    map.into_values().collect()
}

/// The Pi providers beyond the fixed list, for the settings snapshot.
pub(super) fn pi_api_key_providers(agent_dir: &Path) -> Vec<AgentApiKeyProvider> {
    pi_providers(agent_dir)
        .into_iter()
        .map(|p| AgentApiKeyProvider {
            harness: HarnessId::Pi,
            provider: p.id,
            label: p.label,
        })
        .collect()
}

/// One dynamic Pi provider's label and key check (a provider with no check
/// endpoint keeps its key without a network check).
fn pi_provider_check(agent_dir: &Path, provider: &str) -> Option<PiProvider> {
    pi_providers(agent_dir)
        .into_iter()
        .find(|p| p.id == provider)
}

#[cfg(test)]
mod pi_check_tests {
    use super::*;

    #[test]
    fn pi_check_derives_versioned_paths_and_skips_uncheckable_providers() {
        // Mistral's provider base lacks /v1; its models API is /v1/models.
        let mistral = pi_api_check("mistral-conversations", "https://api.mistral.ai", "Mistral", &[]);
        assert_eq!(mistral.base, "https://api.mistral.ai/v1");
        assert_eq!(mistral.path, "/models");
        assert!(mistral.probes.is_empty());

        // Fireworks' openai-completions base already carries /v1.
        let fireworks = pi_api_check(
            "openai-completions",
            "https://api.fireworks.ai/inference/v1",
            "Fireworks",
            &["m1".to_string(), "m2".to_string()],
        );
        assert_eq!(fireworks.base, "https://api.fireworks.ai/inference/v1");
        assert_eq!(fireworks.path, "/models");
        assert_eq!(fireworks.probes.len(), 2);
        assert_eq!(fireworks.probes[0].path, "/chat/completions");

        // Template bases (Cloudflare/Vertex) and unsupported APIs are listed
        // but saved without a network check.
        let template = pi_api_check(
            "openai-completions",
            "https://gateway.ai.cloudflare.com/v1/{ACCOUNT}/{GW}/compat",
            "Cloudflare",
            &[],
        );
        assert!(template.base.is_empty());
        let bedrock = pi_api_check(
            "bedrock-converse-stream",
            "https://bedrock-runtime.us-east-1.amazonaws.com",
            "Amazon Bedrock",
            &[],
        );
        assert!(bedrock.base.is_empty());
    }

    #[test]
    fn pi_builtin_catalog_derives_working_checks() {
        if zeron_harness::PiHarness::new().resolve_executable().is_err() {
            return;
        }
        let providers = pi_providers(Path::new("/nonexistent-pi-agent-dir"));
        let find = |id: &str| providers.iter().find(|p| p.id == id);
        let mistral = find("mistral").expect("mistral");
        assert_eq!(mistral.check.base, "https://api.mistral.ai/v1");
        assert_eq!(mistral.check.path, "/models");
        let fireworks = find("fireworks").expect("fireworks");
        assert_eq!(fireworks.check.base, "https://api.fireworks.ai/inference/v1");
        assert!(!fireworks.check.probes.is_empty());
        let huggingface = find("huggingface").expect("huggingface");
        assert!(!huggingface.check.probes.is_empty());
        // Template bases and special APIs are listed but not network-checked.
        assert!(find("amazon-bedrock").expect("bedrock").check.base.is_empty());
        assert!(find("cloudflare-ai-gateway").expect("cloudflare").check.base.is_empty());
        assert!(find("google-vertex").expect("vertex").check.base.is_empty());
    }
}

/// A key as zeron accepts it: one plain token of 8 to 512 characters from
/// the alphabet API keys use. Nothing a shell, Pi's `!command` / `$VAR`
/// expansion or a JSON / TOML store could read as anything but a literal.
pub(super) fn valid_key(key: &str) -> bool {
    (8..=512).contains(&key.len())
        && !key.starts_with(['!', '-'])
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:+/=~".contains(c))
}

/// A key as a list may show it: its last four characters.
pub(super) fn masked(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    format!("···{tail}")
}

/// How a key's row reads — its last four characters said exactly once:
/// named, "Work" over "OpenRouter · API key"; unnamed, "API key ···a1b2"
/// over "OpenRouter"; seeded from an environment variable (Hermes), never
/// that variable's name: "API key ···a1b2" over "OpenRouter · from
/// environment". `key`: the key, when it's a plain one (none: a command or
/// variable Pi resolves, of which nothing is shown).
pub(super) fn key_rows(
    provider: &str,
    key: Option<&str>,
    name: Option<&str>,
    from_env: bool,
) -> (String, String) {
    let unnamed = match key {
        Some(key) => format!("API key {}", masked(key)),
        None => "API key".to_string(),
    };
    match (name, from_env) {
        (_, true) => (unnamed, format!("{provider} · from environment")),
        (Some(name), false) => (name.to_string(), format!("{provider} · API key")),
        (None, false) => (unnamed, provider.to_string()),
    }
}

/// `profile` as a key's, named `name` (none: unnamed). The name, when set,
/// is also kept apart (`display_name`), so it's never mistaken for the
/// derived title.
pub(super) fn name_key_profile(
    profile: &mut SlotProfile,
    provider: &str,
    key: Option<&str>,
    name: Option<&str>,
) {
    let (title, line) = key_rows(provider, key, name, false);
    profile.email = title;
    profile.plan = Some(line);
    profile.display_name = name.map(str::to_string);
}

/// A name for a key as given, or why not: one line of at most 48
/// characters that doesn't look like a key itself. The check never looks at
/// the key: a name is renamed from other devices too, and a refusal that
/// depended on the key's contents would let a peer probe it.
pub(super) fn key_name(name: &str) -> Result<Option<String>, EngineError> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(None);
    }
    if name.chars().count() > 48 || name.chars().any(char::is_control) {
        return Err(EngineError::Other(
            "A name is one short line — 48 characters at most.".into(),
        ));
    }
    if looks_like_a_key(name) {
        return Err(EngineError::Other(
            "That looks like a key — give it a name instead.".into(),
        ));
    }
    Ok(Some(name.to_string()))
}

/// Whether any word of `text` reads as a secret: a key's own prefix
/// (`sk-`, `sk-ant-`, `sk-or-`, `xai-`, `AIza`, GitHub's `gh?_`), or a run of
/// 16 or more key characters with no space in it.
fn looks_like_a_key(text: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
        "xai-",
        "AIza",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
    ];
    text.split_whitespace().any(|word| {
        let lower = word.to_ascii_lowercase();
        PREFIXES
            .iter()
            .any(|p| word.starts_with(p) || lower.starts_with(&p.to_ascii_lowercase()))
            || word
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .any(|run| run.chars().count() >= 16)
    })
}

/// The entry's key, if it's an API-key entry in `harness`'s own shape (Pi
/// `api_key`, OpenCode `api`).
pub(super) fn key_entry_secret(harness: HarnessId, entry: &serde_json::Value) -> Option<String> {
    let kind = match harness {
        HarnessId::Pi | HarnessId::DecisionModel => "api_key",
        HarnessId::Opencode => "api",
        _ => return None,
    };
    (entry.get("type").and_then(|t| t.as_str()) == Some(kind))
        .then(|| str_field(entry, "key"))
        .flatten()
}

/// An API-key entry of Pi's / OpenCode's store as a login: keyed by a
/// digest of the key (never the key), shown by its last four characters.
/// A Pi key that is really a command or variable (`!…`, `$…`) shows none.
pub(super) fn key_detected(
    harness: HarnessId,
    store_key: &str,
    entry: &serde_json::Value,
) -> Option<Detected> {
    let key = key_entry_secret(harness, entry)?;
    let provider = zeron_proto::providers::account_group_label(harness, store_key);
    // (A Pi key that's really a command or a variable shows none of it.)
    let plain = valid_key(&key).then_some(key.as_str());
    let digest = crate::repos::hex(&Sha256::digest(key.as_bytes()))[..16].to_string();
    // Unnamed until it's given a name ([`AgentAccounts::rename_account`]).
    let mut profile = SlotProfile {
        email: String::new(),
        display_name: None,
        organization: None,
        plan: None,
        auth_kind: AgentAuthKind::ApiKey,
    };
    name_key_profile(&mut profile, &provider, plain, None);
    let mut detected = Detected::known(format!("{store_key}:key:{digest}"), profile, entry.clone())
        .keyed(store_key);
    // A key carries no name of its own: the one its slot keeps (given when
    // it was added, or since) wins over the default.
    detected.identity_known = false;
    Some(detected)
}

/// The entry `harness`'s own CLI writes for a key.
fn key_entry(harness: HarnessId, key: &str) -> serde_json::Value {
    match harness {
        HarnessId::Opencode => serde_json::json!({ "type": "api", "key": key }),
        _ => serde_json::json!({ "type": "api_key", "key": key }),
    }
}

/// A string overwritten when dropped (the key's copy on its way to stdin).
struct Zeroized(String);

impl Drop for Zeroized {
    fn drop(&mut self) {
        // SAFETY: zeros are valid UTF-8; the bytes are dropped right after.
        unsafe { self.0.as_bytes_mut().fill(0) };
    }
}

fn zeroize_on_drop(text: String) -> Zeroized {
    Zeroized(text)
}

/// Every occurrence of `key` in `text`, blanked — for the agent's own
/// words, which never name a key, but are never trusted to.
fn without(text: &str, key: &str) -> String {
    if key.is_empty() {
        return text.to_string();
    }
    text.replace(key, "[key]")
}

fn key_auth(
    request: reqwest::RequestBuilder,
    auth: KeyAuth,
    key: &str,
) -> reqwest::RequestBuilder {
    match auth {
        KeyAuth::Bearer => request.bearer_auth(key),
        KeyAuth::Anthropic => request
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01"),
        KeyAuth::Google => request.header("x-goog-api-key", key),
    }
}

/// Never the body: some providers echo what they were sent.
fn key_status_error(vendor: &str, status: reqwest::StatusCode) -> EngineError {
    EngineError::Other(match status.as_u16() {
        400 | 401 | 403 => format!("{vendor} didn't accept that key — check it and try again."),
        402 => format!("{vendor} accepted the key, but its account has no credit."),
        429 => format!("{vendor} is rate limiting right now — try the key again in a minute."),
        _ => format!("{vendor} couldn't check the key ({status}) — try again."),
    })
}

impl AgentAccounts {
    /// Add `key` for `provider` of `harness` (an `api_key_options` pair),
    /// checked with the provider first. Pi / OpenCode: written to the
    /// agent's store when that provider has no live login there (else kept
    /// beside it, to switch to), Hermes: appended to its own pool.
    pub async fn add_api_key(
        &self,
        harness: HarnessId,
        provider: &str,
        key: &str,
        name: Option<&str>,
    ) -> Result<AgentAccountsSnapshot, EngineError> {
        let added = self
            .add_api_key_unpublished(harness, provider, key, name)
            .await;
        self.published(added)
    }

    async fn add_api_key_unpublished(
        &self,
        harness: HarnessId,
        provider: &str,
        key: &str,
        name: Option<&str>,
    ) -> Result<AgentAccountsSnapshot, EngineError> {
        let key = key.trim();
        // A decision key is its provider's key. Accept the harness/model's and
        // the vendor's own obvious spellings as aliases for the group's id, so
        // a caller naming the model (`jev-latest`) lands on the provider
        // (`jev`) every layer keys the account by.
        let provider = if harness == HarnessId::DecisionModel {
            match provider.trim().to_ascii_lowercase().as_str() {
                "gemini-decision" | "gemini-decision-2" | "google" => "gemini",
                "typesafe" | "typesafe-ai" | "jev-latest" | "systemone" | "system-one" => "jev",
                _ => provider,
            }
        } else {
            provider
        };
        // The fixed vendors (proto) or, for Pi, a provider its own definitions
        // name (models.json / built-in catalog / auth.json).
        let (label, check) = if let Some(option) = api_key_option(harness, provider) {
            (
                option.label.to_string(),
                key_check(provider).ok_or_else(|| {
                    EngineError::Other("Crosspond can't check that provider's keys yet.".into())
                })?,
            )
        } else if harness == HarnessId::Pi {
            let dynamic = pi_provider_check(&self.inner.config.pi_agent_dir, provider)
                .ok_or_else(|| {
                    EngineError::Other(format!(
                        "Crosspond doesn't add {provider} keys for {}.",
                        stores::cli_name(harness)
                    ))
                })?;
            (dynamic.label, dynamic.check)
        } else {
            return Err(EngineError::Other(format!(
                "Crosspond doesn't add {provider} keys for {}.",
                stores::cli_name(harness)
            )));
        };
        if !valid_key(key) {
            return Err(EngineError::Other(format!(
                "That doesn't look like a {} API key — paste the whole key, nothing else.",
                label
            )));
        }
        let name = key_name(name.unwrap_or_default())?;
        if harness == HarnessId::Opencode && self.opencode_keeps_its_own_store() {
            return Err(EngineError::Other(
                "This OpenCode keeps its keys in its own database — add it with \
                 `opencode auth login` there."
                    .into(),
            ));
        }
        if !check.base.is_empty() {
            self.check_api_key(&check, key).await?;
        }
        match harness {
            HarnessId::DecisionModel => {
                // A decision provider's API key is kept in this device's own
                // owner-only slot, with the group and row words every other
                // API key uses. The group is the provider the key was added
                // for (`gemini`, `jev`), and the selection is that provider's.
                let digest = crate::repos::hex(&Sha256::digest(key.as_bytes()))[..16].to_string();
                let mut profile = SlotProfile {
                    email: String::new(),
                    display_name: None,
                    organization: None,
                    plan: None,
                    auth_kind: AgentAuthKind::ApiKey,
                };
                name_key_profile(&mut profile, &label, Some(key), name.as_deref());
                let mut detected = Detected::known(
                    format!("{provider}:key:{digest}"),
                    profile,
                    serde_json::json!({ "type": "api_key", "key": key }),
                )
                .keyed(provider);
                detected.identity_known = false;
                self.save_new_login(harness, &detected).await?;
                if let Some(name) = name
                    && let Some(mut slot) =
                        self.read_slot(harness, &slot_id_for(harness, &detected.account_key))
                    && slot.profile.display_name.as_deref() != Some(name.as_str())
                {
                    name_key_profile(&mut slot.profile, &label, Some(key), Some(&name));
                    self.write_slot(&slot)?;
                }
                self.set_decision_active(provider, Some(&detected.account_key))?;
                let _ops = self.inner.ops.lock().await;
                self.list_locked(false).await
            }
            HarnessId::Hermes => {
                self.add_hermes_key(provider, key, name.as_deref()).await?;
                self.store_api_key_in_vault(
                    HarnessId::Hermes,
                    provider,
                    &label,
                    key,
                    name.as_deref(),
                )?;
                let _ops = self.inner.ops.lock().await;
                self.list_locked(false).await
            }
            HarnessId::Pi | HarnessId::Opencode => {
                let entry = key_entry(harness, key);
                let mut detected = key_detected(harness, provider, &entry)
                    .ok_or_else(|| EngineError::Other("That key couldn't be stored.".into()))?;
                let group = label;
                name_key_profile(&mut detected.profile, &group, Some(key), name.as_deref());
                self.save_new_login(harness, &detected).await?;
                let _ops = self.inner.ops.lock().await;
                // (Added again under a new name: the new name.)
                if let Some(name) = name
                    && let Some(mut slot) =
                        self.read_slot(harness, &slot_id_for(harness, &detected.account_key))
                    && slot.profile.display_name.as_deref() != Some(name.as_str())
                {
                    name_key_profile(&mut slot.profile, &group, Some(key), Some(&name));
                    self.write_slot(&slot)?;
                }
                self.list_locked(false).await
            }
            _ => Err(EngineError::Other("No API keys for this agent.".into())),
        }
    }

    /// Ask the provider whether it takes `key` — the one request the key is
    /// ever sent in by zeron, over https to the provider's own host.
    async fn check_api_key(&self, check: &KeyCheck, key: &str) -> Result<(), EngineError> {
        // A decision provider's key check follows that provider's own base-url
        // override ladder (tests and proxies), the same host its decisions go
        // to: Gemini's by its auth, TypeSafe AI's by its vendor.
        let decision_base = match (check.auth, check.vendor.as_str()) {
            (KeyAuth::Google, _) => Some(zeron_harness::decision::api_base("gemini")),
            (_, "TypeSafe") => Some(zeron_harness::decision::api_base("jev")),
            _ => None,
        }
        .filter(|base| !base.is_empty());
        let base = self
            .inner
            .endpoints
            .api_key_check
            .as_deref()
            .or(decision_base.as_deref())
            .unwrap_or(&check.base)
            .trim_end_matches('/');
        let vendor = check.vendor.as_str();
        let request = self
            .inner
            .http
            .get(format!("{base}{}", check.path))
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(10));
        // (The error is reqwest's, which names the url, never a header.)
        let response = key_auth(request, check.auth, key).send().await.map_err(|_| {
            EngineError::Other(format!(
                "Couldn't reach {vendor} to check the key — try again."
            ))
        })?;
        let status = response.status();
        if matches!(status.as_u16(), 400 | 401 | 402 | 403 | 429) {
            return Err(key_status_error(vendor, status));
        }
        if check.probes.is_empty() {
            return if status.is_success() {
                Ok(())
            } else {
                Err(key_status_error(vendor, status))
            };
        }
        // A provider whose models endpoint is public (commandcode, Hugging
        // Face, NVIDIA) still needs an authenticated call to prove the key
        // itself is accepted. Try a few of the provider's own models: some
        // catalogs list retired models that answer 410 before auth.
        let mut last_status = None;
        for probe in &check.probes {
            let request = self
                .inner
                .http
                .post(format!("{base}{}", probe.path))
                .header("Accept", "application/json")
                .json(&probe.body)
                .timeout(Duration::from_secs(10));
            let response = key_auth(request, check.auth, key).send().await.map_err(|_| {
                EngineError::Other(format!(
                    "Couldn't reach {vendor} to check the key — try again."
                ))
            })?;
            let probe_status = response.status();
            if probe_status.is_success() {
                return Ok(());
            }
            if matches!(probe_status.as_u16(), 401 | 402 | 403 | 429) {
                return Err(key_status_error(vendor, probe_status));
            }
            if matches!(probe_status.as_u16(), 404 | 405) && status.is_success() {
                // The provider exposes no such probe endpoint; its models
                // check already passed with the key attached.
                return Ok(());
            }
            last_status = Some(probe_status);
        }
        Err(last_status
            .map(|s| key_status_error(vendor, s))
            .unwrap_or_else(|| key_status_error(vendor, status)))
    }

    /// `hermes auth add <provider> --type api-key`, the key written to its
    /// stdin (never argv, never its environment), in a session of its own
    /// so `getpass` has no terminal to prompt on and reads stdin instead.
    async fn add_hermes_key(
        &self,
        provider: &str,
        key: &str,
        name: Option<&str>,
    ) -> Result<(), EngineError> {
        // (Its name is no secret — checked to hold none of the key — so it
        // may ride on the command line, as Hermes takes it.)
        // (`--label=…` in one argument: a name starting with `-` is never
        // read as a flag.)
        let label = name.map(|name| format!("--label={name}"));
        let mut args = vec!["auth", "add", provider, "--type", "api-key"];
        if let Some(label) = &label {
            args.push(label);
        }
        let mut command = self.cli_command(HarnessId::Hermes, &args).await?;
        // A sign-in abandoned (the engine stopping, the wait timing out)
        // takes Hermes with it.
        command.kill_on_drop(true);
        command
            .env("HERMES_HOME", &self.inner.config.hermes_home)
            .stdin(zeron_harness::process::Stdio::piped())
            .stdout(zeron_harness::process::Stdio::piped())
            .stderr(zeron_harness::process::Stdio::piped());
        #[cfg(unix)]
        // SAFETY: `setsid` is async-signal-safe; nothing else runs between
        // fork and exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command
            .spawn()
            .map_err(|e| EngineError::Other(format!("Couldn't run hermes: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt as _;
            let line = zeroize_on_drop(format!("{key}\n"));
            let _ = stdin.write_all(line.0.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
        let output = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
            .await
            .map_err(|_| EngineError::Other("hermes didn't finish adding the key.".into()))?
            .map_err(|e| EngineError::Other(format!("hermes failed: {e}")))?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        let said = without(said.trim(), key);
        let last = said
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty() && !l.contains("GetPassWarning"))
            .unwrap_or("hermes refused the key");
        Err(EngineError::Other(crate::secret_redaction::redact_output(
            &without(last.trim(), key),
        )))
    }

    /// OpenCode 2.x: its credentials live in `opencode.db`'s `credential`
    /// table, beside the `auth.json` 1.x read (imported once, then unread).
    pub(super) fn opencode_keeps_its_own_store(&self) -> bool {
        let Some(dir) = self.inner.config.opencode_auth_file.parent() else {
            return false;
        };
        let db = dir.join("opencode.db");
        if !db.exists() {
            return false;
        }
        let Ok(conn) = rusqlite::Connection::open_with_flags(
            &db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            return false;
        };
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'credential'",
            [],
            |_| Ok(()),
        )
        .is_ok()
    }
}

impl AgentAccounts {
    /// A key's name, changed (no key asked again): kept with its slot's
    /// other details, so it shows wherever the row does. Keys alone are
    /// named (a login goes by its own address); Hermes' pool is Hermes' to
    /// label.
    pub async fn rename_account(
        &self,
        harness: HarnessId,
        account_id: &str,
        name: &str,
    ) -> Result<AgentAccountsSnapshot, EngineError> {
        let renamed = self
            .rename_account_unpublished(harness, account_id, name)
            .await;
        self.published(renamed)
    }

    async fn rename_account_unpublished(
        &self,
        harness: HarnessId,
        account_id: &str,
        name: &str,
    ) -> Result<AgentAccountsSnapshot, EngineError> {
        if account_id.len() != 16
            || !account_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(EngineError::Other("Unknown account.".into()));
        }
        if harness == HarnessId::Hermes {
            return Err(EngineError::Other(
                "Hermes names its own keys — rename one with `hermes auth`.".into(),
            ));
        }
        let _ops = self.inner.ops.lock().await;
        let mut slot = self
            .read_slot(harness, account_id)
            .filter(|slot| slot.profile.auth_kind == AgentAuthKind::ApiKey)
            .ok_or_else(|| EngineError::Other("Only an API key takes a name here.".into()))?;
        let key = key_entry_secret(harness, &slot.credentials);
        let provider = zeron_proto::providers::account_group_label(
            harness,
            slot.store_key.as_deref().unwrap_or_default(),
        );
        let name = key_name(name)?;
        let plain = key.as_deref().filter(|k| valid_key(k));
        name_key_profile(&mut slot.profile, &provider, plain, name.as_deref());
        self.write_slot(&slot)?;
        self.list_locked(false).await
    }
}
