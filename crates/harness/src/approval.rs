//! Approvals asked of the person. A run that is not in full access asks
//! before what its [`AccessMode`] does not cover; every driver asks the same
//! way — a yes/no question through [`crate::RunControls::request_input`] —
//! so an approval reads alike whichever agent raised it.
use zeron_proto::{
    AccessMode, InputAction, InputRequestMetadata, InputTarget, UserInputAnswer, UserInputKind,
    UserInputQuestion,
};

pub const ALLOW: &str = "Yes";
pub const DENY: &str = "No";

/// What an agent wants to do, for deciding whether its mode covers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Write, edit or delete files.
    Edit,
    /// Anything else: a shell command, network, an MCP or unknown tool.
    Other,
}

/// Whether `access` lets the agent go ahead with `action` without asking.
pub fn allowed_without_asking(access: AccessMode, action: Action) -> bool {
    match access {
        AccessMode::FullAccess => true,
        AccessMode::AutoAcceptEdits => action == Action::Edit,
        // The agent's reviewer already let through what it judged safe:
        // what reaches Crosspond is what it escalated, so it's asked.
        AccessMode::Auto | AccessMode::Supervised => false,
    }
}

/// A yes/no approval question: `header` names the kind ("Approve command"),
/// `question` says what and ends asking ("… Allow it?").
pub fn question(header: impl Into<String>, question: impl Into<String>) -> UserInputQuestion {
    let header = header.into();
    let title = match header.as_str() {
        "Approve command" => "Run this command?",
        "Approve file change" => "Make this change?",
        "Approve plan" => "Start implementing this plan?",
        "Approve access" => "Allow this access?",
        _ => "Allow this?",
    };
    UserInputQuestion {
        note: None,
        id: uuid::Uuid::new_v4().to_string(),
        header,
        question: question.into(),
        options: vec![ALLOW.into(), DENY.into()],
        multi_select: false,
        prefill: None,
        multiline: false,
        kind: UserInputKind::Approval,
        metadata: Some(InputRequestMetadata {
            requires_human: true,
            title: Some(title.into()),
            actions: vec![
                InputAction::new("allow_once", "Allow once", "approve"),
                InputAction::new("allow_always", "Always allow", "approve"),
                InputAction::new("deny", "Deny", "deny"),
            ],
            ..Default::default()
        }),
    }
}

/// Whether `answers` approve `question`. Anything but an explicit yes —
/// a no, free text, or the questions closed unanswered — is a refusal, so
/// the agent is never allowed silently.
pub fn approved(question: &UserInputQuestion, answers: &[UserInputAnswer]) -> bool {
    answers.iter().any(|a| {
        a.question_id == question.id && a.labels.iter().any(|l| l.eq_ignore_ascii_case(ALLOW))
    })
}

/// "`agent` wants to run `command`. Allow it?"
pub fn command(agent: &str, command: &str) -> UserInputQuestion {
    let command = command.trim();
    let mut q = question(
        "Approve command",
        if command.is_empty() {
            format!("{agent} wants to run a command. Allow it?")
        } else {
            format!("{agent} wants to run `{command}`. Allow it?")
        },
    );
    if let Some(m) = q.metadata.as_mut() {
        m.command = (!command.is_empty()).then(|| command.to_owned());
        m.target = Some(InputTarget::new("command", command));
    }
    q
}

/// "`agent` wants to modify a, b. Allow it?"
pub fn edit(agent: &str, paths: &[&str]) -> UserInputQuestion {
    let mut q = question(
        "Approve file change",
        if paths.is_empty() {
            format!("{agent} wants to modify files. Allow it?")
        } else {
            format!("{agent} wants to modify {}. Allow it?", paths.join(", "))
        },
    );
    if let Some(m) = q.metadata.as_mut() {
        let target = paths.join(", ");
        m.command = (!target.is_empty()).then(|| target.clone());
        m.target = Some(InputTarget::new("file", target));
    }
    q
}

/// "`agent` wants to use `tool`. Allow it?", with what it says it is for.
pub fn tool(agent: &str, tool: &str, detail: Option<&str>) -> UserInputQuestion {
    let raw_detail = detail.map(str::trim).filter(|d| !d.is_empty());
    let detail = raw_detail.map(|d| format!(" ({d})")).unwrap_or_default();
    let mut q = question(
        "Approve tool",
        format!("{agent} wants to use {tool}{detail}. Allow it?"),
    );
    if let Some(m) = q.metadata.as_mut() {
        m.target = Some(InputTarget::new("tool", tool));
        m.command = Some(tool.into());
        if let Some(d) = raw_detail {
            m.reason = Some(d.into());
        }
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_cover_what_they_say() {
        use AccessMode::*;
        assert!(allowed_without_asking(FullAccess, Action::Other));
        assert!(allowed_without_asking(AutoAcceptEdits, Action::Edit));
        assert!(!allowed_without_asking(AutoAcceptEdits, Action::Other));
        assert!(!allowed_without_asking(Supervised, Action::Edit));
    }

    #[test]
    fn only_an_explicit_yes_approves() {
        let q = command("Muse", "cargo test");
        assert_eq!(q.question, "Muse wants to run `cargo test`. Allow it?");
        let answer = |labels: &[&str]| {
            vec![UserInputAnswer {
                question_id: q.id.clone(),
                labels: labels.iter().map(|l| l.to_string()).collect(),
            }]
        };
        assert!(approved(&q, &answer(&["Yes"])));
        assert!(!approved(&q, &answer(&["No"])));
        assert!(!approved(&q, &answer(&["sure, go ahead"])));
        assert!(!approved(&q, &[]));
    }
}
