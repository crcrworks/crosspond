//! ACP form elicitations (`elicitation/create`, `mode: "form"`): an agent
//! asking the person a structured question mid-turn. A flat schema of
//! choices, multi-selects, yes/no and text becomes questions for the input
//! bridge; [`Form::response`] turns the answers back into the elicitation's
//! `accept` / `cancel` / `decline` reply.
//!
//! Antigravity's `ask_question` names each logical question `qN` and puts its
//! optional write-in beside it as `qN_other`. The pair is one card: choosing
//! an option answers `qN` with the option's `const`, while typed text answers
//! `qN_other` — never a second "Other" page and never plain-text fallback.

use serde_json::{Map, Value, json};
use zeron_proto::{UserInputAnswer, UserInputQuestion};

enum Kind {
    Text,
    Number {
        integer: bool,
    },
    Boolean,
    /// One of `values`, shown as the matching `labels`.
    Choice {
        values: Vec<String>,
        labels: Vec<String>,
        /// A paired `<key>_other` field for a typed write-in.
        other_key: Option<String>,
    },
    /// Any of them.
    Choices {
        values: Vec<String>,
        labels: Vec<String>,
        other_key: Option<String>,
    },
}

struct Field {
    key: String,
    required: bool,
    kind: Kind,
    default: Option<Value>,
    question_id: String,
}

/// A form the input bridge can ask; [`Form::response`] turns the answers
/// into the elicitation's reply.
pub(super) struct Form {
    fields: Vec<Field>,
    pub(super) questions: Vec<UserInputQuestion>,
    /// An empty form: a plain confirmation, asked as Accept / Decline.
    confirm_id: Option<String>,
}

pub(super) fn decline() -> Value {
    json!({ "action": "decline" })
}

/// The person closed the card or went away: Antigravity reads any non-accept
/// reply as skipped, and `cancel` is the protocol's skipped/cancelled action.
pub(super) fn cancel() -> Value {
    json!({ "action": "cancel" })
}

/// `None` for anything but a flat `form` of supported fields (URL mode,
/// nested or free-form schemas).
pub(super) fn form(params: &Value) -> Option<Form> {
    match params.get("mode").and_then(Value::as_str) {
        Some("form") => {}
        // Older agents omitted `mode`; accept a form when a schema is present.
        None if params.get("requestedSchema").is_some() => {}
        Some(_) | None => return None,
    }
    let schema = params.get("requestedSchema")?;
    let properties = match schema.get("properties") {
        Some(Value::Object(properties)) => properties.clone(),
        None | Some(Value::Null) => Map::new(),
        Some(_) => return None,
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();

    if properties.is_empty() {
        let question = UserInputQuestion {
            note: None,
            id: super::new_message_id(),
            header: "Agent question".into(),
            question: if message.is_empty() {
                "The agent wants your input. Accept?".into()
            } else {
                message.to_owned()
            },
            options: vec!["Accept".into(), "Decline".into()],
            prefill: None,
            multiline: false,
            multi_select: false,
            ..Default::default()
        };
        return Some(Form {
            fields: Vec::new(),
            confirm_id: Some(question.id.clone()),
            questions: vec![question],
        });
    }

    // `<key>_other` is Antigravity's write-in companion for a choice field.
    // Fold it into that field instead of asking a second "Other" question.
    let mut companions: Vec<(String, String)> = Vec::new();
    for (key, field) in &properties {
        let Some(base) = key.strip_suffix("_other") else {
            continue;
        };
        let Some(base_field) = properties.get(base) else {
            continue;
        };
        if !is_choice(base_field) || !is_free_string(field) || !is_other_companion(field) {
            continue;
        }
        companions.push((base.to_owned(), key.clone()));
    }
    let companion_of = |base: &str| -> Option<String> {
        companions
            .iter()
            .find(|(key, _)| key == base)
            .map(|(_, other)| other.clone())
    };

    let mut keys: Vec<&String> = properties
        .keys()
        .filter(|key| !companions.iter().any(|(_, other)| *key == other))
        .collect();
    keys.sort_by(|a, b| match (question_number(a), question_number(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    });

    let mut parsed = Vec::new();
    for key in keys {
        let field = &properties[key];
        let kind = kind(field, companion_of(key))?;
        let required = required.contains(&key.as_str());
        let default = field.get("default").filter(|d| !d.is_null()).cloned();
        parsed.push((key.clone(), field, kind, required, default));
    }
    let several = parsed.len() > 1;
    let mut fields = Vec::new();
    let mut questions = Vec::new();
    for (index, (key, field, kind, required, default)) in parsed.into_iter().enumerate() {
        let title = field
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty());
        let description = field
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|d| !d.is_empty() && !is_other_description(d));
        let text = match (title, description) {
            (Some(title), Some(description)) if description != title => {
                format!("{title}\n\n{description}")
            }
            (Some(title), _) => title.to_owned(),
            (None, Some(description)) => description.to_owned(),
            (None, None) => key.clone(),
        };
        let (options, multi_select) = match &kind {
            Kind::Boolean => (vec!["Yes".into(), "No".into()], false),
            Kind::Choice { labels, .. } => (labels.clone(), false),
            Kind::Choices { labels, .. } => (labels.clone(), true),
            Kind::Text | Kind::Number { .. } => (Vec::new(), false),
        };
        let question = UserInputQuestion {
            note: None,
            id: super::new_message_id(),
            header: if several {
                format!("Question {}", index + 1)
            } else {
                "Agent question".into()
            },
            question: text,
            options,
            prefill: match (&kind, &default) {
                (Kind::Text | Kind::Number { .. }, Some(Value::String(s))) => Some(s.clone()),
                (Kind::Number { .. }, Some(Value::Number(n))) => Some(n.to_string()),
                _ => None,
            },
            multiline: false,
            multi_select,
            ..Default::default()
        };
        fields.push(Field {
            key,
            required,
            kind,
            default,
            question_id: question.id.clone(),
        });
        questions.push(question);
    }
    Some(Form {
        fields,
        questions,
        confirm_id: None,
    })
}

