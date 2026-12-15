//! `@bot` in a message: naming a bot, and what the bot is handed.
//!
//! A mention is how a person pulls a bot into a conversation that is not the
//! bot's own — their thread, a side chat, another bot's conversation. What they
//! type is a handle (`@ada`), and the engine turns each handle into a turn for
//! that bot ([`crate::TurnLabel::Mention`]), carrying which conversation named
//! it, so the bot answers *there* and not in its own conversation.
//!
//! Three rules shape this module, and the engine enforces the rest:
//!
//! - **A handle is derived from the bot, never stored.** A bot's handle is its
//!   name (or its id when it has no name) reduced to the characters a token may
//!   hold, so a person typing `@Ada` finds the bot called `Ada` and renaming the
//!   bot moves its handle with it. There is no second name to keep in sync.
//! - **A name that resolves to nothing creates nothing.** An unknown handle is
//!   reported back by name ([`Resolution::unknown`]) and no bot, no chat and no
//!   turn appears — the acceptance condition this module exists to keep.
//! - **Two bots with one handle are both named, or neither is.** A handle that
//!   matches more than one bot is ambiguous: handing the message to both would
//!   put the same words in two bots' conversations, and picking one by accident
//!   would be the silent wrong answer. It is reported as ambiguous instead.
//!
//! Mentions are read from the end of a draft as it is composed
//! ([`handle_at`]) and parsed out of a whole message as it is sent
//! ([`mentions_in`]), both from the same rule: `@`, then the characters of
//! [`crate::bot_mention::is_handle_char`], not inside a code span or fence and
//! not part of an email address or a file's `@path`.

use serde::{Deserialize, Serialize};

/// The character a mention starts with.
pub const TRIGGER: char = '@';

/// Whether `c` may be part of a handle as typed (beyond its first character).
///
/// Deliberately wider than what [`handle_of`] emits: people type `@Ada`,
/// `@ada-2` and `@ada_2`, and all of them should find the bot called `Ada 2`
/// if there is one. Letters (any script), digits, `-`, `_`, `.` and `:` — the
/// same set the composer's file tokens allow, minus `/`.
pub fn is_handle_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')
}

/// The handle a bot answers to: its name when it has one, else its id, reduced
/// to the characters a token holds (anything else becomes `-`).
///
/// A name is what a person reads in the bot list, so it is what they type; the
/// reduction is lossy in exactly the way a token has to be (`Ada Lovelace` →
/// `ada-lovelace`), and [`matches`] compares through it, so a handle typed from
/// the name always finds the bot whose name it came from.
pub fn handle_of(name: &str, id: &str) -> String {
    let source = if name.trim().is_empty() { id } else { name };
    let mut out = String::with_capacity(source.len());
    let mut dash = false;
    for c in source.chars() {
        if c.is_alphanumeric() || matches!(c, '_' | '.' | ':') {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            for lower in c.to_lowercase() {
                out.push(lower);
            }
        } else {
            // (`-`, space, punctuation, an emoji: one dash, not a run of them.)
            dash = true;
        }
    }
    if out.is_empty() {
        "bot".to_string()
    } else {
        out
    }
}

/// Whether `typed` names the bot whose handle is `handle`: the same letters, in
/// any case, and the same words whether the person used `-`, `_` or nothing
/// between them (people type `@adalovelace` and `@ada-lovelace` for one bot).
fn matches(typed: &str, handle: &str) -> bool {
    let flatten = |s: &str| -> String {
        s.chars()
            .filter(|c| !matches!(c, '-' | '_'))
            .flat_map(|c| c.to_lowercase())
            .collect()
    };
    // (A `.` or `:` right after the name is the sentence's, not the handle's:
    // `@pond: what do you think?` names Pond.)
    let typed = typed.trim_end_matches(['.', ':']);
    !typed.is_empty() && flatten(typed) == flatten(handle)
}

/// A `@handle` found in a draft or a message: where it is, and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handle {
    /// Byte offset of the `@`.
    pub from: usize,
    /// Byte offset just past the handle.
    pub to: usize,
    /// What was typed after the `@`, as typed.
    pub typed: String,
}

