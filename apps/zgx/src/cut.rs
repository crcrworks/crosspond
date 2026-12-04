//! Shortening display text to a budget (issue #272).
//!
//! A row that shows a name, a tool line or a command's output shortens it to
//! a budget: a number of characters, or of bytes a record may hold. A budget
//! is not an offset into the string: `&text[..budget]` panics when the budget
//! is past the end and when it lands inside a character, and zgx shows a
//! panic inside a frame to the person as a toast — "Something went wrong: end
//! byte index 5 is out of bounds for string of length 3" was one Japanese
//! character against a five-byte budget. Everything here cuts on the
//! character boundary, and only when there is something to cut, so a short
//! non-ASCII string is returned whole instead of panicking.

/// The longest prefix of `text` that is at most `bytes` bytes long, cut on a
/// character boundary (`text` itself when it already fits).
pub fn bytes(text: &str, bytes: usize) -> &str {
    if text.len() <= bytes {
        return text;
    }
    let mut end = bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The longest prefix of `text` that is at most `chars` characters long
/// (`text` itself when it already fits).
pub fn chars(text: &str, chars: usize) -> &str {
    match text.char_indices().nth(chars) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// `text` cut to `chars` characters with `…` after it when anything was cut:
/// what a truncated row shows.
pub fn ellipsis(text: &str, chars: usize) -> String {
    let kept = self::chars(text, chars);
    if kept.len() == text.len() {
        return text.to_owned();
    }
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The toast's shape: one Japanese character (three bytes) and a budget
    /// of five. Sliced straight, `&text[..5]` panics; cut, it stays whole.
    #[test]
    fn a_short_japanese_string_under_a_bigger_budget_is_itself() {
        for text in ["あ", "あい", "漢", "…", "あい うえ"] {
            for budget in 0..=text.len() + 8 {
                let cut = bytes(text, budget);
                assert!(text.starts_with(cut), "{text:?} at {budget}: {cut:?}");
                assert!(cut.len() <= budget || cut.len() == text.len(), "{text:?} at {budget}: {cut:?}");
                assert!(text.is_char_boundary(cut.len()));
            }
            assert_eq!(bytes(text, text.len() + 5), text);
            assert_eq!(chars(text, text.chars().count() + 5), text);
            assert_eq!(ellipsis(text, text.chars().count() + 5), text);
        }
    }

    #[test]
    fn a_budget_inside_a_character_cuts_before_it() {
        assert_eq!(bytes("あい", 4), "あ");
        assert_eq!(bytes("あい", 5), "あ");
        assert_eq!(bytes("あい", 6), "あい");
        assert_eq!(bytes("あい", 0), "");
        // A four-byte emoji: no byte of it left behind.
        assert_eq!(bytes("a🦀b", 4), "a");
        assert_eq!(bytes("a🦀b", 5), "a🦀");
        assert_eq!(bytes("a🦀b", 6), "a🦀b");
        // Plain ASCII keeps its own boundary everywhere.
        assert_eq!(bytes("abc", 2), "ab");
        assert_eq!(bytes("", 0), "");
    }

    #[test]
    fn a_character_budget_counts_characters_not_bytes() {
        assert_eq!(chars("あいう", 2), "あい");
        assert_eq!(chars("あいう", 0), "");
        assert_eq!(chars("🦀あb", 2), "🦀あ");
        assert_eq!(ellipsis("あいう", 2), "あい…");
        assert_eq!(ellipsis("あい", 2), "あい");
        assert_eq!(ellipsis("", 10), "");
    }
}
