//! A snapshot's raw answer, read into [`zeron_proto::browser::Snapshot`]
//! (issue #472).
//!
//! The page's script (`script::SNAPSHOT`) answers JSON; this is the only place
//! that trusts it, and it trusts nothing: every field is bounded to
//! [`MAX_TEXT`], the node count to [`MAX_NODES`], and a node whose ref, role or
//! name is not the shape the script makes is dropped rather than passed on.
//! This is what keeps a page from spending a model's context on its own
//! behalf, and from naming a ref the host never made.

use serde::Deserialize;
use zeron_proto::browser::{MAX_NODES, MAX_TEXT, Node, Snapshot};

/// One node as the page's script writes it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RawNode {
    /// `e12`.
    #[serde(rename = "ref")]
    pub reference: String,
    pub role: String,
    pub name: String,
    #[serde(default)]
    pub states: Vec<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub depth: u32,
}

/// The script's whole answer.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RawSnapshot {
    pub nodes: Vec<RawNode>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub generation: u64,
}

/// The refs the script makes: `e` and a number, nothing else.
fn is_ref(reference: &str) -> bool {
    let Some(number) = reference.strip_prefix('e') else {
        return false;
    };
    !number.is_empty() && number.len() <= 9 && number.bytes().all(|b| b.is_ascii_digit())
}

/// The states a node may carry: the ones the script reads, and no invented one.
const STATES: &[&str] = &["checked", "expanded", "selected", "disabled", "required", "password"];

