//! Events: an automation that fires when something outside happens.
//!
//! An event is handed to the engine as a bag of fields (`source`, `from`,
//! `subject`, `body`, …) by a webhook or another service. Every event
//! automation whose source and filters match fires — but **never twice for the
//! same event**, and never as a second execution while the first is still
//! running: an event that arrives mid-run is folded into that run's reason, so
//! the run covers both and the bot is woken once (issue #31, ADR 0017).
//!
//! Dedupe is by the event's own id when the sender gives one, and otherwise by
//! a hash of its fields: the same delivery retried (a webhook's at-least-once
//! is normal) is one event. The ids kept are the ones that fired or were
//! folded, so a later *different* event with the same words still fires.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::automation::{Automation, AutomationRun, AutomationRunStatus, Trigger};

/// One event, as it arrives and as it is remembered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    /// The sender's own id for it, when it has one. Two deliveries with the
    /// same id are one event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The intake it came in on (`mail`, `ci`), matched against the automation's
    /// `source`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The fields declarative filters read.
    #[serde(default)]
    pub fields: HashMap<String, String>,
    /// The whole event, for the run's reason (bounded).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    pub received_at: DateTime<Utc>,
}

/// How much of an event's body a run is told about: a webhook payload can be
/// megabytes, and the reason is a message.
const BODY_LIMIT: usize = 4_000;

impl Event {
    /// A stable identity for dedupe: the sender's id, or a hash of what it
    /// said. Deliberately not the arrival time — a retried delivery has a new
    /// one.
    pub fn key(&self) -> String {
        if let Some(id) = self.id.as_deref().filter(|id| !id.trim().is_empty()) {
            return format!("id:{id}");
        }
        association_hash(&self.source, &self.fields, &self.body)
    }

    /// The fields a filter may read, with the source included as one of them
    /// so a filter can match on it without a special case.
    pub(crate) fn value(&self, field: &str) -> Option<&str> {
        if field.eq_ignore_ascii_case("source") {
            return self.source.as_deref();
        }
        self.fields
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(field))
            .map(|(_, value)| value.as_str())
    }
}

/// A small deterministic digest, so an event without an id still has one
/// identity however often it is delivered.
fn association_hash(
    source: &Option<String>,
    fields: &HashMap<String, String>,
    body: &str,
) -> String {
    use std::hash::{Hash, Hasher};
    let mut pairs: Vec<(&String, &String)> = fields.iter().collect();
    pairs.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    for (key, value) in pairs {
        key.hash(&mut hasher);
        value.hash(&mut hasher);
    }
    body.hash(&mut hasher);
    format!("hash:{:016x}", hasher.finish())
}

/// Whether an automation listens for this event: its trigger is an event, its
/// source matches (when it named one), and every filter matches.
pub fn matches(row: &Automation, event: &Event) -> bool {
    let Trigger::Event { source, filters } = &row.trigger else {
        return false;
    };
    if let Some(wanted) = source.as_deref().filter(|s| !s.trim().is_empty())
        && !wanted.eq_ignore_ascii_case(event.source.as_deref().unwrap_or_default())
    {
        return false;
    }
    filters
        .iter()
        .all(|filter| filter.matches(event.value(&filter.field)))
}

/// What one intake came to, for the caller and for a log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Intake {
    /// Automations the event fired (a new run was written for it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fired: Vec<String>,
    /// Runs the event was folded into, because they were still open: the one
    /// execution covers it, and its reason says so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<String>,
    /// Runs (or automations) that stood aside — an id already seen, a paused
    /// row, the away guard.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedEvent>,
}

/// Why one automation took nothing from an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedEvent {
    pub automation_id: String,
    pub reason: String,
}

/// The reason line an event folded into a running execution adds.
pub fn folded_line(event: &Event) -> String {
    let mut line = format!("Another event arrived while this run was working ({}", event.received_at.to_rfc3339());
    if let Some(source) = event.source.as_deref() {
        line.push_str(&format!(", from {source}"));
    }
    line.push_str("); cover it in this run too.");
    let mut fields: Vec<(&String, &String)> = event.fields.iter().collect();
    fields.sort();
    for (key, value) in fields {
        line.push_str(&format!("\n{key}: {value}"));
    }
    if !event.body.trim().is_empty() {
        let body: String = event.body.chars().take(BODY_LIMIT).collect();
        line.push_str("\n\n");
        line.push_str(&body);
    }
    line
}

/// Add a folded event to an open run's reason (never re-running it).
pub fn fold_into(run: &mut AutomationRun, event: &Event) {
    let line = folded_line(event);
    if !run.reason.contains(&line) {
        run.reason.push_str("\n\n");
        run.reason.push_str(&line);
    }
}

/// The reason a new event run starts with: the event itself, as facts.
pub fn reason_for(row: &Automation, event: &Event) -> String {
    let mut lines = vec![format!("Automation: {}", row.name)];
    lines.push(format!("Trigger: {}", row.trigger.summary()));
    lines.push(format!("Received: {}", event.received_at.to_rfc3339()));
    if let Some(source) = event.source.as_deref() {
        lines.push(format!("Source: {source}"));
    }
    let mut fields: Vec<(&String, &String)> = event.fields.iter().collect();
    fields.sort();
    for (key, value) in fields {
        lines.push(format!("{key}: {value}"));
    }
    if !event.body.trim().is_empty() {
        lines.push(String::new());
        lines.push(event.body.chars().take(BODY_LIMIT).collect());
    }
    lines.push(String::new());
    lines.push(row.prompt.clone());
    lines.join("\n")
}