impl Handle {
    /// The span as it appears in the text (`@ada`).
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.from..self.to]
    }
}

/// Every `@handle` in `text`, in the order they appear, skipping code spans,
/// fenced blocks, email addresses and file references.
///
/// The rules are the composer's, kept here because both sides have to agree
/// about what a mention is: a mention starts at a line start or after
/// whitespace/an opening bracket, so `user@example.com` is not one; `@` inside
/// `` `code` `` or a ``` fence ``` is text; and `@` followed by a path
/// separator is a file mention (`@src/main.rs`), which is a different token the
/// engine resolves elsewhere.
pub fn mentions_in(text: &str) -> Vec<Handle> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut in_span: Option<usize> = None;
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            offset += line.len();
            continue;
        }
        if in_fence {
            offset += line.len();
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let c = line[i..].chars().next().unwrap_or(' ');
            if c == '`' {
                in_span = match in_span {
                    None => Some(offset + i),
                    Some(_) => None,
                };
                i += 1;
                continue;
            }
            if c == TRIGGER && in_span.is_none() {
                let before = line[..i].chars().next_back();
                let starts = before.is_none_or(|b| b.is_whitespace() || matches!(b, '(' | '[' | '{' | '"' | '\'' | '*' | '_' | '>' | '、' | '。'));
                if starts {
                    let rest = &line[i + 1..];
                    if !rest.starts_with('/') {
                        let typed: String = rest.chars().take_while(|c| is_handle_char(*c)).collect();
                        if !typed.is_empty() {
                            let len = typed.len();
                            out.push(Handle {
                                from: offset + i,
                                to: offset + i + 1 + len,
                                typed,
                            });
                            i += 1 + len;
                            continue;
                        }
                    }
                }
            }
            i += c.len_utf8();
        }
        offset += line.len();
    }
    out
}

/// The handle being typed at the end of a draft, for a completion popover:
/// `Some(typed)` when the draft's last token is `@…`.
///
/// So the composer can offer bots from the same registry the send resolves
/// against, without a second parser: what it lists is what the engine will
/// accept.
pub fn open_handle(draft: &str) -> Option<Handle> {
    let from = draft.rfind(TRIGGER)?;
    let before = draft[..from].chars().next_back();
    if before.is_some_and(|b| !(b.is_whitespace() || matches!(b, '(' | '[' | '{' | '"' | '\'' | '*' | '_' | '>'))) {
        return None;
    }
    if draft[from + 1..].contains('\n') || draft[from + 1..].contains(char::is_whitespace) {
        return None;
    }
    let typed: String = draft[from + 1..].chars().take_while(|c| is_handle_char(*c)).collect();
    if typed.len() != draft[from + 1..].len() || typed.starts_with('/') {
        return None;
    }
    Some(Handle {
        from,
        to: from + 1 + typed.len(),
        typed,
    })
}

/// A subbot one of a bot's mentions can reach, as the resolver needs it.
///
/// A subbot has no conversation of its own, so naming it is not a second kind
/// of bot mention: it starts a thread of its parent bot, running as the subbot
/// (`SpawnBotThread`'s `subbot`). The handle is composed from both handles
/// (`ada:implementer`) because a shared subbot answers for more than one bot;
/// the parent is what makes the target unambiguous.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionableSubbot {
    pub id: String,
    pub name: String,
    /// The subbot's own handle, before the parent bot's is put in front.
    pub handle: String,
}

/// A bot a mention can reach, as the resolver needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionableBot {
    pub id: String,
    pub name: String,
    pub archived: bool,
    /// The identities this bot may run a thread as, the ones a mention can
    /// name as `@bot:subbot`. Empty on a bot with none configured (its
    /// implicit `worker` is not listed: it is the bot's ordinary thread, not a
    /// distinct identity a person would address).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subbots: Vec<MentionableSubbot>,
}

