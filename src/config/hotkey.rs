//! Global shortcut syntax, such as `Ctrl+Space` or `Ctrl+Alt+K`.

use std::{fmt, str::FromStr};

/// A Windows virtual-key code. Letters, digits, Space and F1 to F24 keep the
/// same position on every layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key(u8);

impl Key {
    pub fn virtual_key(self) -> u8 {
        self.0
    }

    fn is_function(self) -> bool {
        (0x70..=0x87).contains(&self.0)
    }

    fn parse(name: &str) -> Option<Self> {
        let name = name.to_ascii_uppercase();
        if name == "SPACE" {
            return Some(Self(0x20));
        }
        if let [key @ (b'A'..=b'Z' | b'0'..=b'9')] = name.as_bytes() {
            return Some(Self(*key));
        }
        let number: u8 = name.strip_prefix('F')?.parse().ok()?;
        (1..=24).contains(&number).then(|| Self(0x6f + number))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            0x20 => f.write_str("Space"),
            _ if self.is_function() => write!(f, "F{}", self.0 - 0x6f),
            key => write!(f, "{}", char::from(key)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: Key,
}

impl Hotkey {
    pub const DEFAULT: &'static str = "Ctrl+Space";
}

impl FromStr for Hotkey {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let invalid = || format!("Invalid shortcut `{text}`. Use a form such as Ctrl+Space or off");
        let mut parts: Vec<_> = text.split('+').map(str::trim).collect();
        let key = parts.pop().and_then(Key::parse).ok_or_else(invalid)?;
        let mut hotkey = Self {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            key,
        };
        for part in parts {
            let held = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut hotkey.ctrl,
                "alt" | "option" => &mut hotkey.alt,
                "shift" => &mut hotkey.shift,
                "win" | "cmd" | "super" => &mut hotkey.win,
                _ => return Err(invalid()),
            };
            if std::mem::replace(held, true) {
                return Err(invalid());
            }
        }
        // A bare or shifted letter would swallow ordinary typing everywhere.
        if !(hotkey.ctrl || hotkey.alt || hotkey.win || key.is_function()) {
            return Err(invalid());
        }
        Ok(hotkey)
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
            (self.win, "Win+"),
        ] {
            if held {
                f.write_str(name)?;
            }
        }
        self.key.fmt(f)
    }
}

/// `off` disables the shortcut.
pub(super) struct HotkeySetting(pub Option<Hotkey>);

impl FromStr for HotkeySetting {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if text.trim().eq_ignore_ascii_case("off") {
            return Ok(Self(None));
        }
        text.parse().map(|hotkey| Self(Some(hotkey)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::UiSettings;

    #[test]
    fn shortcuts_round_trip_and_reject_keys_that_would_break_typing() {
        for (text, code) in [
            ("Ctrl+Space", 0x20),
            ("Ctrl+Alt+Shift+Win+K", b'K'),
            ("F9", 0x78),
            ("Alt+7", b'7'),
        ] {
            let hotkey: Hotkey = text.parse().unwrap();
            assert_eq!(hotkey.key.virtual_key(), code);
            assert_eq!(hotkey.to_string(), text);
        }
        assert_eq!(
            " control + space ".parse::<Hotkey>().unwrap().to_string(),
            "Ctrl+Space"
        );
        for bad in [
            "",
            "K",
            "Shift+K",
            "Ctrl+",
            "Ctrl+Ctrl+K",
            "Hyper+K",
            "F25",
            "Ctrl+F0",
        ] {
            assert!(bad.parse::<Hotkey>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_missing_setting_means_the_default_and_off_means_none() {
        let mut ui = UiSettings::default();
        assert_eq!(ui.shortcut().unwrap().unwrap().to_string(), Hotkey::DEFAULT);
        ui.hotkey = Some("Off".into());
        assert_eq!(ui.shortcut().unwrap(), None);
        ui.hotkey = Some("nonsense".into());
        assert!(ui.shortcut().is_err());
    }
}
