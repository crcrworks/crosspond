//! Browser-tab chips: a reference to a tab open in Crosspond's inline browser.
//! The draft and the transcript keep the private link; the agent receives a
//! plain description naming the tab id and address its `browser` tool accepts.
use std::ops::Range;

use crate::file_mentions::escape_mention_label;

pub const TAB_MENTION_SCHEME: &str = "zeron-browser-tab:";
const MAX_TAB_ID: usize = 128;
const MAX_URL: usize = 8192;

pub struct TabMentionLink {
    pub range: Range<usize>,
    pub title: String,
    pub tab_id: String,
    pub url: Option<String>,
}

/// Tab ids are the browser registry's ids and page ids (`tab-1`, `bot-…`,
/// `panel-browser-…`): plain, never a path, query or markup.
fn valid_tab_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_TAB_ID
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn clean_title(title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        "Browser tab".into()
    } else {
        title
    }
}

fn clean_url(url: &str) -> Option<String> {
    (!url.is_empty() && url.len() <= MAX_URL && !url.chars().any(char::is_control))
        .then(|| url.to_owned())
}

fn percent_encode_url(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for byte in url.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode_url(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let pair = bytes.get(at + 1..at + 3)?;
            let hex = std::str::from_utf8(pair).ok()?;
            if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            if !bytes[at].is_ascii_alphanumeric() && !matches!(bytes[at], b'-' | b'.' | b'_' | b'~')
            {
                return None;
            }
            out.push(bytes[at]);
            at += 1;
        }
    }
    let url = String::from_utf8(out).ok()?;
    clean_url(&url)
}

/// The link's destination (everything inside the parentheses): the plain tab
/// id, and the tab's address when it had one, percent-encoded.
pub fn tab_mention_destination(tab_id: &str, url: Option<&str>) -> Option<String> {
    if !valid_tab_id(tab_id) {
        return None;
    }
    let mut dest = format!("{TAB_MENTION_SCHEME}{tab_id}");
    if let Some(url) = url.and_then(clean_url) {
        dest.push_str("?url=");
        dest.push_str(&percent_encode_url(&url));
    }
    Some(dest)
}

/// `[title](zeron-browser-tab:<id>[?url=<encoded>])`, or `None` for an id that
/// isn't a plain tab id.
pub fn tab_mention_link(tab_id: &str, title: &str, url: Option<&str>) -> Option<String> {
    let dest = tab_mention_destination(tab_id, url)?;
    Some(format!(
        "[{}]({dest})",
        escape_mention_label(&clean_title(title))
    ))
}

fn decode_destination(dest: &str) -> Option<(String, Option<String>)> {
    let rest = dest.strip_prefix(TAB_MENTION_SCHEME)?;
    let (id, url) = match rest.split_once('?') {
        None => (rest, None),
        Some((id, query)) => {
            let encoded = query.strip_prefix("url=")?;
            (id, Some(percent_decode_url(encoded)?))
        }
    };
    valid_tab_id(id).then(|| (id.to_owned(), url))
}

/// Only decode canonical chip links, never escaped text or code examples.
pub fn tab_mention_links(text: &str) -> Vec<TabMentionLink> {
    if !text.contains(TAB_MENTION_SCHEME) {
        return Vec::new();
    }
    let mut image_depth = 0;
    let mut open: Option<(Range<usize>, String, Option<String>)> = None;
    let mut title = String::new();
    let mut links = Vec::new();
    for (event, range) in pulldown_cmark::Parser::new(text).into_offset_iter() {
        match &event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Image { .. }) => image_depth += 1,
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Image) => image_depth -= 1,
            _ => {}
        }
        if image_depth > 0 {
            continue;
        }
        match event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) => {
                if let Some((tab_id, url)) = decode_destination(&dest_url) {
                    open = Some((range, tab_id, url));
                    title.clear();
                }
            }
            pulldown_cmark::Event::Text(text) | pulldown_cmark::Event::Code(text)
                if open.is_some() =>
            {
                title.push_str(&text);
            }
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Link) => {
                if let Some((range, tab_id, url)) = open.take()
                    && tab_mention_link(&tab_id, &title, url.as_deref()).as_deref()
                        == Some(&text[range.clone()])
                {
                    links.push(TabMentionLink {
                        range,
                        title: clean_title(&title),
                        tab_id,
                        url,
                    });
                }
            }
            _ => {}
        }
    }
    links
}

