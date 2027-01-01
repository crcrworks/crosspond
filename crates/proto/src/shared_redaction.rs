//! Shared Bot boundary redaction (PR 2 of issue #1050).
//!
//! Every shared message crosses the boundary twice: once on the sender before
//! it leaves the device, and once on the owner before it is appended to the
//! shared log. This module holds the pure, synchronous filter used at both
//! points. It builds on [`crate::redact`]'s generic output redaction and adds
//! the shared-boundary rules:
//!
//! - only user text and a bot's final answer pass; tool calls/outputs, command
//!   outputs, attachments, images, and the workspace path are dropped;
//! - API keys, private keys, authorization headers, and `.env` assignments are
//!   redacted;
//! - local home-directory paths are removed;
//! - a failed redaction pass, or secret-shaped content that remains afterwards,
//!   blocks the message with a local preview instead of letting it through;
//! - every allowed message carries the notice that redaction is not a complete
//!   guarantee and still asks for confirmation before sharing.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde::{Deserialize, Serialize};

use crate::redact::{redact_command_output, strip_ansi};
use crate::shared_bot::SharedMessageKind;

/// Shown with the pre-send confirmation. Redaction reduces risk; it does not
/// prove that a message has no sensitive content.
pub const SHARED_REDACTION_NOTICE: &str = "Redaction removes known secrets and secret patterns, but it cannot guarantee that nothing sensitive is shared. Review this message before sharing.";

/// Placeholder left where the local workspace path was removed.
pub const WORKSPACE_PATH_REDACTED: &str = "[workspace path]";
/// Placeholder left where another local absolute/home path was removed.
pub const LOCAL_PATH_REDACTED: &str = "[path]";

/// What a shared message carries after crossing the boundary. Only the kind
/// and shareable text survive; non-shareable fields are never part of this
/// wire value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMessagePayload {
    #[serde(default)]
    pub kind: SharedMessageKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
}

/// The boundary input. Anything not allowed to be shared lives in the fields
/// below and is discarded by [`filter_shared_message`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedBoundaryInput {
    pub kind: SharedMessageKind,
    pub text: String,
    pub reply_to: Option<String>,
    pub tool_calls: Vec<String>,
    pub tool_outputs: Vec<String>,
    pub command_outputs: Vec<String>,
    pub attachments: Vec<String>,
    pub images: Vec<String>,
    pub workspace_path: Option<String>,
}

impl SharedBoundaryInput {
    /// A person's message at the shared boundary.
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            kind: SharedMessageKind::User,
            text: text.into(),
            ..Self::default()
        }
    }

    /// A local bot's final answer at the shared boundary.
    pub fn bot_final(text: impl Into<String>) -> Self {
        Self {
            kind: SharedMessageKind::BotFinal,
            text: text.into(),
            ..Self::default()
        }
    }
}

/// A redacted message that may be shown for pre-send confirmation and then
/// shared. `requires_confirmation` is true by default; callers must not send
/// without the person's confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedRedactedMessage {
    pub payload: SharedMessagePayload,
    /// Whether this pass changed the text (secret redaction or path removal).
    pub redacted: bool,
    /// Pre-send confirmation remains required (default: true).
    pub requires_confirmation: bool,
    /// The non-guarantee notice shown beside the confirmation.
    pub notice: &'static str,
}

impl SharedRedactedMessage {
    /// The redacted text shown to the person before they confirm.
    pub fn preview(&self) -> &str {
        &self.payload.text
    }
}

/// Why the boundary refused to share a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedRedactionFailure {
    /// The redaction pass itself returned an error or panicked.
    RedactionFailed(String),
    /// The pass completed, but secret-shaped content remained afterwards.
    ResidualSecret(String),
}

impl fmt::Display for SharedRedactionFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RedactionFailed(message) => write!(f, "redaction failed: {message}"),
            Self::ResidualSecret(message) => {
                write!(f, "secret remained after redaction: {message}")
            }
        }
    }
}

/// A message blocked at the shared boundary. The caller gets the local preview
/// plus the error so it can ask the person to inspect/edit before retrying;
/// no outbox/shared-log state may advance for this attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedRedactionBlocked {
    /// Local preview of what was going to be shared (or what survived a
    /// failing redaction pass). It stays on the local device.
    pub preview: String,
    pub error: SharedRedactionFailure,
    pub notice: &'static str,
}

impl fmt::Display for SharedRedactionBlocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl std::error::Error for SharedRedactionBlocked {}

fn blocked(preview: String, error: SharedRedactionFailure) -> SharedRedactionBlocked {
    SharedRedactionBlocked {
        preview,
        error,
        notice: SHARED_REDACTION_NOTICE,
    }
}

/// Run the default shared-boundary filter on `input`.
pub fn filter_shared_message(
    input: SharedBoundaryInput,
) -> Result<SharedRedactedMessage, SharedRedactionBlocked> {
    filter_shared_message_with(input, |text| Ok(redact_shared_text(text)))
}

