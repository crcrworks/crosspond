//! Keyboard and pointer events for the host's RFB session (issue #412).
//!
//! The machine's virtio keyboard and pointer are attached by smolvm, so an
//! agent's keystroke is an RFB key event from this side — the guest needs no
//! input tool installed, and none is baked into the image. This is the *third*
//! step of the operating order (a11y tree first, commands second, coordinates
//! last): a keystroke reaches a canvas the tree cannot see, and a click is the
//! last resort.
//!
//! Keysyms are X11's: printable ASCII is its own keysym (0x20–0x7e), and a
//! named key maps to a fixed value. A chord (`ctrl+l`) is sent as the
//! modifier down, the key down and up, the modifier up.

use std::io;

use crate::rfb::RfbClient;

/// A key that is held down for another one (`ctrl+l`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Meta,
}

impl Modifier {
    fn keysym(self) -> u32 {
        match self {
            Self::Ctrl => 0xffe3,  // Control_L
            Self::Alt => 0xffe9,   // Alt_L
            Self::Shift => 0xffe1, // Shift_L
            Self::Meta => 0xffeb,  // Super_L
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Some(Self::Ctrl),
            "alt" | "option" => Some(Self::Alt),
            "shift" => Some(Self::Shift),
            "meta" | "super" | "cmd" | "command" | "win" => Some(Self::Meta),
            _ => None,
        }
    }
}

/// The keysym for a named or single-character key, or `None` when this does
/// not know it (the caller says so rather than typing something else).
pub fn keysym(key: &str) -> Option<u32> {
    let key = key.trim();
    if key.chars().count() == 1 {
        return Some(char_keysym(key.chars().next()?).0);
    }
    let lower = key.to_ascii_lowercase();
    let named = match lower.as_str() {
        "return" | "enter" => 0xff0d,
        "tab" => 0xff09,
        "escape" | "esc" => 0xff1b,
        "backspace" => 0xff08,
        "delete" => 0xffff,
        "space" => 0x0020,
        "insert" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" | "page_up" => 0xff55,
        "pagedown" | "page_down" => 0xff56,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "menu" => 0xff67,
        _ => {
            // F1..F12
            if let Some(number) = lower.strip_prefix('f') {
                let number: u32 = number.parse().ok()?;
                if (1..=12).contains(&number) {
                    return Some(0xffbe + number - 1);
                }
            }
            return None;
        }
    };
    Some(named)
}

/// A character, and whether it needs Shift held to be produced on a US layout.
fn char_keysym(ch: char) -> (u32, bool) {
    let code = ch as u32;
    if ch.is_ascii_uppercase() {
        return (code + 32, true);
    }
    let shifted = matches!(
        ch,
        '!' | '@'
            | '#'
            | '$'
            | '%'
            | '^'
            | '&'
            | '*'
            | '('
            | ')'
            | '_'
            | '+'
            | '{'
            | '}'
            | '|'
            | ':'
            | '"'
            | '<'
            | '>'
            | '?'
            | '~'
    );
    (code, shifted)
}

/// One keystroke: modifiers down, the key down and up, modifiers up.
pub fn press(client: &mut RfbClient, spec: &str) -> io::Result<()> {
    let parts: Vec<&str> = spec
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let (modifiers, key) = match parts.split_last() {
        Some((key, modifiers)) => (modifiers, *key),
        None => return Err(io::Error::new(io::ErrorKind::InvalidInput, "no key given")),
    };
    let mut held = Vec::new();
    for modifier in modifiers {
        let Some(modifier) = Modifier::parse(modifier) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("`{modifier}` is not a modifier (ctrl, alt, shift, meta)"),
            ));
        };
        client.key(modifier.keysym(), true)?;
        held.push(modifier.keysym());
    }
    match keysym(key) {
        Some(sym) => {
            let needs_shift = key.chars().count() == 1
                && char_keysym(key.chars().next().unwrap()).1
                && !held.contains(&Modifier::Shift.keysym());
            if needs_shift {
                client.key(Modifier::Shift.keysym(), true)?;
            }
            client.key(sym, true)?;
            client.key(sym, false)?;
            if needs_shift {
                client.key(Modifier::Shift.keysym(), false)?;
            }
        }
        None => {
            for sym in held.iter().rev() {
                client.key(*sym, false)?;
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "`{key}` is not a key this knows (a letter, a digit, Return, Tab, Escape, Backspace, Delete, Home, End, PageUp, PageDown, the arrows, F1–F12)"
                ),
            ));
        }
    }
    for sym in held.iter().rev() {
        client.key(*sym, false)?;
    }
    Ok(())
}