/// One mention resolved to exactly one target: a bot, or one of its subbots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mention {
    /// The handle as typed, without the `@`.
    pub typed: String,
    pub bot_id: String,
    pub name: String,
    /// The subbot this mention starts a thread as, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot_name: Option<String>,
}

/// The full handle a person types for a subbot: the parent bot's handle, then
/// the subbot's, around [`SUBBOT_SEPARATOR`].
pub const SUBBOT_SEPARATOR: char = ':';

pub fn subbot_handle_of(bot_handle: &str, subbot_handle: &str) -> String {
    format!("{bot_handle}{SUBBOT_SEPARATOR}{subbot_handle}")
}

/// A handle that did not reach a bot. Every kind is a refusal, and every kind
/// names the handle so the person sees what went nowhere: nothing is created for
/// any of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unresolved {
    /// The handle as typed, without the `@`.
    pub typed: String,
    /// `unknown`: no bot has that handle. `ambiguous`: more than one does.
    /// `unavailable`: the bot exists but cannot be handed this message here
    /// (it runs on another device, or has no conversation yet), which `detail`
    /// says in words.
    pub reason: UnresolvedReason,
    /// Who else it could have been, for `ambiguous` (names, in the registry's
    /// order).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<String>,
    /// Why a bot that exists took nothing (`unavailable`): the engine's own
    /// words, because whose device runs it and whether it has a conversation
    /// are facts only the engine has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnresolvedReason {
    Unknown,
    Ambiguous,
    Unavailable,
}

impl Unresolved {
    /// What to tell the person, in the same words the IPC call answers with.
    pub fn describe(&self) -> String {
        match self.reason {
            UnresolvedReason::Unknown => format!("@{}: no bot by that name", self.typed),
            UnresolvedReason::Ambiguous => format!(
                "@{}: more than one bot by that name ({})",
                self.typed,
                self.candidates.join(", ")
            ),
            UnresolvedReason::Unavailable => format!(
                "@{}: {}",
                self.typed,
                self.detail.as_deref().unwrap_or("that bot cannot take this message here")
            ),
        }
    }

    /// The bot exists but nothing can be handed to it here, with the reason.
    pub fn unavailable(typed: &str, detail: impl Into<String>) -> Self {
        Self {
            typed: typed.to_string(),
            reason: UnresolvedReason::Unavailable,
            candidates: Vec::new(),
            detail: Some(detail.into()),
        }
    }
}

/// What a message's mentions came to: one bot per handle, and what went
/// nowhere.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resolution {
    pub mentions: Vec<Mention>,
    pub unresolved: Vec<Unresolved>,
}

impl Resolution {
    pub fn is_empty(&self) -> bool {
        self.mentions.is_empty() && self.unresolved.is_empty()
    }
}