fn clipped(text: &str) -> String {
    let mut out = String::new();
    for (i, ch) in text.chars().enumerate() {
        if i >= MAX_TEXT {
            out.push('…');
            break;
        }
        // (A page's own text never carries a control character into a reply.)
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    out
}

/// Read the script's answer into a snapshot of `tab`, or say why it cannot be
/// read.
pub fn parse_snapshot(tab: &str, answer: &str) -> Result<Snapshot, String> {
    let raw: RawSnapshot =
        serde_json::from_str(answer).map_err(|e| format!("the page's snapshot isn't JSON: {e}"))?;
    parse_raw(tab, raw)
}

/// [`parse_snapshot`] for an answer already parsed (the host's tests).
pub fn parse_raw(tab: &str, raw: RawSnapshot) -> Result<Snapshot, String> {
    if raw.generation == 0 {
        return Err("the page's script isn't running (no snapshot generation)".into());
    }
    let mut nodes = Vec::with_capacity(raw.nodes.len().min(MAX_NODES));
    let mut seen = std::collections::HashSet::new();
    for node in raw.nodes {
        if nodes.len() >= MAX_NODES {
            break;
        }
        if !is_ref(&node.reference) || !seen.insert(node.reference.clone()) {
            continue;
        }
        let mut read = Node {
            reference: node.reference,
            role: clipped(&node.role).trim().to_ascii_lowercase(),
            name: clipped(&node.name),
            states: node
                .states
                .into_iter()
                .filter(|state| STATES.contains(&state.as_str()))
                .take(4)
                .collect(),
            kind: node.kind.map(|kind| clipped(&kind)),
            sensitive: node.sensitive,
            depth: node.depth.min(64),
        };
        // (The script marks what it reads; this marks what it means, and a
        // password field says so as a state too, so neither reader has to
        // pattern-match a kind.)
        read.sensitive = is_sensitive(&read);
        if read.sensitive
            && !read.states.iter().any(|state| state == "password")
            && (read.kind.as_deref() == Some("password")
                || read.name.to_ascii_lowercase().contains("password"))
        {
            read.states.push("password".to_string());
        }
        nodes.push(read);
    }
    let truncated = raw.truncated || nodes.len() >= MAX_NODES;
    Ok(Snapshot {
        tab: tab.to_owned(),
        generation: raw.generation,
        page_generation: raw.generation,
        url: clipped(&raw.url),
        title: raw.title.map(|title| clipped(&title)),
        nodes,
        truncated,
    })
}

/// Whether a node is a person's to touch: a password, a payment, a one-time
/// code or a confirmation. The snapshot marks it; this is the check a `fill`
/// or `click` makes before it acts, so the mark cannot be lost on the way.
pub fn is_sensitive(node: &Node) -> bool {
    if node.sensitive
        || node.states.iter().any(|state| state == "password")
        || node
            .kind
            .as_deref()
            .is_some_and(|kind| matches!(kind, "password" | "credit-card" | "cc-number" | "cc-csc" | "one-time-code"))
    {
        return true;
    }
    let hint = format!("{} {}", node.role, node.name).to_ascii_lowercase();
    [
        "password",
        "passcode",
        "one-time",
        "one time",
        "verification code",
        "security code",
        "2fa",
        "otp",
        "credit card",
        "card number",
        "cvc",
        "cvv",
        "pay ",
        "place order",
        "confirm payment",
        "delete forever",
    ]
    .iter()
    .any(|needle| hint.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(nodes: &str, truncated: bool) -> String {
        format!(
            r#"{{"nodes":[{nodes}],"truncated":{truncated},"url":"https://example.com/","title":"Example","generation":3}}"#
        )
    }

    #[test]
    fn a_snapshot_reads_into_nodes_with_their_refs() {
        let raw = answer(
            r#"{"ref":"e1","role":"textbox","name":"Search","kind":"search","depth":1},
               {"ref":"e2","role":"button","name":"Go","states":["disabled"],"depth":1}"#,
            false,
        );
        let snapshot = parse_snapshot("tab-1", &raw).unwrap();
        assert_eq!(snapshot.generation, 3);
        assert_eq!(snapshot.title.as_deref(), Some("Example"));
        assert_eq!(snapshot.nodes.len(), 2);
        assert_eq!(snapshot.nodes[0].reference, "e1");
        assert_eq!(snapshot.nodes[1].states, vec!["disabled".to_string()]);
        assert!(!snapshot.truncated);
    }

    #[test]
    fn a_ref_the_script_would_not_make_is_dropped() {
        let raw = answer(
            r#"{"ref":"document.querySelector('a')","role":"link","name":"x"},
               {"ref":"e1","role":"link","name":"ok"},
               {"ref":"e1","role":"link","name":"again"},
               {"ref":"E9","role":"link","name":"upper"},
               {"ref":"e99999999999","role":"link","name":"long"}"#,
            false,
        );
        let snapshot = parse_snapshot("tab-1", &raw).unwrap();
        assert_eq!(
            snapshot.nodes.iter().map(|n| n.reference.as_str()).collect::<Vec<_>>(),
            vec!["e1"]
        );
    }

    #[test]
    fn a_node_count_is_capped_and_says_so() {
        let nodes = (1..=MAX_NODES + 40)
            .map(|i| format!(r#"{{"ref":"e{i}","role":"link","name":"link {i}","depth":1}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let snapshot = parse_snapshot("tab-1", &answer(&nodes, false)).unwrap();
        assert_eq!(snapshot.nodes.len(), MAX_NODES);
        assert!(snapshot.truncated);
    }

    #[test]
    fn text_is_bounded_and_controls_go() {
        let long = "x".repeat(MAX_TEXT * 3);
        let raw = answer(&format!(r#"{{"ref":"e1","role":"link","name":"{long}"}}"#), false);
        let snapshot = parse_snapshot("tab-1", &raw).unwrap();
        assert!(snapshot.nodes[0].name.chars().count() <= MAX_TEXT + 1);
        assert!(snapshot.nodes[0].name.ends_with('…'));
        let raw = answer(r#"{"ref":"e1","role":"button","name":"a\nb\tc","states":["checked","invented"]}"#, false);
        let snapshot = parse_snapshot("tab-1", &raw).unwrap();
        assert_eq!(snapshot.nodes[0].name, "a b c");
        assert_eq!(snapshot.nodes[0].states, vec!["checked".to_string()]);
    }

    #[test]
    fn an_answer_from_no_script_is_refused() {
        assert!(parse_snapshot("tab-1", "not json").is_err());
        let raw = r#"{"nodes":[],"truncated":false,"url":"https://example.com/","generation":0}"#;
        assert!(parse_snapshot("tab-1", raw).is_err());
    }

    #[test]
    fn a_persons_field_is_marked_and_a_plain_one_is_not() {
        let raw = answer(
            r#"{"ref":"e1","role":"textbox","name":"Password","kind":"password"},
               {"ref":"e2","role":"textbox","name":"Card number","kind":"cc-number","sensitive":true},
               {"ref":"e3","role":"button","name":"Place order"},
               {"ref":"e4","role":"textbox","name":"Search"}"#,
            false,
        );
        let snapshot = parse_snapshot("tab-1", &raw).unwrap();
        let sensitive: Vec<bool> = snapshot.nodes.iter().map(is_sensitive).collect();
        assert_eq!(sensitive, vec![true, true, true, false]);
    }
}