/// Run the shared-boundary filter with a caller-supplied synchronous text
/// redaction pass. The engine uses this to run `KnownSecretRegistry` value
/// replacement before the shared patterns; tests use it to exercise failures.
///
/// The filter fails closed: a redaction error/panic, or any text that would
/// still change when the shared patterns run over it, returns
/// [`SharedRedactionBlocked`] with a local preview instead of a message.
pub fn filter_shared_message_with<F>(
    input: SharedBoundaryInput,
    redact: F,
) -> Result<SharedRedactedMessage, SharedRedactionBlocked>
where
    F: FnOnce(&str) -> Result<String, String>,
{
    let SharedBoundaryInput {
        kind,
        text,
        reply_to,
        workspace_path,
        // Tool calls, tool outputs, command outputs, attachments, and images
        // are deliberately not read: only user/final text crosses.
        tool_calls: _,
        tool_outputs: _,
        command_outputs: _,
        attachments: _,
        images: _,
    } = input;

    let original_text = text.clone();
    let candidate = strip_workspace_path(&text, workspace_path.as_deref());
    let reply_to = reply_to.map(|id| strip_workspace_path(&id, workspace_path.as_deref()));

    let redacted = match catch_unwind(AssertUnwindSafe(|| redact(&candidate))) {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => {
            return Err(blocked(
                candidate,
                SharedRedactionFailure::RedactionFailed(error),
            ));
        }
        Err(_) => {
            return Err(blocked(
                candidate,
                SharedRedactionFailure::RedactionFailed(
                    "redaction panicked before producing a result".into(),
                ),
            ));
        }
    };

    // Fail closed if the pass left anything the shared patterns would still
    // find (newly detected secret-shaped content, a private key block, an
    // authorization header, a `.env` assignment, …). This also checks that the
    // pass is idempotent, which matters because sender and owner both run it.
    if let Some(reason) = residual_shared_secret(&redacted) {
        return Err(blocked(
            redacted,
            SharedRedactionFailure::ResidualSecret(reason.into()),
        ));
    }

    let changed = redacted != original_text;
    Ok(SharedRedactedMessage {
        payload: SharedMessagePayload {
            kind,
            text: redacted,
            reply_to,
        },
        redacted: changed,
        requires_confirmation: true,
        notice: SHARED_REDACTION_NOTICE,
    })
}

/// Redact shared-boundary text with the generic output redactor plus the
/// shared-specific token and path rules.
pub fn redact_shared_text(text: &str) -> String {
    let stripped = strip_ansi(text);
    let base = redact_command_output(&stripped);
    let extra = redact_shared_extra_tokens(&base);
    redact_shared_local_paths(&extra)
}

/// Whether `text` still contains content the shared boundary would redact.
/// Returns a short reason for the refusal; `None` means clean/idempotent.
pub fn residual_shared_secret(text: &str) -> Option<&'static str> {
    if redact_shared_text(text) == text {
        None
    } else {
        Some("secret-shaped content or a local path remained after redaction")
    }
}

fn strip_workspace_path(text: &str, workspace_path: Option<&str>) -> String {
    let Some(path) = workspace_path.map(str::trim).filter(|path| path.len() > 1) else {
        return text.to_owned();
    };
    let mut forms = vec![path.to_owned()];
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.len() > 1 && trimmed != path {
        forms.push(trimmed.to_owned());
    }
    forms.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    forms.dedup();
    let mut out = text.to_owned();
    for form in forms {
        out = out.replace(&form, WORKSPACE_PATH_REDACTED);
    }
    out
}

/// Vendor/API-key prefixes added for the shared boundary. The generic
/// redactor already knows `sk-`, `ghp_`, `xoxb-`, `AKIA`, `ya29.`, and the
/// other prefixes in `redact.rs`; these cover the common keys that were still
/// bare in shared text.
const SHARED_EXTRA_SECRET_PREFIXES: &[&str] = &[
    "AIza",             // Google API key
    "ASIA",             // temporary AWS access key id
    "npm_",             // npm token
    "pypi-",            // PyPI token
    "hf_",              // Hugging Face token
    "figd_",            // Figma token
    "dop_v1_",          // DigitalOcean token
    "shpat_",           // Shopify admin token
    "SG.",              // SendGrid key
    "xapp-",            // Slack app token
    "xoxa-",            // Slack legacy token
    "xoxr-",            // Slack refresh token
    "xoxs-",            // Slack session token
    "whsec_",           // Stripe webhook secret
    "lin_api_",         // Linear API key
    "gldt-",            // GitLab deploy token
    "AGE-SECRET-KEY-1", // age secret key
    "gsk_",             // Groq key
    "r8_",              // Replicate token
    "pplx-",            // Perplexity key
];