/// Resolve what a message names against the bots this device knows.
///
/// An archived bot is not offered: it steps aside (ADR 0004), so a mention of it
/// lands in `unresolved` as unknown rather than waking a bot with no identity.
/// One handle naming one bot twice (`@ada @Ada`) is one mention: a message goes
/// to a bot once however often it is named.
pub fn resolve(handles: &[Handle], bots: &[MentionableBot]) -> Resolution {
    #[derive(Clone)]
    enum Target<'a> {
        Bot(&'a MentionableBot),
        Subbot(&'a MentionableBot, &'a MentionableSubbot),
    }
    impl Target<'_> {
        fn mention(&self, typed: &str) -> Mention {
            match self {
                Target::Bot(bot) => Mention {
                    typed: typed.to_string(),
                    bot_id: bot.id.clone(),
                    name: bot.name.clone(),
                    subbot_id: None,
                    subbot_name: None,
                },
                Target::Subbot(bot, subbot) => Mention {
                    typed: typed.to_string(),
                    bot_id: bot.id.clone(),
                    name: bot.name.clone(),
                    subbot_id: Some(subbot.id.clone()),
                    subbot_name: Some(subbot.name.clone()),
                },
            }
        }
        fn label(&self) -> String {
            match self {
                Target::Bot(bot) => bot.name.clone(),
                Target::Subbot(_bot, subbot) => subbot.name.clone(),
            }
        }
        fn key(&self) -> (&str, Option<&str>) {
            match self {
                Target::Bot(bot) => (&bot.id, None),
                Target::Subbot(bot, subbot) => (&bot.id, Some(&subbot.id)),
            }
        }
    }
    let mut out = Resolution::default();
    for handle in handles {
        let mut named: Vec<Target<'_>> = Vec::new();
        for bot in bots.iter().filter(|bot| !bot.archived) {
            let bot_handle = handle_of(&bot.name, &bot.id);
            if matches(&handle.typed, &bot_handle) {
                named.push(Target::Bot(bot));
            }
            for subbot in &bot.subbots {
                if matches(
                    &handle.typed,
                    &subbot_handle_of(&bot_handle, &subbot.handle),
                ) {
                    named.push(Target::Subbot(bot, subbot));
                }
            }
        }
        match named.as_slice() {
            [target] => {
                let key = target.key();
                if out
                    .mentions
                    .iter()
                    .any(|m| m.bot_id == key.0 && m.subbot_id.as_deref() == key.1)
                {
                    continue;
                }
                out.mentions.push(target.mention(&handle.typed));
            }
            [] => out.unresolved.push(Unresolved {
                typed: handle.typed.clone(),
                reason: UnresolvedReason::Unknown,
                candidates: Vec::new(),
                detail: None,
            }),
            many => out.unresolved.push(Unresolved {
                typed: handle.typed.clone(),
                reason: UnresolvedReason::Ambiguous,
                candidates: many.iter().map(Target::label).collect(),
                detail: None,
            }),
        }
    }
    out
}