/// Whether a run is open enough to fold another event into.
pub fn can_fold(run: &AutomationRun) -> bool {
    run.status.is_open()
}

/// The status a folded event leaves a run in (it stays what it was).
pub fn folded_status(run: &AutomationRun) -> AutomationRunStatus {
    run.status
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_proto::automation::{EventFilter, ExecutionThread, WhenMissed};

    fn row(filters: Vec<EventFilter>, source: Option<&str>) -> Automation {
        let now = Utc::now();
        Automation {
            id: "a1".into(),
            bot_id: "ada".into(),
            name: "ci watch".into(),
            prompt: "Look at the failure and say what to do.".into(),
            chat_id: None,
            trigger: Trigger::Event {
                source: source.map(str::to_string),
                filters,
            },
            when_missed: WhenMissed::Skip,
            thread: ExecutionThread::Child,
            keep_running: false,
            model: None,
            reasoning: None,
            device_id: "d1".into(),
            paused: false,
            next_due_at: None,
            last_fired_at: None,
            last_success_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn event(id: Option<&str>, source: &str, fields: &[(&str, &str)]) -> Event {
        Event {
            id: id.map(str::to_string),
            source: Some(source.into()),
            fields: fields
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            body: "the build failed".into(),
            received_at: Utc::now(),
        }
    }

    #[test]
    fn a_filter_reads_the_fields_it_names_and_the_source() {
        let filtered = row(
            vec![EventFilter {
                field: "subject".into(),
                is: None,
                contains: Some("FAIL".into()),
            }],
            Some("ci"),
        );
        assert!(matches(&filtered, &event(None, "ci", &[("subject", "build failed")])));
        assert!(!matches(&filtered, &event(None, "ci", &[("subject", "all green")])));
        assert!(!matches(&filtered, &event(None, "mail", &[("subject", "build failed")])));
        let by_source = row(
            vec![EventFilter {
                field: "source".into(),
                is: Some("mail".into()),
                contains: None,
            }],
            None,
        );
        assert!(matches(&by_source, &event(None, "mail", &[])));
        assert!(!matches(&by_source, &event(None, "ci", &[])));
    }

    #[test]
    fn a_recurring_automation_never_matches_an_event() {
        let mut recurring = row(vec![], None);
        recurring.trigger = Trigger::Recurring {
            cron: "0 7 * * *".into(),
            timezone: "UTC".into(),
        };
        assert!(!matches(&recurring, &event(None, "ci", &[])));
    }

    #[test]
    fn an_events_identity_is_its_id_or_what_it_said() {
        let first = event(None, "ci", &[("subject", "failed")]);
        let again = event(None, "ci", &[("subject", "failed")]);
        assert_eq!(first.key(), again.key());
        let other = event(None, "ci", &[("subject", "green")]);
        assert_ne!(first.key(), other.key());
        // A retried delivery with the same sender id is one event even if the
        // arrival time differs.
        assert_eq!(
            event(Some("evt-1"), "ci", &[("subject", "failed")]).key(),
            event(Some("evt-1"), "ci", &[("subject", "green")]).key()
        );
    }

    #[test]
    fn an_event_folded_into_a_run_is_added_to_its_reason_once() {
        let now = Utc::now();
        let mut run = AutomationRun {
            id: "run-1".into(),
            automation_id: "a1".into(),
            bot_id: "ada".into(),
            chat_id: "ada-chat".into(),
            status: AutomationRunStatus::Running,
            reason: "Automation: ci watch".into(),
            due_at: None,
            created_at: now,
            started_at: Some(now),
            finished_at: None,
            thread_id: None,
            thread_chat_id: None,
            turn_id: None,
            delivered: false,
            result: None,
        };
        assert!(can_fold(&run));
        let folded = event(Some("evt-2"), "ci", &[("subject", "failed again")]);
        fold_into(&mut run, &folded);
        fold_into(&mut run, &folded);
        assert_eq!(run.reason.matches("Another event arrived").count(), 1);
        assert!(run.reason.contains("subject: failed again") || run.reason.contains("the build failed"));
        assert_eq!(folded_status(&run), AutomationRunStatus::Running);
        run.status = AutomationRunStatus::Completed;
        assert!(!can_fold(&run));
    }

    #[test]
    fn a_new_event_runs_reason_carries_the_event_and_the_goal() {
        let row = row(vec![], Some("ci"));
        let reason = reason_for(&row, &event(Some("e1"), "ci", &[("subject", "failed")]));
        assert!(reason.contains("Automation: ci watch"));
        assert!(reason.contains("subject: failed"));
        assert!(reason.contains("Look at the failure"));
        assert!(reason.trim_end().ends_with("what to do."));
    }

    #[test]
    fn a_long_body_is_cut_to_a_message() {
        let mut big = event(Some("e1"), "ci", &[]);
        big.body = "x".repeat(BODY_LIMIT * 3);
        let reason = reason_for(&row(vec![], None), &big);
        assert!(reason.len() < BODY_LIMIT * 2, "{}", reason.len());
    }
}