fn question_number(key: &str) -> Option<u64> {
    let digits = key.strip_prefix('q')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn is_free_string(field: &Value) -> bool {
    field.get("type").and_then(Value::as_str) == Some("string")
        && field.get("enum").is_none()
        && field.get("oneOf").is_none()
        && field.get("anyOf").is_none()
}

fn is_other_description(description: &str) -> bool {
    description
        .trim_start()
        .starts_with("Optional free-form answer to:")
}

fn is_other_companion(field: &Value) -> bool {
    let title = field
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    title.eq_ignore_ascii_case("other")
        || title.is_empty()
        || field
            .get("description")
            .and_then(Value::as_str)
            .is_some_and(is_other_description)
}

fn is_choice(field: &Value) -> bool {
    matches!(
        kind(field, None),
        Some(Kind::Choice { .. } | Kind::Choices { .. })
    )
}

fn options(field: &Value) -> Option<(Vec<String>, Vec<String>)> {
    if let Some(values) = field.get("enum").and_then(Value::as_array) {
        let values: Vec<String> = values
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect::<Option<_>>()?;
        let labels = field
            .get("enumNames")
            .and_then(Value::as_array)
            .and_then(|names| {
                names
                    .iter()
                    .map(|n| n.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|names| names.len() == values.len())
            .unwrap_or_else(|| values.clone());
        return Some((values, labels));
    }
    let titled = field
        .get("oneOf")
        .or_else(|| field.get("anyOf"))
        .and_then(Value::as_array)?;
    titled
        .iter()
        .map(|option| {
            let value = option.get("const")?.as_str()?.to_owned();
            let label = option
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&value)
                .to_owned();
            Some((value, label))
        })
        .collect::<Option<Vec<_>>>()
        .map(|pairs| pairs.into_iter().unzip())
}

fn kind(field: &Value, other_key: Option<String>) -> Option<Kind> {
    Some(match field.get("type").and_then(Value::as_str)? {
        "boolean" => Kind::Boolean,
        "number" => Kind::Number { integer: false },
        "integer" => Kind::Number { integer: true },
        "string" => match options(field) {
            Some((values, labels)) if !values.is_empty() => Kind::Choice {
                values,
                labels,
                other_key,
            },
            Some(_) => return None,
            None => Kind::Text,
        },
        "array" => {
            let (values, labels) = options(field.get("items")?)?;
            if values.is_empty() {
                return None;
            }
            Kind::Choices {
                values,
                labels,
                other_key,
            }
        }
        _ => return None,
    })
}

impl Form {
    /// The elicitation reply for `answers`. No answer at all (the person
    /// closed the card) cancels; a missing required field or an unreadable
    /// value declines; optional fields left alone are omitted.
    pub(super) fn response(&self, answers: &[UserInputAnswer]) -> Value {
        let labels = |id: &str| -> Option<&[String]> {
            answers
                .iter()
                .find(|a| a.question_id == id)
                .map(|a| a.labels.as_slice())
        };
        if let Some(id) = &self.confirm_id {
            let accepted =
                labels(id).is_some_and(|l| l.iter().any(|l| l.eq_ignore_ascii_case("accept")));
            return if accepted {
                json!({ "action": "accept", "content": {} })
            } else {
                decline()
            };
        }
        if answers.is_empty() {
            return cancel();
        }
        let mut content = Map::new();
        for field in &self.fields {
            let given: Vec<&str> = labels(&field.question_id)
                .unwrap_or_default()
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect();
            if given.is_empty() {
                match default_value(&field.kind, field.default.as_ref()) {
                    Some(value) => {
                        content.insert(field.key.clone(), value);
                    }
                    None if field.required => return decline(),
                    None => {}
                }
                continue;
            }
            match &field.kind {
                Kind::Text => {
                    let text = if given.len() == 1 {
                        given[0].to_owned()
                    } else {
                        given.join("\n")
                    };
                    content.insert(field.key.clone(), Value::String(text));
                }
                Kind::Number { integer: true } => {
                    let Ok(number) = given[0].parse::<i64>() else {
                        return decline();
                    };
                    content.insert(field.key.clone(), number.into());
                }
                Kind::Number { integer: false } => {
                    let Some(number) = given[0]
                        .parse::<f64>()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                    else {
                        return decline();
                    };
                    content.insert(field.key.clone(), Value::Number(number));
                }
                Kind::Boolean => {
                    let value = if given[0].eq_ignore_ascii_case("yes")
                        || given[0].eq_ignore_ascii_case("true")
                    {
                        true
                    } else if given[0].eq_ignore_ascii_case("no")
                        || given[0].eq_ignore_ascii_case("false")
                    {
                        false
                    } else {
                        return decline();
                    };
                    content.insert(field.key.clone(), Value::Bool(value));
                }
                Kind::Choice {
                    values,
                    labels,
                    other_key,
                } => {
                    let mut selected: Option<String> = None;
                    let mut custom: Vec<&str> = Vec::new();
                    for text in &given {
                        match labels.iter().position(|l| l == text) {
                            Some(at) => selected = Some(values[at].clone()),
                            None if other_key.is_some() => custom.push(text),
                            None => return decline(),
                        }
                    }
                    if let Some(value) = selected {
                        content.insert(field.key.clone(), Value::String(value));
                    }
                    if let Some(other_key) = other_key
                        && !custom.is_empty()
                    {
                        content.insert(other_key.clone(), Value::String(custom.join("\n")));
                    }
                }
                Kind::Choices {
                    values,
                    labels,
                    other_key,
                } => {
                    let mut selected = Vec::new();
                    let mut custom: Vec<&str> = Vec::new();
                    for text in &given {
                        match labels.iter().position(|l| l == text) {
                            Some(at) => selected.push(Value::String(values[at].clone())),
                            None if other_key.is_some() => custom.push(text),
                            None => return decline(),
                        }
                    }
                    if !selected.is_empty() {
                        content.insert(field.key.clone(), Value::Array(selected));
                    }
                    if let Some(other_key) = other_key
                        && !custom.is_empty()
                    {
                        content.insert(other_key.clone(), Value::String(custom.join("\n")));
                    }
                }
            }
        }
        json!({ "action": "accept", "content": content })
    }
}

fn default_value(kind: &Kind, default: Option<&Value>) -> Option<Value> {
    let default = default?;
    match kind {
        Kind::Text => default.as_str().map(|s| Value::String(s.to_owned())),
        Kind::Number { integer: true } => default.as_i64().map(Value::from).or_else(|| {
            default
                .as_str()
                .and_then(|s| s.parse::<i64>().ok())
                .map(Value::from)
        }),
        Kind::Number { integer: false } => default
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .or_else(|| {
                default
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
            }),
        Kind::Boolean => default.as_bool().map(Value::Bool),
        Kind::Choice { values, .. } => default.as_str().and_then(|value| {
            values
                .iter()
                .any(|v| v == value)
                .then(|| Value::String(value.to_owned()))
        }),
        Kind::Choices { values, .. } => default.as_array().and_then(|items| {
            let chosen: Option<Vec<Value>> = items
                .iter()
                .map(|item| {
                    let value = item.as_str()?;
                    values
                        .iter()
                        .any(|v| v == value)
                        .then(|| Value::String(value.to_owned()))
                })
                .collect();
            chosen.map(Value::Array)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(form: &Form, labels: &[&[&str]]) -> Vec<UserInputAnswer> {
        form.questions
            .iter()
            .zip(labels)
            .map(|(q, labels)| UserInputAnswer {
                question_id: q.id.clone(),
                labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect()
    }

    #[test]
    fn antigravity_pairs_choices_with_their_other_write_in() {
        let params = json!({
            "mode": "form",
            "message": "The agent has 2 questions.",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q10": {"type": "string", "title": "Later?",
                        "oneOf": [{"const": "10", "title": "Yes"}]},
                    "q2": {"type": "array", "title": "Which drinks?",
                        "items": {"anyOf": [
                            {"const": "1", "title": "Tea"},
                            {"const": "2", "title": "Coffee"}
                        ]}},
                    "q2_other": {"type": "string", "title": "Other",
                        "description": "Optional free-form answer to: Which drinks?"},
                    "q1": {"type": "string", "title": "Research first?",
                        "oneOf": [
                            {"const": "1", "title": "(Recommended) Skip research"},
                            {"const": "2", "title": "Run research"}
                        ]},
                    "q1_other": {"type": "string", "title": "Other",
                        "description": "Optional free-form answer to: Research first?"}
                }
            }
        });
        let form = form(&params).expect("supported form");
        assert_eq!(form.questions.len(), 3);
        assert_eq!(form.questions[0].question, "Research first?");
        assert_eq!(
            form.questions[0].options,
            ["(Recommended) Skip research", "Run research"]
        );
        assert!(!form.questions[0].multi_select);
        assert_eq!(form.questions[1].question, "Which drinks?");
        assert!(form.questions[1].multi_select);
        assert_eq!(form.questions[2].question, "Later?");

        let chosen = vec![
            UserInputAnswer {
                question_id: form.questions[0].id.clone(),
                labels: vec!["Run research".into()],
            },
            UserInputAnswer {
                question_id: form.questions[1].id.clone(),
                labels: vec!["Tea".into(), "Coffee".into(), "Oolong".into()],
            },
            UserInputAnswer {
                question_id: form.questions[2].id.clone(),
                labels: vec!["Yes".into()],
            },
        ];
        assert_eq!(
            form.response(&chosen),
            json!({"action": "accept", "content": {
                "q1": "2", "q2": ["1", "2"], "q2_other": "Oolong", "q10": "10"
            }})
        );
        // A write-in only answers `_other`; the choice field stays omitted.
        let custom_only = vec![
            UserInputAnswer {
                question_id: form.questions[0].id.clone(),
                labels: vec!["Do neither".into()],
            },
            UserInputAnswer {
                question_id: form.questions[1].id.clone(),
                labels: vec!["Water".into()],
            },
            UserInputAnswer {
                question_id: form.questions[2].id.clone(),
                labels: vec![],
            },
        ];
        assert_eq!(
            form.response(&custom_only),
            json!({"action": "accept", "content": {
                "q1_other": "Do neither", "q2_other": "Water"
            }})
        );
        // Unanswered optional questions are omitted, never forced.
        assert_eq!(
            form.response(&answer(&form, &[&[], &[], &[]])),
            json!({"action": "accept", "content": {}})
        );
        // No answer at all is a cancel (a skipped card).
        assert_eq!(form.response(&[]), cancel());
    }

    #[test]
    fn flat_forms_round_trip_typed_content() {
        let params = json!({
            "mode": "form",
            "message": "Pick a target",
            "requestedSchema": {"type": "object", "required": ["env", "count"], "properties": {
                "env": {"type": "string", "oneOf": [{"const": "prod", "title": "Production"}, {"const": "dev", "title": "Development"}]},
                "count": {"type": "integer", "title": "Replicas"},
                "force": {"type": "boolean"},
                "tags": {"type": "array", "items": {"type": "string", "enum": ["a", "b"]}},
                "note": {"type": "string", "default": "none"}
            }}
        });
        let form = form(&params).expect("supported form");
        assert_eq!(form.questions.len(), 5);
        let by_key = |key: &str| {
            form.fields
                .iter()
                .position(|f| f.key == key)
                .map(|at| form.questions[at].id.clone())
                .unwrap()
        };
        let answers = vec![
            UserInputAnswer {
                question_id: by_key("env"),
                labels: vec!["Development".into()],
            },
            UserInputAnswer {
                question_id: by_key("count"),
                labels: vec![" 3 ".into()],
            },
            UserInputAnswer {
                question_id: by_key("force"),
                labels: vec!["Yes".into()],
            },
            UserInputAnswer {
                question_id: by_key("tags"),
                labels: vec!["a".into(), "b".into()],
            },
        ];
        assert_eq!(
            form.response(&answers),
            json!({"action": "accept", "content": {
                "env": "dev", "count": 3, "force": true, "tags": ["a", "b"], "note": "none"
            }})
        );
        // A required field left empty, or an unreadable number, declines.
        assert_eq!(form.response(&answers[..1]), decline());
        let mut bad = answers.clone();
        bad[1].labels = vec!["three".into()];
        assert_eq!(form.response(&bad), decline());
        // Nobody answered.
        assert_eq!(form.response(&[]), cancel());
    }

    #[test]
    fn a_question_without_options_is_a_free_text_field() {
        let params = json!({
            "mode": "form",
            "message": "The agent has 1 question.",
            "requestedSchema": {"type": "object", "properties": {
                "q1_other": {"type": "string", "title": "Why that choice?",
                    "description": "Optional free-form answer to: Why that choice?"}
            }}
        });
        let form = form(&params).expect("supported form");
        assert_eq!(form.questions.len(), 1);
        assert_eq!(form.questions[0].question, "Why that choice?");
        assert!(form.questions[0].options.is_empty());
        assert_eq!(
            form.response(&answer(&form, &[&["Because it is faster"]])),
            json!({"action": "accept", "content": {
                "q1_other": "Because it is faster"
            }})
        );
    }

    #[test]
    fn empty_forms_are_confirmations() {
        let form = form(
            &json!({"mode": "form", "message": "Proceed?", "requestedSchema": {
                "type": "object", "properties": {}
            }}),
        )
        .unwrap();
        assert_eq!(form.questions[0].options, vec!["Accept", "Decline"]);
        assert_eq!(form.questions[0].question, "Proceed?");
        assert_eq!(
            form.response(&answer(&form, &[&["Accept"]])),
            json!({"action": "accept", "content": {}})
        );
        assert_eq!(form.response(&answer(&form, &[&["Decline"]])), decline());
        assert_eq!(form.response(&[]), decline());
    }

    #[test]
    fn unsupported_modes_and_schemas_are_not_asked() {
        assert!(
            form(&json!({"mode": "url", "url": "https://x", "message": "m", "elicitationId": "e"}))
                .is_none()
        );
        assert!(
            form(
                &json!({"mode": "form", "message": "m", "requestedSchema": {"type": "object",
                "properties": {"nested": {"type": "object"}}}})
            )
            .is_none()
        );
        assert!(form(&json!({"mode": "form"})).is_none());
    }
}
