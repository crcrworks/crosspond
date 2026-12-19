//! The one decision both engine-owned seeded files share: workflows
//! (`workflows/development.yaml`, `workflows/development.md`) and bundled
//! skills (`.agents/skills/<name>/SKILL.md`), issue #849.
//!
//! Three content hashes decide what to do with a file:
//!
//! - **H_new** — the engine's shipped body;
//! - **H_old** — the hash the file's seed marker recorded;
//! - **H_now** — the file's current body, with the seed marker/header lines
//!   removed so the marker itself never counts as an edit.
//!
//! A seeded file that is still byte-identical to what was seeded (H_now ==
//! H_old, H_old != H_new) is auto-updated in place. A seeded file that diverged
//! (H_now != H_old, H_now != H_new) is never overwritten; it is reported as
//! locally modified / update available. A file with no marker is the person's
//! and is never touched. Legacy name-only skill markers have no H_old: an
//! identical body is current (and gets the hashed marker on the next seed), a
//! diverged one is safely treated as locally modified.

use sha2::{Digest, Sha256};

/// What a seeded file's marker says about where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// No seed marker at all: the person's (or bot's) own file.
    Absent,
    /// A legacy marker (the bundled-skill name-only comment) with no body hash.
    Unhashed,
    /// A marker that recorded the body hash it was seeded from.
    Hashed(String),
}

/// What the seed walk should do with one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedDecision {
    /// No marker: leave the person's file alone.
    PersonOwned,
    /// The file's body already matches the shipped body.
    Current,
    /// Seeded, unmodified, and the shipped body has moved: auto-update in place.
    AutoUpdate,
    /// The local body diverged from what was seeded: never overwrite.
    LocallyModified,
}

/// The full comparison for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    pub decision: SeedDecision,
    pub recorded: Option<String>,
    pub local_hash: String,
    pub bundled_hash: String,
    /// The marker had no recorded hash (legacy bundled-skill marker).
    pub legacy: bool,
    /// The bundled copy looks newer than what this file came from.
    pub update_available: bool,
}

/// SHA-256, lowercase hex. One spelling for every content hash in the engine.
pub fn content_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Apply the three-way content-hash rule to one file body.
pub fn classify(recorded: Recorded, current_body: &str, bundled_body: &str) -> Classification {
    let local_hash = content_hash(current_body);
    let bundled_hash = content_hash(bundled_body);
    match recorded {
        Recorded::Absent => Classification {
            decision: SeedDecision::PersonOwned,
            recorded: None,
            local_hash,
            bundled_hash,
            legacy: false,
            update_available: false,
        },
        Recorded::Unhashed => {
            let decision = if local_hash == bundled_hash {
                SeedDecision::Current
            } else {
                SeedDecision::LocallyModified
            };
            Classification {
                decision,
                recorded: None,
                local_hash,
                bundled_hash,
                legacy: true,
                // The old body is unknown; a diverged legacy file is surfaced
                // as update available rather than guessed at.
                update_available: decision == SeedDecision::LocallyModified,
            }
        }
        Recorded::Hashed(old_hash) => {
            let decision = if local_hash == bundled_hash {
                SeedDecision::Current
            } else if local_hash == old_hash && old_hash != bundled_hash {
                SeedDecision::AutoUpdate
            } else {
                SeedDecision::LocallyModified
            };
            let update_available = match decision {
                SeedDecision::AutoUpdate => true,
                SeedDecision::LocallyModified => old_hash != bundled_hash,
                _ => false,
            };
            Classification {
                decision,
                recorded: Some(old_hash),
                local_hash,
                bundled_hash,
                legacy: false,
                update_available,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW: &str = "engine text v2\n";

    fn old_hash(old: &str) -> Recorded {
        Recorded::Hashed(content_hash(old))
    }

    #[test]
    fn the_state_matrix_is_one_decision_for_both_subsystems() {
        // Already current: leave alone.
        let current = classify(old_hash(NEW), NEW, NEW);
        assert_eq!(current.decision, SeedDecision::Current);
        assert!(!current.update_available);

        // Unmodified seeded copy whose engine moved: auto-update.
        let stale = classify(old_hash("engine text v1\n"), "engine text v1\n", NEW);
        assert_eq!(stale.decision, SeedDecision::AutoUpdate);
        assert!(stale.update_available);

        // Locally edited copy whose engine moved: never overwrite.
        let edited = classify(old_hash("engine text v1\n"), "my edited\n", NEW);
        assert_eq!(edited.decision, SeedDecision::LocallyModified);
        assert!(edited.update_available);

        // Locally edited copy whose engine has not moved: modified, no update.
        let edited_same = classify(old_hash(NEW), "my edited\n", NEW);
        assert_eq!(edited_same.decision, SeedDecision::LocallyModified);
        assert!(!edited_same.update_available);

        // No marker: the person's file.
        let own = classify(Recorded::Absent, "anything\n", NEW);
        assert_eq!(own.decision, SeedDecision::PersonOwned);

        // Legacy name-only marker: identical is current, diverged is modified.
        let legacy_current = classify(Recorded::Unhashed, NEW, NEW);
        assert_eq!(legacy_current.decision, SeedDecision::Current);
        assert!(legacy_current.legacy);
        let legacy_diverged = classify(Recorded::Unhashed, "edited\n", NEW);
        assert_eq!(legacy_diverged.decision, SeedDecision::LocallyModified);
        assert!(legacy_diverged.legacy);
        assert!(legacy_diverged.update_available);
    }
}
