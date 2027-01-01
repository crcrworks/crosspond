//! Shared Bot boundary redaction with vault-known secrets (issue #1050, PR 2).
//!
//! `zeron_proto::shared_redaction` owns the pure synchronous pattern filter.
//! This wrapper adds the process-wide [`KnownSecretRegistry`] so vault values
//! are removed by exact value before the generic patterns run, and re-checks
//! the result for a secret registered or left behind during the pass. Both the
//! sender (before a message leaves the device) and the owner (before appending
//! a message) call this same filter; neither side may bypass it.

use zeron_proto::{
    SharedBoundaryInput, SharedRedactedMessage, SharedRedactionBlocked, filter_shared_message_with,
    redact_shared_text,
};

use crate::secret_redaction::KnownSecretRegistry;
use crate::shared_bots::SharedMessageDraft;

/// Synchronous shared-boundary filter backed by the engine's known-secret
/// registry. Cloning shares the same registry.
#[derive(Clone, Debug)]
pub struct SharedRedactionFilter {
    registry: KnownSecretRegistry,
    #[cfg(test)]
    fail_for_test: Option<String>,
    #[cfg(test)]
    bypass_for_test: bool,
}

impl Default for SharedRedactionFilter {
    fn default() -> Self {
        Self::global()
    }
}

impl SharedRedactionFilter {
    pub fn new(registry: KnownSecretRegistry) -> Self {
        Self {
            registry,
            #[cfg(test)]
            fail_for_test: None,
            #[cfg(test)]
            bypass_for_test: false,
        }
    }

    /// The process-wide registry that receives values registered by the local
    /// vault (and other engine secret sources).
    pub fn global() -> Self {
        Self::new(KnownSecretRegistry::global().clone())
    }

    pub fn registry(&self) -> &KnownSecretRegistry {
        &self.registry
    }

    /// Redact text at the shared boundary: known registered values first, then
    /// the shared patterns, then a second registered-value check that fails
    /// closed if any known secret is still present.
    pub fn redact_text(&self, text: &str) -> Result<String, String> {
        #[cfg(test)]
        if let Some(message) = &self.fail_for_test {
            return Err(message.clone());
        }
        #[cfg(test)]
        if self.bypass_for_test {
            return Ok(text.to_owned());
        }

        let known = self.registry.redact(text);
        let redacted = redact_shared_text(&known);
        if has_known_secret_after_markers(&self.registry, &redacted) {
            return Err("a registered secret was still present after redaction".into());
        }
        Ok(redacted)
    }

    /// Filter any shared-boundary input. A redaction error, panic, or residual
    /// secret returns [`SharedRedactionBlocked`] with the local preview.
    pub fn filter(
        &self,
        input: SharedBoundaryInput,
    ) -> Result<SharedRedactedMessage, SharedRedactionBlocked> {
        filter_shared_message_with(input, |text| self.redact_text(text))
    }

    /// Sender boundary: run before a shared message leaves this device. A
    /// blocked result must not enter the outbox or go on the wire; show the
    /// preview and notice for confirmation instead.
    pub fn filter_for_send(
        &self,
        input: SharedBoundaryInput,
    ) -> Result<SharedRedactedMessage, SharedRedactionBlocked> {
        self.filter(input)
    }

    /// Owner boundary: run immediately before appending a received message to
    /// the shared log, even if the sender already redacted it.
    pub fn filter_for_append(
        &self,
        input: SharedBoundaryInput,
    ) -> Result<SharedRedactedMessage, SharedRedactionBlocked> {
        self.filter(input)
    }

    /// Convenience for a local draft: converts the draft's kind/text/reply target
    /// into a boundary input (no tool output, attachments, images, or workspace
    /// path travel with a chat message).
    pub fn filter_draft_for_send(
        &self,
        draft: &SharedMessageDraft,
    ) -> Result<SharedRedactedMessage, SharedRedactionBlocked> {
        self.filter_for_send(boundary_input_for_draft(draft))
    }

    /// Owner-side draft variant used by `SharedBotStore::submit_message`.
    pub fn filter_draft_for_append(
        &self,
        draft: &SharedMessageDraft,
    ) -> Result<SharedRedactedMessage, SharedRedactionBlocked> {
        self.filter_for_append(boundary_input_for_draft(draft))
    }

    #[cfg(test)]
    pub(crate) fn failing_for_test(message: &str) -> Self {
        let mut filter = Self::global();
        filter.fail_for_test = Some(message.to_owned());
        filter
    }

