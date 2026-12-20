//! Global hotkey parsing/formatting.
//!
//! Shortcut strings are stored in `settings.toml` as e.g. `"Alt+H"`,
//! `"Ctrl+Shift+F5"`. This module is pure (no OS calls): it parses and
//! normalizes the strings and exposes a small `KeyCode` that each platform
//! backend maps to its own virtual-key code.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// One non-modifier key of a global shortcut.
pub enum KeyCode {
    /// `b'A'..=b'Z'`
    Letter(u8),
    /// `b'0'..=b'9'`
    Digit(u8),
    /// `1..=24`
    Function(u8),
    /// Punctuation key by its physical (US-layout) position, so binding
    /// `Shift+1` or the key left of `1` works on any keyboard layout.
    Punctuation(Punctuation),
    /// Non-printable navigation/editing/system key (Tab, Enter, arrows, ...).
    /// These may be used with or without modifiers.
    Special(SpecialKey),
}

/// Non-printable keys that can be registered globally. `Fn` is intentionally
/// absent: Windows does not deliver the Fn key to applications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialKey {
    /// Tab key.
    Tab,
    /// Enter/Return key.
    Enter,
    /// Backspace key.
    Backspace,
    /// Escape key.
    Escape,
    /// Spacebar.
    Space,
    /// Delete key.
    Delete,
    /// Insert key.
    Insert,
    /// Home key.
    Home,
    /// End key.
    End,
    /// Page Up key.
    PageUp,
    /// Page Down key.
    PageDown,
    /// Left arrow key.
    Left,
    /// Up arrow key.
    Up,
    /// Right arrow key.
    Right,
    /// Down arrow key.
    Down,
    /// Caps Lock key.
    CapsLock,
    /// Print Screen key.
    PrintScreen,
    /// Pause/Break key.
    Pause,
    /// Scroll Lock key.
    ScrollLock,
    /// Num Lock key.
    NumLock,
    /// Context menu / Apps key.
    Menu,
}

impl SpecialKey {
    /// Canonical token stored in configuration and shown in the UI.
    pub fn canonical(self) -> &'static str {
        match self {
            Self::Tab => "Tab",
            Self::Enter => "Enter",
            Self::Backspace => "Backspace",
            Self::Escape => "Escape",
            Self::Space => "Space",
            Self::Delete => "Delete",
            Self::Insert => "Insert",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "PageUp",
            Self::PageDown => "PageDown",
            Self::Left => "Left",
            Self::Up => "Up",
            Self::Right => "Right",
            Self::Down => "Down",
            Self::CapsLock => "CapsLock",
            Self::PrintScreen => "PrintScreen",
            Self::Pause => "Pause",
            Self::ScrollLock => "ScrollLock",
            Self::NumLock => "NumLock",
            Self::Menu => "Menu",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        let lower = token.to_lowercase();
        Some(match lower.as_str() {
            "tab" => Self::Tab,
            "enter" | "return" => Self::Enter,
            "backspace" => Self::Backspace,
            "escape" | "esc" => Self::Escape,
            "space" | "spacebar" => Self::Space,
            "delete" | "del" => Self::Delete,
            "insert" | "ins" => Self::Insert,
            "home" => Self::Home,
            "end" => Self::End,
            "pageup" | "pgup" | "prior" => Self::PageUp,
            "pagedown" | "pgdn" | "next" => Self::PageDown,
            "left" | "arrowleft" | "leftarrow" => Self::Left,
            "up" | "arrowup" | "uparrow" => Self::Up,
            "right" | "arrowright" | "rightarrow" => Self::Right,
            "down" | "arrowdown" | "downarrow" => Self::Down,
            "capslock" | "caps" => Self::CapsLock,
            "printscreen" | "prtsc" | "snapshot" => Self::PrintScreen,
            "pause" | "break" => Self::Pause,
            "scrolllock" | "scroll" => Self::ScrollLock,
            "numlock" => Self::NumLock,
            "menu" | "apps" | "contextmenu" => Self::Menu,
            _ => return None,
        })
    }

    /// Windows virtual-key code.
    pub fn windows_vk(self) -> u32 {
        match self {
            Self::Backspace => 0x08,
            Self::Tab => 0x09,
            Self::Enter => 0x0D,
            Self::Pause => 0x13,
            Self::CapsLock => 0x14,
            Self::Escape => 0x1B,
            Self::Space => 0x20,
            Self::PageUp => 0x21,
            Self::PageDown => 0x22,
            Self::End => 0x23,
            Self::Home => 0x24,
            Self::Left => 0x25,
            Self::Up => 0x26,
            Self::Right => 0x27,
            Self::Down => 0x28,
            Self::PrintScreen => 0x2C,
            Self::Insert => 0x2D,
            Self::Delete => 0x2E,
            Self::NumLock => 0x90,
            Self::ScrollLock => 0x91,
            Self::Menu => 0x5D,
        }
    }
}