const TOKEN_LEAD: &[char] = &['"', '\'', '(', '[', '<', '{', '`'];
const TOKEN_TRAIL: &[char] = &[
    '"', '\'', '.', ',', ';', ':', ')', ']', '}', '>', '`', '!', '?',
];

fn redact_shared_extra_tokens(text: &str) -> String {
    map_words(text, |word| {
        if word.contains("://") || crate::redact::contains_redaction_marker(word) {
            return word.to_owned();
        }
        let core_start = word.len() - word.trim_start_matches(TOKEN_LEAD).len();
        let trimmed = &word[core_start..];
        let core = trimmed.trim_end_matches(TOKEN_TRAIL);
        if core.is_empty() {
            return word.to_owned();
        }
        let secret = SHARED_EXTRA_SECRET_PREFIXES
            .iter()
            .any(|prefix| core.starts_with(prefix) && core.len() >= prefix.len() + 8);
        if !secret {
            return word.to_owned();
        }
        let end = core_start + core.len();
        format!("{}[redacted]{}", &word[..core_start], &word[end..])
    })
}

fn redact_shared_local_paths(text: &str) -> String {
    map_words(text, |word| {
        if word.contains("://") || crate::redact::contains_redaction_marker(word) {
            return word.to_owned();
        }
        let core_start = word.len() - word.trim_start_matches(TOKEN_LEAD).len();
        let trimmed = &word[core_start..];
        let core = trimmed.trim_end_matches(TOKEN_TRAIL);
        if core.is_empty() || !looks_like_local_path(core) {
            return word.to_owned();
        }
        let end = core_start + core.len();
        format!(
            "{}{}{}",
            &word[..core_start],
            LOCAL_PATH_REDACTED,
            &word[end..]
        )
    })
}

fn looks_like_local_path(core: &str) -> bool {
    core.starts_with("~/")
        || core.starts_with("/Users/")
        || core.starts_with("/home/")
        || core.starts_with("/root/")
        || core.starts_with("C:\\Users\\")
        || core.starts_with("c:\\Users\\")
        || core.starts_with("C:\\users\\")
        || core.starts_with("c:\\users\\")
}