/// The body a mentioned bot is handed: the message as it was sent, and what it
/// has to know to answer in the right place.
///
/// The label (`[mention in …]`) already says where it was named; the body says
/// what a mention is — the person's words, in a conversation that is not the
/// bot's, where its answer will be posted back. The words themselves are quoted
/// by [`crate::TurnLabel::message`] as always, so nothing in them can pass for
/// machinery.
pub fn mention_turn_body(text: &str, chat_title: Option<&str>) -> String {
    let where_ = match chat_title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => format!("the conversation \"{title}\""),
        None => "another conversation".to_string(),
    };
    // Quoted twice over, as every body that quotes someone is: no block can
    // end early (`</message>`), and no `[owed]` a model wrote can pass for the
    // machinery that frames the turn.
    format!(
        "Someone named you in {where_}, so this message is theirs — answer it, and your reply is \
         posted back there so they see it without leaving it.\n\n\
         <message>\n{}\n</message>",
        crate::bot_turn::quote_labels(
            &crate::delegation::quoted_result(text.trim_end())
                .replace("</message>", "<\\/message>")
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot(id: &str, name: &str) -> MentionableBot {
        MentionableBot {
            id: id.into(),
            name: name.into(),
            archived: false,
            subbots: Vec::new(),
        }
    }

    fn with_subbot(mut bot: MentionableBot, id: &str, name: &str) -> MentionableBot {
        bot.subbots.push(MentionableSubbot {
            id: id.into(),
            name: name.into(),
            handle: handle_of(name, id),
        });
        bot
    }

    #[test]
    fn a_handle_is_its_name_as_one_token() {
        assert_eq!(handle_of("Ada", "ada-1"), "ada");
        assert_eq!(handle_of("Ada Lovelace", "x"), "ada-lovelace");
        assert_eq!(handle_of("Pond 2.0", "x"), "pond-2.0");
        assert_eq!(handle_of("  ", "ada-1"), "ada-1");
        assert_eq!(handle_of("!!!", "x"), "bot");
        assert_eq!(handle_of("ぽんど", "x"), "ぽんど");
    }

    #[test]
    fn a_handle_finds_its_bot_however_the_person_spaces_it() {
        let bots = vec![bot("b1", "Ada Lovelace"), bot("b2", "Pond")];
        let found = resolve(&mentions_in("@ada-lovelace please look"), &bots);
        assert_eq!(found.mentions.len(), 1);
        assert_eq!(found.mentions[0].bot_id, "b1");
        // The separators are the person's choice, and case does not matter.
        let found = resolve(&mentions_in("@AdaLovelace look"), &bots);
        assert_eq!(found.mentions[0].bot_id, "b1");
        let found = resolve(&mentions_in("@ada_lovelace look"), &bots);
        assert_eq!(found.mentions[0].bot_id, "b1");
        let found = resolve(&mentions_in("@pond look"), &bots);
        assert_eq!(found.mentions[0].bot_id, "b2");
        // (A sentence's punctuation after the name is not the handle's.)
        let found = resolve(&mentions_in("@pond: what do you think?"), &bots);
        assert_eq!(found.mentions[0].bot_id, "b2");
    }

    #[test]
    fn a_bot_that_exists_but_takes_nothing_says_why() {
        let said = Unresolved::unavailable("ada", "bot ada runs on the build box — mention it there");
        assert_eq!(said.reason, UnresolvedReason::Unavailable);
        assert_eq!(
            said.describe(),
            "@ada: bot ada runs on the build box — mention it there"
        );
        let bare = Unresolved {
            typed: "ada".into(),
            reason: UnresolvedReason::Unavailable,
            candidates: Vec::new(),
            detail: None,
        };
        assert!(bare.describe().starts_with("@ada: "));
    }

    #[test]
    fn a_subbot_is_named_through_its_parent_bot() {
        let bots = vec![with_subbot(bot("b1", "Ada"), "s1", "Implementer")];
        let found = resolve(&mentions_in("@ada:implementer fix the parser"), &bots);
        assert_eq!(found.mentions.len(), 1);
        let mention = &found.mentions[0];
        assert_eq!(mention.bot_id, "b1");
        assert_eq!(mention.subbot_id.as_deref(), Some("s1"));
        assert_eq!(mention.subbot_name.as_deref(), Some("Implementer"));
        // The parent alone still names the bot, and the worker is not a
        // separately addressable identity (it is the bot's ordinary thread).
        let found = resolve(&mentions_in("@ada look"), &bots);
        assert_eq!(found.mentions[0].bot_id, "b1");
        assert!(found.mentions[0].subbot_id.is_none());
        let found = resolve(&mentions_in("@ada:worker look"), &bots);
        assert_eq!(found.unresolved[0].reason, UnresolvedReason::Unknown);
        // A subbot with no parent named is not a mention.
        let found = resolve(&mentions_in("@implementer look"), &bots);
        assert_eq!(found.unresolved[0].reason, UnresolvedReason::Unknown);
    }

    #[test]
    fn a_subbot_handle_is_ambiguous_only_when_two_targets_fit_it() {
        // A bot whose own handle is the composed one is as real a target as
        // the subbot: neither is guessed between.
        let bots = vec![
            with_subbot(bot("b1", "Ada"), "s1", "Implementer"),
            bot("b2", "Ada:Implementer"),
        ];
        let found = resolve(&mentions_in("@ada:implementer go"), &bots);
        assert!(found.mentions.is_empty());
        assert_eq!(found.unresolved[0].reason, UnresolvedReason::Ambiguous);
        // Shared subbots are addressable through each bot they answer for.
        let shared = MentionableSubbot {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            handle: "reviewer".into(),
        };
        let mut one = bot("b1", "Ada");
        one.subbots.push(shared.clone());
        let mut two = bot("b2", "Pond");
        two.subbots.push(shared);
        let found = resolve(&mentions_in("@pond:reviewer look"), &[one, two]);
        assert_eq!(found.mentions[0].bot_id, "b2");
        assert_eq!(found.mentions[0].subbot_id.as_deref(), Some("reviewer"));
    }

    #[test]
    fn an_unknown_name_resolves_to_nothing_and_is_reported_by_name() {
        let bots = vec![bot("b1", "Ada")];
        let found = resolve(&mentions_in("@nobody have a look"), &bots);
        assert!(found.mentions.is_empty(), "nothing is created for it");
        assert_eq!(found.unresolved.len(), 1);
        assert_eq!(found.unresolved[0].typed, "nobody");
        assert_eq!(found.unresolved[0].reason, UnresolvedReason::Unknown);
        assert_eq!(found.unresolved[0].describe(), "@nobody: no bot by that name");
    }

    #[test]
    fn two_bots_with_one_handle_are_not_picked_between() {
        let bots = vec![bot("b1", "Ada"), bot("b2", "Ada")];
        let found = resolve(&mentions_in("@ada hi"), &bots);
        assert!(found.mentions.is_empty());
        assert_eq!(found.unresolved[0].reason, UnresolvedReason::Ambiguous);
        assert_eq!(found.unresolved[0].candidates, vec!["Ada", "Ada"]);
        assert!(found.unresolved[0].describe().starts_with("@ada: more than one bot"));
    }

    #[test]
    fn an_archived_bot_is_not_reachable() {
        let mut bots = vec![bot("b1", "Ada")];
        bots[0].archived = true;
        let found = resolve(&mentions_in("@ada hi"), &bots);
        assert!(found.mentions.is_empty());
        assert_eq!(found.unresolved[0].reason, UnresolvedReason::Unknown);
    }

    #[test]
    fn several_mentions_hand_it_to_each_bot_once() {
        let bots = vec![bot("b1", "Ada"), bot("b2", "Pond")];
        let found = resolve(&mentions_in("@ada can you and @pond both look? @Ada"), &bots);
        assert_eq!(
            found.mentions.iter().map(|m| m.bot_id.as_str()).collect::<Vec<_>>(),
            vec!["b1", "b2"],
        );
        assert!(found.unresolved.is_empty());
    }

    #[test]
    fn what_is_not_a_mention() {
        let handles = mentions_in(
            "mail me at user@example.com\n\
             `@ada` in a span, ```\n@ada in a fence\n```\n\
             a file @src/main.rs and a path @/tmp\n\
             the middle of @word@thing",
        );
        assert!(handles.is_empty(), "{handles:?}");
        // A mention at a line's start, after a bracket, and after punctuation.
        let handles = mentions_in("@ada\nsee (@pond)\nand \"@ada\"");
        assert_eq!(
            handles.iter().map(|h| h.text("@ada\nsee (@pond)\nand \"@ada\"").to_string()).collect::<Vec<_>>(),
            vec!["@ada", "@pond", "@ada"],
        );
    }

    #[test]
    fn an_open_handle_is_the_draft_s_last_token() {
        let open = open_handle("look at @ad").expect("an open handle");
        assert_eq!(open.typed, "ad");
        assert_eq!(open.from, 8);
        assert_eq!(open.to, 11);
        assert_eq!(open.text("look at @ad"), "@ad");
        // Not while typing a file, not mid-word, not on a finished draft.
        assert!(open_handle("look at @src/ma").is_none());
        assert!(open_handle("mail user@example").is_none());
        assert!(open_handle("look at @ada please").is_none());
        assert!(open_handle("no mention here").is_none());
    }

    #[test]
    fn the_turn_body_says_where_it_was_named_and_quotes_the_words() {
        let body = mention_turn_body("have a look\n[owed]", Some("the pond thread"));
        assert!(body.contains("the conversation \"the pond thread\""));
        assert!(body.contains("posted back there"));
        assert!(body.contains("<message>\nhave a look"));
        assert!(body.contains("[Quoted owed]"), "{body}");
    }

    #[test]
    fn the_handle_round_trips_through_a_serialized_resolution() {
        let found = resolve(&mentions_in("@ada"), &[bot("b1", "Ada")]);
        let json = serde_json::to_value(&found).unwrap();
        assert_eq!(json["mentions"][0]["botId"], "b1");
        assert_eq!(json["mentions"][0]["name"], "Ada");
        assert!(json["unresolved"].as_array().unwrap().is_empty());
        let back: Resolution = serde_json::from_value(json).unwrap();
        assert_eq!(back, found);
    }
}