/// Physical punctuation/OEM keys, named after their US-layout position.
/// Their Windows virtual-key codes do not depend on the active layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Punctuation {
    /// Backquote/grave key (left of `1`, also `ё` on Russian layout).
    Backquote,
    /// Minus key.
    Minus,
    /// Equals/plus key.
    Equals,
    /// Left bracket key.
    OpenBracket,
    /// Right bracket key.
    CloseBracket,
    /// Backslash key.
    Backslash,
    /// Semicolon key.
    Semicolon,
    /// Quote/apostrophe key.
    Quote,
    /// Comma key.
    Comma,
    /// Period key.
    Period,
    /// Slash key.
    Slash,
}

impl Punctuation {
    /// Compact canonical token stored in `settings.toml` and shown in the UI.
    pub fn canonical(self) -> &'static str {
        match self {
            Self::Backquote => "`",
            Self::Minus => "-",
            Self::Equals => "=",
            Self::OpenBracket => "[",
            Self::CloseBracket => "]",
            Self::Backslash => "\\",
            Self::Semicolon => ";",
            Self::Quote => "'",
            Self::Comma => ",",
            Self::Period => ".",
            Self::Slash => "/",
        }
    }

    /// Parse the canonical symbol or a readable name/alias.
    fn from_token(token: &str) -> Option<Self> {
        let lower = token.to_lowercase();
        Some(match lower.as_str() {
            "`" | "~" | "backquote" | "backtick" | "grave" | "ё" => Self::Backquote,
            "-" | "minus" => Self::Minus,
            "=" | "equals" => Self::Equals,
            "[" | "openbracket" | "bracketleft" => Self::OpenBracket,
            "]" | "closebracket" | "bracketright" => Self::CloseBracket,
            "\\" | "backslash" => Self::Backslash,
            ";" | "semicolon" => Self::Semicolon,
            "'" | "quote" => Self::Quote,
            "," | "comma" => Self::Comma,
            "." | "period" => Self::Period,
            "/" | "slash" => Self::Slash,
            _ => return None,
        })
    }

    /// Windows virtual-key code (`VK_OEM_*`).
    pub fn windows_vk(self) -> u32 {
        match self {
            Self::Semicolon => 0xBA,    // VK_OEM_1
            Self::Equals => 0xBB,       // VK_OEM_PLUS
            Self::Comma => 0xBC,        // VK_OEM_COMMA
            Self::Minus => 0xBD,        // VK_OEM_MINUS
            Self::Period => 0xBE,       // VK_OEM_PERIOD
            Self::Slash => 0xBF,        // VK_OEM_2
            Self::Backquote => 0xC0,    // VK_OEM_3 (key left of 1: ` / ё)
            Self::OpenBracket => 0xDB,  // VK_OEM_4
            Self::Backslash => 0xDC,    // VK_OEM_5
            Self::CloseBracket => 0xDD, // VK_OEM_6
            Self::Quote => 0xDE,        // VK_OEM_7
        }
    }
}

impl KeyCode {
    /// Canonical key token without modifiers.
    pub fn canonical(self) -> String {
        match self {
            Self::Letter(letter) => (letter as char).to_string(),
            Self::Digit(digit) => (digit as char).to_string(),
            Self::Function(number) => format!("F{number}"),
            Self::Punctuation(punctuation) => punctuation.canonical().to_owned(),
            Self::Special(special) => special.canonical().to_owned(),
        }
    }