fn map_words(text: &str, mut f: impl FnMut(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !word.is_empty() {
                out.push_str(&f(&word));
                word.clear();
            }
            out.push(c);
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push_str(&f(&word));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redacted(input: &str) -> String {
        let filtered = filter_shared_message(SharedBoundaryInput::user(input)).unwrap();
        filtered.payload.text
    }

    #[test]
    fn api_keys_private_keys_auth_headers_and_dotenv_are_redacted() {
        let google = "AIzaSyD-sharedBoundaryTest0123456789abcdef";
        let secret = "sk-proj-sharedBoundaryTest0123456789";
        let github = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
        let aws = "AKIAIOSFODNN7EXAMPLE";
        let stripe = "whsec_0123456789abcdefghij";
        for key in [google, secret, github, aws, stripe] {
            let out = redacted(&format!("the key is {key} here"));
            assert!(!out.contains(key), "{key} survived: {out}");
            assert!(out.contains("[redacted]"), "{out}");
        }

        let pem = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----\nafter";
        let out = redacted(pem);
        assert!(!out.contains("b3BlbnNzaC1rZXktdjEAAAAA"), "{out}");
        assert!(out.contains("[private key redacted]"), "{out}");
        assert!(out.contains("before") && out.contains("after"), "{out}");

        let out = redacted("Authorization: Bearer abc123def456\nnext line");
        assert!(!out.contains("abc123def456"), "{out}");
        assert!(out.contains("Authorization: Bearer [redacted]"), "{out}");
        let out = redacted("Proxy-Authorization: Basic dXNlcjpwYXNz");
        assert!(!out.contains("dXNlcjpwYXNz"), "{out}");
        let out = redacted("-H \"X-API-Key: super-secret-value\"");
        assert!(!out.contains("super-secret-value"), "{out}");

        let dotenv = "OPENAI_API_KEY=sk-abc123\nDATABASE_URL=postgres://alice:hunter2@db.example/app\nRUST_LOG=debug\n";
        let out = redacted(dotenv);
        for gone in ["sk-abc123", "hunter2", "debug"] {
            assert!(!out.contains(gone), "{gone} survived: {out}");
        }
        assert!(out.contains("OPENAI_API_KEY=[redacted]"), "{out}");

        // Benign text and public URLs survive.
        let benign =
            "Please check https://github.com/example/project and tell me why tests failed.";
        assert_eq!(redacted(benign), benign);
    }

    #[test]
    fn only_user_and_final_assistant_text_cross_the_boundary() {
        let input = SharedBoundaryInput {
            kind: SharedMessageKind::BotFinal,
            text: "The answer is 42. Built in /Users/alice/private-project/src.".into(),
            reply_to: Some("shared-message-1".into()),
            tool_calls: vec!["run_command(cat .env)".into()],
            tool_outputs: vec!["TOOL-OUTPUT-MUST-NOT-LEAVE".into()],
            command_outputs: vec!["COMMAND-OUTPUT-MUST-NOT-LEAVE".into()],
            attachments: vec!["/tmp/attachment-secret.txt".into()],
            images: vec!["data:image/png;base64,IMAGE-DATA-MUST-NOT-LEAVE".into()],
            workspace_path: Some("/Users/alice/private-project".into()),
        };
        let filtered = filter_shared_message(input).unwrap();
        assert!(filtered.redacted);
        assert_eq!(filtered.payload.kind, SharedMessageKind::BotFinal);
        assert_eq!(
            filtered.payload.reply_to.as_deref(),
            Some("shared-message-1")
        );
        assert!(filtered.payload.text.contains("The answer is 42."));
        assert!(filtered.payload.text.contains(WORKSPACE_PATH_REDACTED));
        let json = serde_json::to_string(&filtered.payload).unwrap();
        for forbidden in [
            "TOOL-OUTPUT-MUST-NOT-LEAVE",
            "COMMAND-OUTPUT-MUST-NOT-LEAVE",
            "attachment-secret",
            "IMAGE-DATA-MUST-NOT-LEAVE",
            "/Users/alice/private-project",
            "toolCalls",
            "toolOutputs",
            "commandOutputs",
            "attachments",
            "images",
            "workspacePath",
        ] {
            assert!(!json.contains(forbidden), "{forbidden} crossed: {json}");
        }
        // Even without a workspace_path field, local home paths do not cross.
        let filtered = filter_shared_message(SharedBoundaryInput::user(
            "see /Users/alice/other-project/README.md and ~/notes.txt",
        ))
        .unwrap();
        assert!(!filtered.payload.text.contains("/Users/alice"));
        assert!(!filtered.payload.text.contains("~/notes.txt"));
        assert!(filtered.payload.text.contains(LOCAL_PATH_REDACTED));
    }

    #[test]
    fn allowed_messages_require_confirmation_and_show_the_non_guarantee_notice() {
        let filtered = filter_shared_message(SharedBoundaryInput::user("plain message")).unwrap();
        assert!(!filtered.redacted);
        assert!(filtered.requires_confirmation);
        assert!(filtered.notice.contains("cannot guarantee"));
        assert_eq!(filtered.notice, SHARED_REDACTION_NOTICE);
        assert_eq!(filtered.preview(), "plain message");
    }

    #[test]
    fn redaction_is_idempotent_for_sender_then_owner() {
        let samples = [
            "token: abc123def",
            "Code: WXYZ-9876",
            r#""password": "correct horse battery staple""#,
            r#"{"access_token":"abc","expires_in":3600}"#,
            "Authorization: Bearer abc123def",
            "Authorization: Digest username=alice response=abc123 nonce=xyz",
            "AWS_SECRET_ACCESS_KEY=abc/def+ghi",
            "export GITHUB_TOKEN=gho_x",
            "password: \"unterminated secret\nvisible line",
            "Open https://auth.example/cb?code=abc&state=xyz now",
            "AIzaSyD-sharedBoundaryTest0123456789abcdef",
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----",
        ];
        for sample in samples {
            let once = redacted(sample);
            let twice = redact_shared_text(&once);
            assert_eq!(once, twice, "not idempotent for {sample:?}");
            assert!(
                residual_shared_secret(&once).is_none(),
                "redacted output flagged for {sample:?}: {once:?}"
            );
        }
    }

    #[test]
    fn redaction_failure_and_residual_secrets_block_with_a_preview() {
        let candidate = SharedBoundaryInput::user("password: hunter2");

        let error =
            filter_shared_message_with(candidate.clone(), |_| Err("redactor unavailable".into()))
                .unwrap_err();
        assert_eq!(error.preview, "password: hunter2");
        assert!(matches!(
            error.error,
            SharedRedactionFailure::RedactionFailed(_)
        ));
        assert!(error.to_string().contains("redactor unavailable"));

        let error = filter_shared_message_with(candidate.clone(), |_| {
            panic!("synthetic redactor panic");
        })
        .unwrap_err();
        assert_eq!(error.preview, "password: hunter2");
        assert!(matches!(
            error.error,
            SharedRedactionFailure::RedactionFailed(_)
        ));

        // A pass that claims success but leaves a secret behind is blocked,
        // not treated as clean.
        let error =
            filter_shared_message_with(candidate.clone(), |text| Ok(text.to_owned())).unwrap_err();
        assert!(error.preview.contains("hunter2"));
        assert!(matches!(
            error.error,
            SharedRedactionFailure::ResidualSecret(_)
        ));
    }
}