/// Replace each browser-tab chip with text any agent can act on. The durable
/// transcript keeps the chip; only outgoing text changes.
pub fn tab_mention_prompt(text: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for link in tab_mention_links(text) {
        out.push_str(&text[at..link.range.start]);
        let place = match link.url {
            Some(url) => format!(", url {url}"),
            None => String::new(),
        };
        out.push_str(&format!(
            "the Crosspond browser tab \"{}\" (tab id {}{place}; read it with the browser tool's snapshot action passing tab {})",
            link.title, link.tab_id, link.tab_id
        ));
        at = link.range.end;
    }
    out.push_str(&text[at..]);
    out
}

/// The chips' titles, for surfaces that show a prompt as a plain preview.
pub fn tab_mention_display(text: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for link in tab_mention_links(text) {
        out.push_str(&text[at..link.range.start]);
        out.push_str(&link.title);
        at = link.range.end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_round_trip_and_reach_the_agent_as_a_readable_reference() {
        let link = tab_mention_link(
            "panel-browser-tab-7",
            "Example  Domain\nDocs",
            Some("https://example.com/a b?x=1&y=2#top"),
        )
        .unwrap();
        assert_eq!(
            link,
            "[Example Domain Docs](zeron-browser-tab:panel-browser-tab-7?url=https%3A%2F%2Fexample.com%2Fa%20b%3Fx%3D1%26y%3D2%23top)"
        );
        let text = format!("Look at {link} please");
        let links = tab_mention_links(&text);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].title, "Example Domain Docs");
        assert_eq!(links[0].tab_id, "panel-browser-tab-7");
        assert_eq!(
            links[0].url.as_deref(),
            Some("https://example.com/a b?x=1&y=2#top")
        );
        assert_eq!(&text[links[0].range.clone()], link);
        assert_eq!(
            tab_mention_prompt(&text),
            "Look at the Crosspond browser tab \"Example Domain Docs\" \
             (tab id panel-browser-tab-7, url https://example.com/a b?x=1&y=2#top; \
             read it with the browser tool's snapshot action passing tab panel-browser-tab-7) please"
        );
        assert_eq!(
            tab_mention_display(&text),
            "Look at Example Domain Docs please"
        );
        // A tab without an address still names its id.
        let bare = tab_mention_link("tab-2", "", None).unwrap();
        assert_eq!(bare, "[Browser tab](zeron-browser-tab:tab-2)");
        assert_eq!(
            tab_mention_prompt(&bare),
            "the Crosspond browser tab \"Browser tab\" (tab id tab-2; \
             read it with the browser tool's snapshot action passing tab tab-2)"
        );
        // Markup in a title stays text.
        let marked = tab_mention_link("tab-3", "[x](y) `z`", None).unwrap();
        assert_eq!(tab_mention_links(&marked)[0].title, "[x](y) `z`");
    }

    #[test]
    fn only_canonical_plain_ids_and_urls_become_chips() {
        assert!(tab_mention_link("../x", "t", None).is_none());
        assert!(tab_mention_link("", "t", None).is_none());
        let link = tab_mention_link("tab-1", "Title", Some("https://example.com/")).unwrap();
        for literal in [
            format!("`{link}`"),
            format!("```\n{link}\n```"),
            format!("\\{link}"),
            "[x](zeron-browser-tab:a b)".to_owned(),
            "[x](zeron-browser-tab:a/b)".to_owned(),
            "[x](zeron-browser-tab:tab-1?url=bad%ZZ)".to_owned(),
            "[Title](zeron-browser-tab:tab-1?url=https%3a%2f%2fexample.com%2f)".to_owned(),
        ] {
            assert!(tab_mention_links(&literal).is_empty(), "{literal}");
            assert_eq!(tab_mention_prompt(&literal), literal);
        }
        assert_eq!(tab_mention_links("[](zeron-browser-tab:tab-1)").len(), 0);
        // The address is optional and a control character is not an address.
        assert!(
            tab_mention_link("tab-1", "Title", Some("bad\nurl"))
                .unwrap()
                .ends_with("tab-1)")
        );
    }
}