    /// Windows virtual-key code (letters/digits match their ASCII code,
    /// F1..F24 start at VK_F1 = 0x70, punctuation uses `VK_OEM_*`, special
    /// keys use their documented `VK_*` codes).
    pub fn windows_vk(self) -> u32 {
        match self {
            Self::Letter(letter) => u32::from(letter),
            Self::Digit(digit) => u32::from(digit),
            Self::Function(number) => 0x70 + u32::from(number.saturating_sub(1)),
            Self::Punctuation(punctuation) => punctuation.windows_vk(),
            Self::Special(special) => special.windows_vk(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Parsed, validated shortcut combination.
pub struct ParsedHotkey {
    /// Ctrl modifier.
    pub ctrl: bool,
    /// Alt modifier.
    pub alt: bool,
    /// Shift modifier.
    pub shift: bool,
    /// Windows/Super modifier.
    pub win: bool,
    /// Non-modifier key.
    pub key: KeyCode,
}

impl ParsedHotkey {
    /// True when any modifier is held.
    pub fn has_modifier(self) -> bool {
        self.ctrl || self.alt || self.shift || self.win
    }

    /// Letters/digits/punctuation need a modifier so a global shortcut cannot
    /// swallow plain typing. Function and navigation/editing keys may stand
    /// alone (e.g. `F5`, `Tab`, `Ctrl+Delete`).
    pub fn is_valid(self) -> bool {
        match self.key {
            KeyCode::Function(number) => (1..=24).contains(&number),
            KeyCode::Letter(letter) => self.has_modifier() && letter.is_ascii_uppercase(),
            KeyCode::Digit(digit) => self.has_modifier() && digit.is_ascii_digit(),
            KeyCode::Punctuation(_) => self.has_modifier(),
            KeyCode::Special(_) => true,
        }
    }

    /// Canonical order: `Ctrl+Alt+Shift+Win+KEY`.
    pub fn format(self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        if self.win {
            parts.push("Win".to_owned());
        }
        parts.push(self.key.canonical());
        parts.join("+")
    }
}

/// Parse and validate a shortcut string. Returns `None` for unknown tokens,
/// missing keys, duplicates modifiers or combinations that are too easy to
/// trigger by accident (letter/digit without a modifier).
pub fn parse(value: &str) -> Option<ParsedHotkey> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut win = false;
    let mut key = None;

    for raw in value.split('+') {
        let token = raw.trim();
        if token.is_empty() {
            return None;
        }
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => {
                if ctrl {
                    return None;
                }
                ctrl = true;
            }
            "alt" => {
                if alt {
                    return None;
                }
                alt = true;
            }
            "shift" => {
                if shift {
                    return None;
                }
                shift = true;
            }
            "win" | "super" | "meta" => {
                if win {
                    return None;
                }
                win = true;
            }
            _ => {
                if key.is_some() {
                    return None;
                }
                key = Some(parse_key(token)?);
            }
        }
    }

    let parsed = ParsedHotkey {
        ctrl,
        alt,
        shift,
        win,
        key: key?,
    };
    parsed.is_valid().then_some(parsed)
}

fn parse_key(token: &str) -> Option<KeyCode> {
    if let Some(punctuation) = Punctuation::from_token(token) {
        return Some(KeyCode::Punctuation(punctuation));
    }
    if let Some(special) = SpecialKey::from_token(token) {
        return Some(KeyCode::Special(special));
    }
    let upper = token.to_ascii_uppercase();
    if upper.len() == 1 {
        let byte = *upper.as_bytes().first()?;
        if byte.is_ascii_uppercase() {
            return Some(KeyCode::Letter(byte));
        }
        if byte.is_ascii_digit() {
            return Some(KeyCode::Digit(byte));
        }
        return None;
    }
    let number: u32 = upper.strip_prefix('F')?.parse().ok()?;
    if (1..=24).contains(&number) {
        Some(KeyCode::Function(number as u8))
    } else {
        None
    }
}

/// Canonicalize a stored shortcut string; `None` when it is empty or invalid.
pub fn normalize(value: &str) -> Option<String> {
    parse(value).map(ParsedHotkey::format)
}

/// Resolution of one configured shortcut against the other rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedHotkey {
    /// Canonical shortcut when the row is enabled, valid and not a duplicate;
    /// this is what gets registered with the OS.
    pub canonical: Option<String>,
    /// Enabled, non-empty key that does not parse as a valid shortcut.
    pub invalid: bool,
    /// Index of the earlier enabled row that already owns the shortcut.
    pub conflict_with: Option<usize>,
    /// Later enabled rows that duplicate this row's shortcut. This row is the
    /// owner (and the one that gets registered).
    pub also_used_by: Vec<usize>,
}

/// Resolve configured shortcuts in priority order (UI order). The first
/// enabled and valid row for a shortcut wins; later duplicates get
/// `conflict_with` pointing at the winner (and the winner lists them in
/// `also_used_by`) and are not registered. Disabled rows and empty keys are
/// ignored and never conflict.
pub fn resolve(rows: &[(&str, bool)]) -> Vec<ResolvedHotkey> {
    let mut resolved = vec![ResolvedHotkey::default(); rows.len()];
    let mut owners: HashMap<String, usize> = HashMap::new();
    for (index, &(key, enabled)) in rows.iter().enumerate() {
        if !enabled || key.trim().is_empty() {
            continue;
        }
        let Some(parsed) = parse(key) else {
            resolved[index].invalid = true;
            continue;
        };
        let canonical = parsed.format();
        if let Some(&owner) = owners.get(&canonical) {
            resolved[index].conflict_with = Some(owner);
            resolved[owner].also_used_by.push(index);
        } else {
            owners.insert(canonical.clone(), index);
            resolved[index].canonical = Some(canonical);
        }
    }
    resolved
}