    #[cfg(test)]
    pub(crate) fn bypassing_for_test() -> Self {
        let mut filter = Self::global();
        filter.bypass_for_test = true;
        filter
    }
}

/// Re-check for a registered secret that was registered concurrently or left
/// over after pattern redaction. Redaction markers are removed first so a
/// short registered value that happens to be a substring of `[redacted]` (or
/// another marker) does not turn already-redacted text into a failure.
fn has_known_secret_after_markers(registry: &KnownSecretRegistry, text: &str) -> bool {
    let mut scrubbed = text.to_owned();
    // These are the markers this boundary can emit.
    for marker in [
        "[redacted]",
        "[code]",
        "[private key redacted]",
        "[path]",
        "[workspace path]",
    ] {
        scrubbed = scrubbed.replace(marker, " ");
    }
    registry.redact(&scrubbed) != scrubbed
}

pub(crate) fn boundary_input_for_draft(draft: &SharedMessageDraft) -> SharedBoundaryInput {
    SharedBoundaryInput {
        kind: draft.kind,
        text: draft.text.clone(),
        reply_to: draft.reply_to.clone(),
        ..SharedBoundaryInput::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_proto::{SHARED_REDACTION_NOTICE, SharedMessageKind, SharedRedactionFailure};

    #[test]
    fn registered_vault_value_is_redacted_at_both_boundaries() {
        let registry = KnownSecretRegistry::new();
        let secret = "vault-secret-value-for-shared-boundary-test-9f3c";
        registry.register(secret);
        let filter = SharedRedactionFilter::new(registry);
        let input = SharedBoundaryInput::user(format!("my credential is {secret}."));

        for filtered in [
            filter.filter_for_send(input.clone()).unwrap(),
            filter.filter_for_append(input).unwrap(),
        ] {
            assert!(!filtered.payload.text.contains(secret));
            assert_eq!(filtered.payload.text, "my credential is [redacted].");
            assert!(filtered.redacted);
            assert!(filtered.requires_confirmation);
            assert_eq!(filtered.notice, SHARED_REDACTION_NOTICE);
        }
    }

    #[test]
    fn shared_patterns_apply_with_the_engine_filter() {
        let filter = SharedRedactionFilter::new(KnownSecretRegistry::new());
        let input = SharedBoundaryInput::bot_final(
            "OPENAI_API_KEY=sk-proj-abc123\nAuthorization: Bearer ghp_0123456789abcdefghijklmnopqrstuvwxyz",
        );
        let filtered = filter.filter(input).unwrap();
        assert!(!filtered.payload.text.contains("sk-proj-abc123"));
        assert!(!filtered.payload.text.contains("ghp_0123456789"));
        assert_eq!(filtered.payload.kind, SharedMessageKind::BotFinal);
    }

    #[test]
    fn sender_then_owner_pass_is_stable() {
        let filter = SharedRedactionFilter::new(KnownSecretRegistry::new());
        let sender = filter
            .filter_for_send(SharedBoundaryInput::user(
                "token: abc123def\nCode: WXYZ-9876\nAWS_SECRET_ACCESS_KEY=xyz",
            ))
            .unwrap();
        let owner = filter
            .filter_for_append(SharedBoundaryInput {
                kind: sender.payload.kind,
                text: sender.payload.text.clone(),
                reply_to: sender.payload.reply_to.clone(),
                ..SharedBoundaryInput::default()
            })
            .unwrap();
        assert_eq!(owner.payload.text, sender.payload.text);
        assert!(!owner.redacted);
    }

    #[test]
    fn failure_and_bypassed_residual_secret_block_with_preview() {
        let input = SharedBoundaryInput::user("my secret is password: hunter2");

        let error = SharedRedactionFilter::failing_for_test("vault redactor unavailable")
            .filter_for_send(input.clone())
            .unwrap_err();
        assert_eq!(error.preview, "my secret is password: hunter2");
        assert!(matches!(
            error.error,
            SharedRedactionFailure::RedactionFailed(_)
        ));

        let error = SharedRedactionFilter::bypassing_for_test()
            .filter_for_append(input)
            .unwrap_err();
        assert!(error.preview.contains("hunter2"));
        assert!(matches!(
            error.error,
            SharedRedactionFailure::ResidualSecret(_)
        ));
    }
}