/// Type a string, one character at a time.
pub fn type_text(client: &mut RfbClient, text: &str) -> io::Result<()> {
    for ch in text.chars() {
        let (sym, shifted) = char_keysym(ch);
        if shifted {
            client.key(Modifier::Shift.keysym(), true)?;
        }
        client.key(sym, true)?;
        client.key(sym, false)?;
        if shifted {
            client.key(Modifier::Shift.keysym(), false)?;
        }
    }
    Ok(())
}

/// A click at `(x, y)` with the left button.
pub fn click(client: &mut RfbClient, x: u16, y: u16) -> io::Result<()> {
    client.pointer(x, y, 0)?;
    client.pointer(x, y, 1)?;
    client.pointer(x, y, 0)
}

/// One pointer event as a viewer sends it: where the pointer is, which
/// buttons are held down (RFB's bit mask: 1 left, 2 middle, 4 right, 8/16
/// up/down), and how far the wheel turned.
///
/// The wheel is not a button on every guest, but RFB has no message of its
/// own for it: X11 and Wayland both read buttons 4 and 5 as wheel up and
/// down, so a wheel step is that button's press and release at the current
/// position — exactly what a real mouse sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pointer {
    pub x: u16,
    pub y: u16,
    /// The buttons held, as RFB's mask (1 left, 2 middle, 4 right).
    pub buttons: u8,
    /// Wheel steps: positive is down (buttons 5), negative up (button 4).
    pub wheel: i32,
}

/// Send one pointer event: the position and held buttons, then a wheel
/// press/release pair per step (a step is sent whole, so a guest that
/// coalesces position and press never loses it).
///
/// `buttons` is clamped to the three a person has (left, middle, right): a
/// caller cannot hold the wheel bits, which this function drives itself.
pub fn pointer(client: &mut RfbClient, pointer: Pointer) -> io::Result<()> {
    let held = pointer.buttons & 0b111;
    client.pointer(pointer.x, pointer.y, held)?;
    let steps = pointer.wheel.clamp(-32, 32);
    for _ in 0..steps.unsigned_abs() {
        let button = if steps > 0 { 5u8 } else { 4u8 };
        client.pointer(pointer.x, pointer.y, held | button)?;
        client.pointer(pointer.x, pointer.y, held)?;
    }
    Ok(())
}

/// The buttons a name stands for (`left`, `middle`, `right`).
pub fn button(name: &str) -> Option<u8> {
    match name.trim().to_ascii_lowercase().as_str() {
        "left" | "primary" => Some(1),
        "middle" => Some(2),
        "right" | "secondary" => Some(4),
        _ => None,
    }
}

/// One key event as a viewer has it: the keysym and whether it went down.
///
/// [`press`] is the agent's whole-keystroke verb (modifiers down, key down
/// and up, modifiers up); this is the person's, where the down and the up
/// are separate events because the keyboard is theirs.
pub fn key_event(client: &mut RfbClient, keysym: u32, down: bool) -> io::Result<()> {
    client.key(keysym, down)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_keys_and_letters_resolve() {
        assert_eq!(keysym("Return"), Some(0xff0d));
        assert_eq!(keysym("esc"), Some(0xff1b));
        assert_eq!(keysym("F5"), Some(0xffc2));
        assert_eq!(keysym("a"), Some(u32::from(b'a')));
        assert_eq!(keysym("A"), Some(u32::from(b'a')), "shift is separate");
        assert_eq!(keysym("!"), Some(u32::from(b'!')));
        assert_eq!(keysym("nonsense"), None);
        assert_eq!(keysym("F13"), None);
    }

    #[test]
    fn a_chord_splits_into_modifiers_and_key() {
        let parts: Vec<&str> = "ctrl+shift+l".split('+').collect();
        let (key, modifiers) = parts.split_last().unwrap();
        assert_eq!(*key, "l");
        assert_eq!(modifiers, &["ctrl", "shift"]);
        assert_eq!(Modifier::parse("Ctrl"), Some(Modifier::Ctrl));
        assert_eq!(Modifier::parse("nope"), None);
    }

    #[test]
    fn a_shifted_character_says_so() {
        assert_eq!(char_keysym('A'), (u32::from(b'a'), true));
        assert_eq!(char_keysym('a'), (u32::from(b'a'), false));
        assert_eq!(char_keysym('@'), (u32::from(b'@'), true));
        assert_eq!(char_keysym('1'), (u32::from(b'1'), false));
    }

    #[test]
    fn a_pointer_names_its_buttons_and_keeps_off_the_wheel_bits() {
        assert_eq!(button("left"), Some(1));
        assert_eq!(button("Middle"), Some(2));
        assert_eq!(button("secondary"), Some(4));
        assert_eq!(button("wheel"), None);
        let held = Pointer {
            x: 1,
            y: 2,
            buttons: 0xff,
            wheel: 0,
        };
        assert_eq!(held.buttons & 0b111, 7, "only the three a person has");
    }
}
