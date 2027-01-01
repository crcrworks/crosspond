# Decision Model — one harness, many decision providers

- Status: implemented on branch `zeron/swift-otter-10` (design + production code; issue #1075)
- Issue: [#1075](https://github.com/crcrworks/crosspond/issues/1075)
- Supersedes the "Gemini Decision" harness/provider framing from #1031; keeps
  ADR 0091's decision-model contract as written.

## 1. Intent

Today Crosspond can judge a workflow stage with one API and one vendor: the
"Gemini Decision" harness speaks Google's Decisions API, offers exactly one
model (`gemini-decision-2`), takes exactly one key, and its Settings card, its
key modal and half its error strings say *Gemini* where the person means *the
model that judges my stages*.

That is too narrow in a way the architecture already anticipated: ADR 0091 §
Consequences says TypeSafe AI's Jev "cannot be selected as a model binding until
a harness for its typed-decision API exists; the same mechanism accepts it
without further workflow changes once such a harness is registered", and #810's
open question names Jev as the fast triage judge. So the work is:

1. Rename the surface to **Decision Model** — one harness that answers typed
   decision questions, whose *providers* are the APIs it can reach.
2. Give it a provider abstraction: a table of providers (Google Gemini, TypeSafe
   AI Jev, and later OpenAI Decisions, Cloudflare Clef, …), each with its own
   key check, model id and request/response mapping.
3. Keep every stored fact valid: existing slots, `gemini-decision-active`,
   `gemini:key:` account keys and saved `decisionModel` bindings must keep
   deciding as they do now, with no user action.
4. Keep the judged-stage contract byte-for-byte: `ModelKind::Decision`,
   `Harness::decide()`, verdict/outcome/score validation, the review ledger.

The premise in one sentence: **the workflow judge needs "some API that answers
typed questions", and everything vendor-specific about that sentence belongs to a
provider row, not to the harness, the workflow code or the Settings page.**

## 2. What exists today (the record this design is built on)

| Where | What it holds |
| --- | --- |
| `crates/harness/src/gemini_decision.rs` | `GeminiDecisionHarness`; `MODEL_ID = "gemini-decision-2"`, `DECISIONS_PATH = "/v1beta/decisions"`; `api_base()` (11 env-var overrides); `decisions_url()`; `model()`; inherent `decide(key, input, questions)` posting `{model,input,questions}` with `x-goog-api-key` and returning the response's `answers` map; `Harness::decide` delegating to it; `run()` refusing by name |
| `crates/proto/src/agent.rs` | `HarnessId::GeminiDecision` with wire slug `"gemini-decision"`, read aliases `gemini-decisions`, `gemini-decision-2`; `ModelKind::Decision` |
| `crates/proto/src/providers.rs` | `provider_name` → "Gemini Decision"; `api_key_options` → `[key("gemini", "Google Gemini")]`; `groups_by_provider` includes it; `account_group_label("gemini")` → "Google Gemini" |
| `crates/engine/src/agent_accounts/api_keys.rs` | provider aliases (`gemini-decision`, `gemini-decision-2`, `google` → `gemini`); the `GeminiDecision` arm writing a slot with account key `"{provider}:key:{digest}"` and calling `set_gemini_decision_active`; `key_check("gemini")` → `GET https://generativelanguage.googleapis.com/v1beta/models` with `KeyAuth::Google`; `check_api_key`'s Google base override |
| `crates/engine/src/agent_accounts.rs` | `gemini_decision_api_key()` (active slot, else newest), `gemini_decision_active()` / `set_gemini_decision_active()` over `agent-accounts/gemini-decision-active`; `activate`, `live_account_key`, `provider_group`, `harness_slug` arms |
| `crates/engine/src/rpc/workflows.rs` | `decision_input` / `decision_questions` / `decision_answer_{choice,noul,score}` / `decide_decision_review`: builds one `choice` question for the stage word, one `noul` + one `score` per frozen criterion, calls `harness.decide(...)`, maps answers through `record_verdict` and drives the transition; the missing-key pre-check; the review-thread detection `config.harness == HarnessId::GeminiDecision` |
| `crates/engine/src/registry.rs` | the descriptor (`name: "Gemini Decision"`, `icon: None`) and `opt_in()` |
| `crates/harness/src/{install,skills}.rs` | `GeminiDecision` arms: no CLI to install, no skills |
| `apps/zgx/src/agents.rs` | `mark("gemini-decision") → "provider-gemini"` |
| `apps/zgx/src/updates.rs`, `agent_accounts/stores.rs` | `agent_name` / `cli_name` → "Gemini Decision" |
| `apps/zgx/ui/ds/{mark,provider_card}.luau` | `mark`: `provider-gemini` in `FILES` and `MONO`; `provider_card`: `KEY_PROVIDERS.gemini = { mark = "provider-gemini", shape = "AIza…" }` |
| `apps/zgx/ui/assets/icons/provider-gemini.svg` | the Gemini glyph, authored `fill="#fff"` |
| tests | `crates/harness/src/gemini_decision.rs` unit tests, `provider_tests::gemini_decision_api_key_is_added_listed_and_returned_for_decisions`, `registry::gemini_decision_is_opt_in_…`, `harness_updates::gemini_decision_is_not_an_update_target`, `crates/engine/tests/workflows.rs` `DecisionRecorder` + `a_decision_model_judges_triage_through_typed_questions` + `a_decision_model_can_choose_bare_loopback_on_an_outcomes_gate`, `apps/zgx/ui/tests/model_picker_kinds.test.luau` |

Three facts from that table drive the whole design:

- The **wire value** `"gemini-decision"` is a stored fact in five places: slot
  directory `agent-accounts/gemini-decision/`, `harness-prefs.json`
  (`disabled` / `optedIn`), `BotBinding.harness` in bot rows and the
  device-wide prefs, `config.harness` on review-thread chat rows, and
  `ModelKind::Decision` model values `"gemini-decision/gemini-decision-2"`.
- The **provider dimension already exists** in the account layer: slots carry
  `store_key` (`provider_group`), `add_api_key` prefixes the account key with
  the provider, and the Settings card already renders per-provider groups. The
  single provider entry is a table with one row, not a missing abstraction.
- The **only place that would not survive a second API** is `decide(key, input,
  questions)`: it has no model or provider argument, so the harness cannot know
  which body/header/URL to build.

## 3. The identity decision: display renames, wire values freeze

**Decision.** The harness is renamed in Rust, in the UI and in every string a
person reads: `HarnessId::DecisionModel`, display name **Decision Model**. Its
wire slug stays `"gemini-decision"`.

The principle: *a value other software has already stored is a contract; a name
someone reads is not.* Renaming the slug would mean either rewriting five kinds
of stored row (and breaking any older build that reads them — `from_slug` on an
older engine has no `decision-model` variant, so a downgraded app would refuse
every bot binding that names it) or carrying a rewrite migration forever. Both
cost more than the honesty they buy. So:

```rust
pub enum HarnessId {
    …
    /// The typed decision model's harness: it answers `choice` / `noul` /
    /// `score` questions over a provider's Decisions-style API (Google Gemini,
    /// TypeSafe AI Jev, …) and cannot hold a conversation, so its catalog rows
    /// are [`ModelKind::Decision`]. Was `GeminiDecision` while Gemini was the
    /// only provider.
    DecisionModel,
    …
}

impl HarnessId {
    pub fn as_str(self) -> &'static str {
        // FROZEN: `"gemini-decision"` is stored in slot directories,
        // `harness-prefs.json`, `BotBinding`s and review-thread chat rows.
        // Renaming it orphans every one of them; only the display name moves.
        …
        HarnessId::DecisionModel => "gemini-decision",
    }

    pub fn from_slug(slug: &str) -> Option<HarnessId> {
        …
        match slug {
            "decision-model" | "gemini-decisions" | "gemini-decision-2" =>
                Some(HarnessId::DecisionModel),
            _ => None,
        }
    }
}
```

Read-only aliases (`decision-model`, `gemini-decisions`, `gemini-decision-2`)
mean anything written with the new words still reads, on this build; nothing is
written with them. `HarnessId::ALL` keeps its length and order, so
`cloud_credentials`, `CLOUD_HARNESSES` and every `match` over `ALL` are
untouched in shape.

Every user-facing string moves to the new name:

- `crates/proto/src/providers.rs::provider_name` → `"Decision Model"`
- `crates/engine/src/registry.rs` descriptor `name: "Decision Model"` (this is
  what the Settings → Providers card head reads, so criterion 1's surface rename
  is one string here plus the group labels in §6)
- `apps/zgx/src/updates.rs::agent_name`, `agent_accounts/stores.rs::cli_name`
- every `"Gemini Decision 2 could not …"` in `rpc/workflows.rs` and
  `crates/harness/src/*` becomes `"{provider label} ({model}) …"` — the vendor,
  because a refusal from Jev must not blame Gemini.

## 4. The provider abstraction

### 4.1 Pure table in `crates/proto/src/decision.rs` (new)

Precedent: `crates/proto/src/providers.rs` — pure data every platform reads.
The table is what the UI, the account layer and the harness all agree on, so no
layer keeps its own list. Registered with one `pub mod decision;` line in
`crates/proto/src/lib.rs` (alphabetical: after `pub mod delegation;`).

```rust
/// One API the Decision Model harness can reach.
pub struct DecisionProvider {
    /// The account group's id: the slot's `store_key` and the API key's
    /// `{provider}:key:` prefix (`"gemini"`, `"jev"`).
    pub id: &'static str,
    /// Who issues the key, as Settings says it ("Google Gemini",
    /// "TypeSafe AI Jev").
    pub label: &'static str,
    /// The key's visible shape, the Add-key field's placeholder
    /// (`"AIza…"`, `"apikey_…"`).
    pub key_shape: &'static str,
    /// The model id this provider answers under, as the catalog lists it.
    pub model: &'static str,
    /// The catalog row's label ("Gemini Decision 2", "Jev").
    pub model_label: &'static str,
    /// The row's description, in the person's words.
    pub model_description: &'static str,
}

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

pub fn decision_provider(id: &str) -> Option<&'static DecisionProvider>;
/// The provider a model id belongs to: an exact model id, a versioned Jev id
/// (`jev-1.14.0`), or a provider id — so a binding that names only `"jev"`
/// still resolves.
pub fn decision_provider_for(model: &str) -> Option<&'static DecisionProvider>;
/// The model id `DECISION_PROVIDERS` lists as the harness default
/// (`gemini-decision-2`), so a binding that names no model keeps deciding with
/// the same model it does today.
pub fn decision_default_model() -> &'static str;
```

Tests (pure, no I/O): ids are unique and lowercase; `decision_provider_for`
resolves every listed model id, every provider id, and `jev-1.16.0`;
`decision_default_model() == "gemini-decision-2"` (the frozen default from
§7.3).

### 4.2 Harness split: `crates/harness/src/decision/`

`gemini_decision.rs` becomes a directory module. The harness keeps its identity
and gains one trait with one impl per API:

```
crates/harness/src/decision/
    mod.rs      DecisionHarness (HarnessId::DecisionModel) + trait Provider
    gemini.rs   Gemini: endpoint, request mapping, response mapping, key check
    jev.rs      Jev:    endpoint, request mapping, response mapping, key check
```

```rust
/// One decision API: how to build its request from the canonical question
/// shape, how to read its answers back, and how its key is checked.
pub(crate) trait Provider: Send + Sync {
    /// The provider row this impl serves (`crates/proto`'s table).
    fn provider(&self) -> &'static zeron_proto::decision::DecisionProvider;

    /// The full endpoint URL, honouring this provider's env overrides (tests
    /// and proxies), with the default origin otherwise.
    fn url(&self) -> String;

    /// The request: (headers, body), built from the model id, the shared
    /// input and the canonical questions — the one place a vendor's field
    /// names live.
    fn request(&self, model: &str, input: &str, questions: &serde_json::Value)
        -> (Vec<(&'static str, String)>, serde_json::Value);

    /// The `answers` map from the response body, or a refusal naming this
    /// provider and never carrying the key.
    fn answers(&self, status: reqwest::StatusCode, body: &str)
        -> Result<serde_json::Value, HarnessError>;
}
```

`DecisionHarness` holds `providers: [&'static dyn Provider; 2]` (one per
`DECISION_PROVIDERS` row, in its order) and one `reqwest::Client` with today's
120 s timeout. `Provider` is `pub(crate)`: the table in `crates/proto` is the
public contract; a vendor's field names are not.

### 4.3 Which provider a call uses, without changing `Harness::decide()`

`Harness::decide(key, input, questions)` has no model argument, and criterion 4
says it stays. So the trait gains **one additive method with a default impl**,
and every existing implementor (the mock harnesses in `crates/engine/tests`)
keeps compiling untouched:

```rust
/// Answer one batch of typed decision questions with `model` (a decision
/// model's id). `decide` is this with the harness's default model, so an
/// implementor that offers only one model implements either.
async fn decide_for(
    &self,
    key: Option<&str>,
    model: Option<&str>,
    input: &str,
    questions: serde_json::Value,
) -> Result<serde_json::Value, HarnessError> {
    let _ = model;
    self.decide(key, input, questions).await
}
```

and, replacing the boolean `decision_needs_api_key()` at its call site while
keeping that method:

```rust
/// The decision providers this harness answers for — empty for a
/// conversational agent, which is how "is this a decision model?" is asked
/// from now on (no `== HarnessId::GeminiDecision` left in the engine).
fn decision_providers(&self) -> &'static [zeron_proto::decision::DecisionProvider] {
    &[]
}
```

`DecisionHarness::decide_for` resolves `model` through
`decision_provider_for(model.unwrap_or(default))`, picks that `Provider`, builds
its request and reads its answers. `DecisionHarness::decide(key, input,
questions)` is `decide_for(key, None, input, questions)` — the frozen model
stays the default, which is exactly what a `decide()` caller got before.

A model that names no provider this harness knows is refused by name
(`"jev-2-unheard-of" is not a decision model this device offers: it offers
gemini-decision-2, jev-latest`), never silently replaced — the same rule
ADR 0091 set for an unavailable binding.

### 4.4 Model catalog

`models()` / `fallback_models()` return one row per `DECISION_PROVIDERS` entry,
built from the table:

```rust
Model {
    id: provider.model.into(),        // "gemini-decision-2" | "jev-latest"
    label: provider.model_label.into(),
    description: Some(provider.model_description.into()),
    provider: None,
    kind: ModelKind::Decision,
    reasoning_levels: Vec::new(),
    options: Vec::new(),
    // Exactly one row is the default, and it is the model a binding that
    // names none already gets today: gemini-decision-2.
    default: provider.model == zeron_proto::decision::decision_default_model(),
}
```

Both rows are `ModelKind::Decision`, so both are offered by the Decision Model
picker, disabled in standard pickers, and refused as a conversation binding by
the existing `check_binding_kind` — no UI or validation change is needed for the
new row to behave.

### 4.5 Key validation, per provider

`crates/proto/src/providers.rs::api_key_options` gains the second row, which is
what makes the Add-API-key dialog offer a choice with no UI work:

```rust
HarnessId::DecisionModel => vec![
    key("gemini", "Google Gemini"),
    key("jev", "TypeSafe AI Jev"),
],
```

`crates/engine/src/agent_accounts/api_keys.rs`:

- `key_check("jev")` → `check("TypeSafe", "https://api.typesafe.ai", "/v1/models",
  KeyAuth::Bearer)`. That is the documented authenticated call (the TypeSafe
  docs' own key-check path, `GET /v1/models`), and it answers 401 for a bad key,
  so the existing refusal ("{vendor} didn't accept that key") covers both
  providers without a new code path.
- The provider-alias block in `add_api_key` grows Jev's spellings, so a caller
  naming the model or the vendor lands on the group id:
  `"typesafe" | "typesafe-ai" | "jev-latest" | "systemone" | "system-one"` → `"jev"`.
  (Gemini keeps `gemini-decision`, `gemini-decision-2`, `google` → `gemini`.)
- The `DecisionModel` arm is the existing Gemini arm with the provider taken
  from the (now resolved) `provider` variable: account key
  `format!("{provider}:key:{digest}")`, slot `store_key = provider`, and
  `set_decision_active(provider, &account_key)` (§7.2).
- `valid_key()` is already permissive enough for both shapes
  (`apikey_…` is `[A-Za-z0-9_]`), so no new rule; the per-provider error keeps
  naming whose key it wanted ("That doesn't look like a TypeSafe AI Jev API key").

### 4.6 Adding the next provider (the extensibility test)

OpenAI Decisions or Cloudflare Clef is meant to be a data row plus a file, and
this list is the acceptance test for the abstraction:

1. one `DecisionProvider` row in `crates/proto/src/decision.rs`;
2. one `Provider` impl in `crates/harness/src/decision/`, plus its line in
   `DecisionHarness::providers()`;
3. one `key_check` entry and one alias in `agent_accounts/api_keys.rs`;
4. one `KEY_PROVIDERS` entry in `apps/zgx/ui/ds/provider_card.luau` (a mark name
   or the initial-tile fallback of §6.3).

No change to `rpc/workflows.rs`, the workflow templates, the verdict ledger,
the Settings page logic or the picker.

## 5. The two providers, verified against their own documentation

Both APIs are called with one HTTPS request, answer one typed object per
question under the request's own keys, and return the same three answer shapes —
which is why one canonical question shape and one normalizer are enough.

### 5.1 Google Gemini — Decisions API (beta)

- Source: <https://ai.google.dev/gemini-api/docs/decisions> and the API reference
  <https://aistudio.google.com/api-reference/decisions/create-decision>;
  Vertex's mirror <https://docs.cloud.google.com/gemini/platform/models/capabilities/decisions>.
- Endpoint: `POST https://generativelanguage.googleapis.com/v1beta/decisions`
  (the Developer API; the existing `api_base()` override ladder and
  `decisions_url()` are kept as they are, including the
  `…/v1beta/decisions`-already-given case).
- Auth: header `x-goog-api-key: <key>` (never `?key=`, urls get logged).
- Model: `gemini-decision-2` (also `gemini-decision-1`; only `-2` is listed).
- Request: `{ "model": "gemini-decision-2", "input": <string | Content[]>,
  "questions": { "<id>": { "type", "instructions", "criteria" } } }`.
  Limits: 1–1000 questions, keys `[A-Za-z0-9_-]{1,64}`; choice criteria 2–255
  options; score criteria an array of 2–255 levels (2–10 recommended); noul
  criteria optional `{true_description, false_description}`.
- Response: `{ "answers": { … }, "usage": { total_input_tokens, … } }`; no
  top-level model. `noul` is `[0,1]` with `confidence`; `choice` has `choice`,
  `probabilities`, `confidence`; `score` has `score` (probability-weighted
  expected level, so it can fall between levels), `probabilities`, `legend`,
  `confidence`.
- Errors: `{"error": {"message": …}}`; key errors come back 400/403 with
  `API_KEY_INVALID` / `PERMISSION_DENIED`.
- Key check: `GET https://generativelanguage.googleapis.com/v1beta/models`
  (already `key_check("gemini")`).
- Change from today: none. This is the arm the harness already runs, moved into
  `gemini.rs` unchanged apart from taking its strings from the table.

### 5.2 TypeSafe AI Jev — System One

- Sources: <https://docs.typesafe.ai/api/system-one>,
  <https://docs.typesafe.ai/primitives/{choice,score,noul}>,
  <https://docs.typesafe.ai/models>, <https://docs.typesafe.ai/api/list-models>,
  and the vendor's own agent skill (`docs.typesafe.ai/.well-known/agent-skills/type-safe/skill.md`).
- Endpoint: `POST https://api.typesafe.ai/v1/systemone`. Regional alternative
  `https://api.us.typesafe.ai` (US-only processing, 1.1× price) — reachable
  through the base-url override below, not a separate provider row.
- Auth: header `Authorization: Bearer <key>`. Keys are created in the TypeSafe
  console (<https://console.typesafe.ai/keys>) and start with `apikey_`.
- Models: aliases `jev-latest` (→ `jev-1.14.0` today) and `jev-preview`
  (→ `jev-1.16.0`), plus versioned ids `jev-1.16.0`, `jev-1.14.0`, `jev-1.13.0`.
  We list **`jev-latest`** (the vendor's documented default and the SDKs'
  default) and let a binding pin a versioned id; every versioned id resolves to
  the same provider row. `GET /v1/models` lists the aliases for the account.
- Request: `{ "model": "jev-latest", "state": <string | object | array>,
  "questions": { "<id>": { "type", "instructions", "criteria" } } }`. Note the
  two differences from Gemini: the shared input field is **`state`**, and a
  noul's criteria are **`{true, false}`**. Choice criteria are the same option
  map; score criteria the same ordered string array (Jev accepts 2–10 levels —
  our 5-level rubric is inside that). Limits: 32 MiB body, ≤64 nesting levels,
  64k tokens per request / 32k per question (long context needs a
  `TypeSafe-Danger-Zone-Long-Context: true` header — not used by the workflow
  path, whose input is bounded well below 32k tokens).
- Response: `{ "model": "jev-1.14.0", "answers": { … }, "usage":
  { input_tokens, output_tokens } }`. Answer objects use the same field names as
  Gemini's — `choice`/`probabilities`/`confidence`, `score`/`probabilities`/
  `legend`/`confidence`, `noul` — with one difference: a Jev `noul` answer has
  **no `confidence`** field, and `score` is a float across the level indices
  (`0 … levels-1`) exactly as Gemini's is.
- Errors: FastAPI-style `{"detail": …}` (a string, or a list of
  `{loc,msg,type}` for a 422); 401 for a bad key, 400/413/415/422 for a bad
  request, **429 and 529 are documented as retryable**.
- Key check: `GET https://api.typesafe.ai/v1/models` with the bearer token —
  the documented account-scoped call, 401 on a bad key.
- Base-url overrides, mirroring Gemini's ladder: `ZERON_JEV_BASE_URL`,
  `ZERON_JEV_SYSTEMONE_BASE_URL`, `ZERON_DECISION_JEV_BASE_URL`,
  `TYPESAFE_BASE_URL` (the vendor's own SDK variable),
  `TYPESAFE_API_BASE_URL`; a value already ending in `/v1/systemone` is accepted,
  like `decisions_url` accepts the full path.

### 5.3 Canonical question → provider request

The canonical shape stays exactly what `decision_questions()` builds today
(Gemini's), so the workflow code and its prompts do not change; each provider
maps it. The mapping is the *only* vendor-specific knowledge on the question
side, and it lives in the provider impl:

| canonical (workflow) | Gemini body | Jev body |
| --- | --- | --- |
| shared input, top-level | `input` | `state` |
| `questions.<id>.type` | as-is (`choice`/`noul`/`score`) | as-is |
| `questions.<id>.instructions` | as-is | as-is |
| choice `criteria` (option → description) | as-is | as-is |
| noul `criteria.true_description` | as-is | `criteria.true` |
| noul `criteria.false_description` | as-is | `criteria.false` |
| score `criteria` (ordered level strings) | as-is | as-is |
| model | `gemini-decision-2` | `jev-latest` (or the pinned version) |

### 5.4 Answer normalization (shared, provider-independent)

Both providers return an `answers` map keyed exactly as the questions were, so
`decide_for` returns that map and `crates/engine/src/rpc/workflows.rs` needs no
change at all: `decision_answer_choice` / `_noul` / `_score` already accept
`choice`, `noul` (or a `pass` bool), and `score` (or `value`). The one thing to
state in the code comment: the `score` value is a position on the level indices
in both APIs, so the existing `(0.0..=4.0) → 0..100` mapping is right for
**both** only because the workflow's rubric has exactly 5 levels; a future
rubric with a different level count must normalize by `levels - 1` at the
question site, not in the harness (the harness cannot know the rubric).

Response differences that must **not** leak into the contract: Jev's top-level
`"model"` (the versioned id that answered) and `usage` are dropped with
Gemini's `usage`; the harness returns `answers` only, because `Harness::decide`'s
return value is the answers map and that is the frozen contract. Logging the
answered model at `debug` is allowed; putting it in the verdict `reason` is not
required (the reason names the binding's provider and model, §4.3).

Refusals, both providers, one shape: `HarnessError::Protocol` whose message names
the provider and the model ("TypeSafe AI Jev (jev-latest) could not be reached:
…", "… answered 401: …"), carrying the provider's own message when it has one
(`/error/message` for Gemini, `/detail` for Jev, stringified when it is the
validation list) and never the key. A missing key names the place to add it:
"… has no API key on this device — add one in Settings → Providers under
**Decision Model → TypeSafe AI Jev**".

## 6. The UI

### 6.1 Settings → Providers: the card

- Card head: **Decision Model** (from the registry descriptor's `name`, §3). Its
  one-line description stays the existing provider `note` mechanism, or, where
  the card shows none, the descriptor is enough.
- The card keeps `groups_by_provider == true`, so it renders one group per
  provider with its own account(s), its own one-in-use mark, and its own
  `Add API key` row:
  - **Google Gemini** — `account_group_label("gemini")` already says it;
  - **TypeSafe AI Jev** — a new `account_group_label` arm
    `"jev" | "typesafe" | "typesafe-ai" => "TypeSafe AI Jev"`.
- `add_key_label(option, in_group=false)` → "Add TypeSafe AI Jev API key"; inside
  the group it stays "Add API key".
- The card's mark (§6.3) is the same tile for the harness; the *groups* carry
  their provider marks in the key rows' discs and in the modal's select
  (`KEY_PROVIDERS`).

### 6.2 The Add API key modal

`apps/zgx/ui/ds/provider_card.luau` already does everything needed once the
table has two rows: the `Select` is built from `keyed()` groups (each with
`label = g.key or g.name` and `mark` from `KEY_PROVIDERS`), the key field's
placeholder comes from `KEY_PROVIDERS[id].shape`, and Save calls
`on_add_key(provider, key, name)` → `AddAgentApiKey`. So the modal's changes
are data:

```lua
local KEY_PROVIDERS: { [string]: { mark: string?, shape: string } } = {
	…
	gemini = { mark = "provider-gemini", shape = "AIza…" },
	jev = { shape = "apikey_…" },   -- no vendored brand mark: the initial tile
}
```

`mark` becomes optional, and the two places that draw it fall back to the
provider's initial tile when it is absent — `M.disc(…)` for a key row's face and
the `Select` option's glyph:

- key row disc: `Mark { name = … }` when known, else `Tile { label = <group
  name>, size = 16 }` (ds/tile, the same fallback `AgentMark` uses for an agent
  with no icon);
- modal select: `mark = if known then known.mark else nil` already passes nil;
  the option keeps its text label (the design system draws no glyph for nil),
  which is correct and needs no code.

Principle: **no invented vendor marks.** Bundling TypeSafe's logo is a licensing
decision for the person, not a design step here; the initial tile is the
established fallback (`ds/agent_mark.luau`, `Look.kind == "initial"`).

Title and copy: `ds.provider_card.key_title` ("Add API key") and
`key_body` ("{agent} uses this key for {name} models.") already read correctly
with `agent = "Decision Model"` and `name = "TypeSafe AI Jev"`.

### 6.3 The blank white square icon — root cause and fix

**Root cause (three facts that compose).**

1. `apps/zgx/ui/assets/icons/provider-gemini.svg` is authored `fill="#fff"`.
2. `apps/zgx/ui/ds/mark.luau` draws a **tiled** mark with
   `picture(name, size * 0.56, nil)` — no tint — and a **bare** mark with
   `tint = "currentColor"`. So the file's own white fill reaches the tile
   untinted.
3. The tile is white in both themes:
   `apps/zgx/ui/ds/tokens.luau` → `mark = { bg = "#ffffff", border = "#ffffffcc" }`,
   with a dark hairline (`zeron.mark.border`) as its only edge.

White glyph on white tile ⇒ a blank white square. `MONO` does not save it,
because `MONO` only affects the `bare` path. And the defect is not Gemini's
alone: all six `provider-*.svg` files are authored `fill="#fff"`, so every
provider mark is invisible wherever it is drawn tiled; the Settings → Providers
card is simply where a tiled one is most visible (the key rows and the modal
draw them `bare`/untinted-small, where the bug hides).

**Fix.** Author the mono provider marks in the ink their tile is, the convention
the other mono marks already follow: `openai-mark.svg` and `grok-mark.svg` are
`fill="#000000"`, `cursor-mark.svg` is `#26251E`, and `devin-mark.svg` is
stroke-only (`fill="none"`). None of the marks actually drawn on the white tile
is authored white. One attribute in each of the six provider files:

```
provider-gemini.svg:   fill="#fff"  →  fill="#000000"
provider-anthropic.svg, provider-openai.svg, provider-openrouter.svg,
provider-xai.svg, provider-deepseek.svg:  the same
```

Why this and not a tint at the call site: a tint would have to be a
theme-independent dark colour (the tile is white in both themes), so it could not
be `$text.primary` (near-white in the dark theme) — and the SVGs' own colour is
exactly the mechanism `MONO` already overrides for `bare`, so keeping the
"authored ink" in the file leaves one mechanism instead of two. No Lua, no token
and no theme change, so nothing that reads `$zeron.mark.bg` (updates' crescent,
mcp's registry tile, voice's whole-tile) moves.

**Guard (the correction that recurs becomes a check).** A Rust test in
`apps/zgx/src` (next to the existing asset audits in
`plugins/examples_tests.rs`) that parses `apps/zgx/ui/ds/mark.luau`'s `MONO`
table, maps each name to its file through `FILES`, skips rasters, and asserts the
root `fill` is **not** a near-white colour: `not (#fff | #ffffff | white)` —
`none` and any ink pass, which is exactly the marks that read today. Message:
"a mono mark's tile is white — an asset authored white is a blank square;
author it in ink (see provider-gemini)". It fails on today's tree and passes
after the six-attribute change, which is the evidence for this criterion.

### 6.4 The model picker

No Lua change beyond labels: the Decision Model harness's tab label comes from
the descriptor name (so the picker tab reads **Decision Model**), and its two
rows (`Gemini Decision 2`, `Jev (jev-latest)`) come from `models()`. The
fixture and test that name the old label move with it:

- `apps/zgx/ui/picker_kinds_fixture.luau`: `{ id = "gemini-decision", label =
  "Decision Model", mark = "provider-gemini" }` (wire id unchanged) and a second
  model row `{ value = "gemini-decision/jev-latest", label = "Jev (jev-latest)",
  … , kind = "decision" }`;
- `apps/zgx/ui/tests/model_picker_kinds.test.luau`: `role:tab "Decision Model"`,
  and one added assertion that the Jev row is listed and, in the standard
  picker, disabled like the Gemini one.

**Availability follows the saved keys.** The harness still declares one catalog
row per provider, but `ListModels` (and the engine's other model listings) only
offers a decision provider's row while that provider has a saved API key on this
device (`AgentAccounts::decision_api_key`): Gemini's key alone lists
`gemini-decision-2` and never `jev-latest`; adding Jev's key makes both
available; removing a provider's key drops its row. The same check reads the
per-provider selection (`decision-model-active.json`, folding
`gemini-decision-active`), so an existing install's migrated Gemini key keeps
its model listed. `crates/engine/tests/workflows.rs` proves this through the
`ListModels` RPC, and `provider_tests.rs` proves it through the key add/remove
flow.

## 7. Migration and compatibility — nothing is orphaned

Every stored thing either keeps its exact value or is read through a union that
includes the old shape. Nothing asks the person to re-add a key or re-pick a
model.

### 7.1 Slots and account keys (no migration)

- Directory: `agent-accounts/gemini-decision/` keeps its name, because
  `harness_slug(HarnessId::DecisionModel) == "gemini-decision"` (§3). Existing
  slot files are read, listed, renamed, switched and removed exactly as today.
- Account keys: an existing Gemini slot is already `gemini:key:<digest>`
  (provider-prefixed since #1031), so it needs no rewrite; Jev slots are
  `jev:key:<digest>`. `slot_id_for` hashes `"{harness_slug}:{account_key}"` =
  `"gemini-decision:gemini:key:…"`, so ids are stable too.
- `store_key`: existing slots carry `Some("gemini")`, which is the group id the
  new table uses for Gemini — the group they show in does not move.

### 7.2 The active selection file

Today: one file, `agent-accounts/gemini-decision-active`, holding the
`account_key` of the selected key (`set_gemini_decision_active`). It must become
per-provider, because "the active decision key" is now one per provider.

- New: `agent-accounts/decision-model-active.json`, an object
  `{ "gemini": "<account_key>", "jev": "<account_key>" }`, written atomically,
  owner-only, in the same private root (0700) as the slots.
- Read: `decision_active(provider)` = the JSON's entry for `provider`; for
  `gemini` only, when the entry is absent, the legacy file's contents. So an
  existing install keeps deciding with the key it selected, with no write.
- Write: `set_decision_active(provider, key)` writes the JSON (read-modify-write)
  and, on the first successful write that carries a legacy value into the JSON,
  removes the legacy file. The legacy file is never written again — and a
  downgrade is still safe, because the old code's own rule when the file is
  missing is "the newest slot", which is the same key in the ordinary case.
- `decision_api_key(provider)`: the active slot for that provider (found by
  `account_key` within the provider's slots), else that provider's newest slot;
  `None` when the provider has no key. `decision_api_key_for(model)` resolves the
  provider first (`decision_provider_for`), so a binding that names
  `jev-latest` reads the Jev key, never Gemini's.
- `gemini_decision_api_key()` is replaced by those two; every call site
  (`rpc/workflows.rs` two places, `provider_tests.rs`) moves in the same change.
  No deprecated shim: one way to ask, per the minimal-diff norm.
- `activate` / `live_account_key` / `list_locked`'s active-set insert / the
  `remove` arm all go through `(provider, key)`: `provider_group` already returns
  the slot's `store_key`, so each is a one-line change from
  `set_gemini_decision_active(Some(&slot.account_key))` to
  `set_decision_active(provider, &slot.account_key)`.

### 7.3 Saved `decisionModel` bindings

- A saved binding `{ harness: "gemini-decision", model: "gemini-decision-2" }`
  reads back as `HarnessId::DecisionModel` (frozen slug) and resolves to the
  Gemini provider (exact model id in the table). Unchanged behaviour, no write.
- A saved binding `{ harness: "gemini-decision", model: null }` resolves to the
  harness default, which the catalog still marks `default: true` on
  `gemini-decision-2` — same model as today. This is why
  `decision_default_model()` is pinned (§4.1) rather than "first row".
- New bindings may name `model: "jev-latest"` (or a pinned `jev-1.16.0`); the
  engine's `check_decision_binding` accepts it because the harness's catalog
  lists it with `ModelKind::Decision`, and the existing refusal for a model this
  device cannot run covers a typo by name.
- A binding written with the *new* words (`harness: "decision-model"`) reads
  through `from_slug`'s alias; the Settings picker writes the frozen slug.
- `harness-prefs.json` (`disabled` / `optedIn`) and `opt_in(HarnessId::DecisionModel)`
  keep the same slug, so a person who turned it on stays on.

### 7.4 "Is this a decision model?" by capability, not by id

Two engine sites branch on the harness id today: the review-thread detection
(`config.harness == HarnessId::GeminiDecision`) and the missing-key pre-check
(`resolved_harness.decision_needs_api_key()`). Both become provider-aware:

- detection: `!resolved_harness.decision_providers().is_empty()` — the review
  thread is a decision thread because its harness answers decisions, whatever
  its id;
- the pre-check resolves the provider from the binding's model and asks for
  *that* provider's key, so a Jev binding with no Jev key is refused **before a
  review chat is created** (today's behaviour, kept), naming Jev.

This is what makes #4.6's four-step recipe true: no engine file asks about a
vendor again.

### 7.5 Deliberately not migrated

- Nothing rewrites stored rows to the new words. The slug is frozen (§3) and the
  aliases only read, so a rewrite would add a migration with no benefit and a
  downgrade hazard.
- The legacy `gemini-decision-active` file is not back-filled on read. It is
  folded into the JSON on the first write (§7.2), which is enough for the file to
  disappear on any install that ever switches or adds a key, and costs nothing on
  one that does not.
- No retry/backoff for Jev's documented 429/529. A decision call that fails
  leaves the run in its stage with the refusal recorded (the existing contract),
  and the person can re-open the review; adding a retry policy is a separate
  decision with its own criteria (it would also change how a rate-limited run
  looks in the ledger).

## 8. The contract that does not move

- `ModelKind::Decision` stays the marker, and both catalog rows carry it; the
  conversation binding refusal (`check_binding_kind`) and the picker's
  `allowDecision` flag keep working unchanged for the new row.
- `Harness::decide(key, input, questions) -> Result<Value, HarnessError>` keeps
  its signature, meaning and default-model behaviour; `decide_for` is additive
  with a forwarding default (§4.3).
- `crates/engine/src/rpc/workflows.rs` keeps `decision_input`,
  `decision_questions`, `decision_answer_*`, `record_verdict` and
  `drive`/`drive_outcome` untouched: one `choice` question for the stage word
  (declared outcomes plus any bare `advance`/`loopBack` the template routes), one
  `noul` + one `score` per frozen criterion, the five-level rubric, the 0–100
  score mapping, and every refusal by name for an undeclared outcome, a
  malformed score row or a verdict from the wrong thread. The two existing
  `crates/engine/tests/workflows.rs` tests that prove this must pass unmodified
  apart from the harness display name they assert on.
- The review ledger is unchanged: a decision-judged stage still records a
  verdict from the run's decision-role thread, with `judge`, `scores` and the
  outcome route exactly as ADR 0091 describes.

## 9. Alternatives considered

| Alternative | Why not |
| --- | --- |
| A second harness (`HarnessId::Jev`) instead of a provider table | Then the Decision Model setting, the picker, the key modal and every `== HarnessId::…` check double; ADR 0091's "the model is chosen where it is used" argues for one harness with models, not a harness per vendor |
| Put the provider table in `crates/harness` only | The UI needs labels and key shapes, and the account layer needs the key-check and the group id; `crates/proto` is where a table three crates read already lives (`providers.rs`) |
| Rename the wire slug to `decision-model` and migrate stored rows | Breaks downgrade (an older `from_slug` has no such variant) for a cosmetic gain; §3 |
| Pass a `RunRequest` into `decide` so the model travels with it | `RunRequest` carries a whole conversation configuration; a decision call has none, and it would change the trait method criterion 4 says stays |
| Tint the tile at the call site instead of fixing the assets | The only tint that works on a white-in-both-themes tile is a hardcoded dark colour, which duplicates the "authored ink" mechanism `MONO` already overrides for `bare` (§6.3) |
| Vendor a TypeSafe brand mark | Licensing is the person's call; the initial tile is the design system's existing fallback (§6.2) |
| One key for both providers | The key is the provider's; the account layer already keeps keys per provider group, and a Jev key sent to Google is a 401 with someone else's billing |

## 10. How the implementation will be proven

Checks, named, so a reviewer can run each one:

1. `cargo test -p zeron-proto decision` — the table: unique ids,
   `decision_provider_for` resolves every model/provider id and `jev-1.14.0`,
   the default model is `gemini-decision-2`.
2. `cargo test -p zeron-harness decision::` — catalog lists both rows as
   `ModelKind::Decision` with exactly one default; `decide` still posts Gemini's
   `{model,input,questions}` to `/v1beta/decisions` with `x-goog-api-key`;
   `decide_for(Some("jev-latest"))` posts `{model,state,questions}` with
   `Authorization: Bearer` and the noul criteria renamed `true`/`false`, against
   a local listener; a Jev response with `noul` and no `confidence` and a
   fractional `score` normalizes; a missing key names Settings → Providers and
   the provider; an unknown model is refused by name.
3. `cargo test -p zeron-engine agent_accounts` — adding a Jev key checks
   `GET /v1/models` with the bearer header, one `GET`, 401 refused, slot is
   owner-only, account key `jev:key:<digest>`, listed under group `jev`;
   `decision_api_key("jev")` returns it and `decision_api_key("gemini")` is
   unaffected; the legacy `gemini-decision-active` file is honoured for Gemini and
   folded into `decision-model-active.json` on the first write, then removed.
4. `cargo test -p zeron-engine --test workflows` — the two existing
   decision-model tests (typed triage judging; bare `loopBack` on an
   outcomes gate) pass with the renamed harness; a third asserts a `jev-latest`
   binding resolves the Jev key and that a Jev binding with no key is refused
   before a review chat exists; and `decision_model_list_offers_only_providers_with_a_saved_key`
   proves `ListModels` hides keyless providers and follows key removal and the
   legacy selection.
5. `cargo test -p zeron-zgx` — the mono-mark guard (§6.3) passes after the six
   assets change and fails if any future mono mark is authored white.
6. `apps/zgx` Luau: `model_picker_kinds.test.luau` (tab reads Decision Model, the
   Jev row listed and disabled in a standard picker) and a provider-card
   screenshot of Settings → Providers with the Gemini tile visible.
7. UI evidence for the report: before/after captures of the Settings → Providers
   card and the Add API key modal with the provider select open, same viewport
   and theme (light and dark), because criterion 1 and criterion 5 are both
   visible-surface changes.

## 11. Out of scope for this change

- Actually bundling OpenAI Decisions or Cloudflare Clef: §4.6 is the recipe; a
  provider lands with its own verified documentation, as §5 does for the two
  here.
- A `decisionModel` **binding UI** change: the picker already offers both kinds
  (`allowDecision`), so the new row appears without new surface.
- Retries / rate-limit backoff (§7.5), per-provider usage or cost metering, and
  Cloud vault support for decision keys (Cloud's `cloud_credentials` has no
  decision row today and this change does not add one).
- Any change to workflow templates, the verdict ledger, or the `development`
  procedure.

## 12. Risks

- **A Jev rubric mismatch**: Jev caps a score at 10 levels and our rubric has 5,
  so today's mapping is right — but a future rubric must be normalized where the
  rubric is built (§5.4). The comment goes there, not in the harness.
- **`legend`/`probabilities` key types**: both APIs key probabilities by level
  *string*; the probe source (jevwiki) mentions integer keys in some SDK views.
  The normalizer reads `score` only, so this cannot bite the ledger, but a
  future reader of `probabilities` must accept both.
- **Alias drift**: `jev-latest` moves when TypeSafe ships. A binding that needs
  stable numbers should pin `jev-1.16.0`; the spec's default is the alias because
  that is the vendor's documented default, and the UI label says so
  (`Jev (jev-latest)`).
- **The frozen slug** is a load-bearing oddity: `HarnessId::DecisionModel` writes
  `"gemini-decision"`. It is documented at the `as_str` arm and in §3 so the next
  reader does not "fix" it.
