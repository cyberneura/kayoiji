//! 設定に書くキーの組み合わせ (`cmd+space` など)。

use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutKey {
    Space,
    Return,
    /// 英字は小文字、それ以外はキーの文字のまま。
    Char(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
    pub key: ShortcutKey,
}

impl FromStr for Shortcut {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || format!("キーの組み合わせ「{text}」が読めません (例: cmd+space、cmd+shift+e)");
        let mut shortcut = Shortcut {
            command: false,
            shift: false,
            option: false,
            control: false,
            key: ShortcutKey::Space,
        };
        let parts: Vec<String> = text.split('+').map(|part| part.trim().to_ascii_lowercase()).collect();
        let (key, modifiers) = parts.split_last().ok_or_else(invalid)?;
        for modifier in modifiers {
            let flag = match modifier.as_str() {
                "cmd" | "command" => &mut shortcut.command,
                "shift" => &mut shortcut.shift,
                "opt" | "option" | "alt" => &mut shortcut.option,
                "ctrl" | "control" => &mut shortcut.control,
                _ => return Err(invalid()),
            };
            *flag = true;
        }
        shortcut.key = match key.as_str() {
            "space" => ShortcutKey::Space,
            "return" | "enter" => ShortcutKey::Return,
            other => {
                let mut chars = other.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if c.is_ascii_graphic() => ShortcutKey::Char(c),
                    _ => return Err(invalid()),
                }
            }
        };
        // 修飾キーの無い組み合わせにすると、そのキーで文字を打てなくなる。Shift だけでも大文字が打てなくなる。
        if !(shortcut.command || shortcut.option || shortcut.control) {
            return Err(format!("「{text}」には Cmd、Option、Ctrl のどれかを含めてください"));
        }
        Ok(shortcut)
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [
            (self.control, "ctrl"),
            (self.option, "option"),
            (self.shift, "shift"),
            (self.command, "cmd"),
        ] {
            if on {
                write!(f, "{name}+")?;
            }
        }
        match self.key {
            ShortcutKey::Space => write!(f, "space"),
            ShortcutKey::Return => write!(f, "return"),
            ShortcutKey::Char(c) => write!(f, "{c}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_and_a_key_are_read_in_any_case() {
        let shortcut: Shortcut = "Cmd+Shift+E".parse().expect("valid");
        assert!(shortcut.command && shortcut.shift && !shortcut.option && !shortcut.control);
        assert_eq!(shortcut.key, ShortcutKey::Char('e'));
        assert_eq!("cmd + space".parse::<Shortcut>().expect("valid").key, ShortcutKey::Space);
        assert_eq!(shortcut.to_string(), "shift+cmd+e");
    }

    #[test]
    fn a_shortcut_without_cmd_option_or_ctrl_is_rejected() {
        assert!("space".parse::<Shortcut>().is_err());
        assert!("shift+a".parse::<Shortcut>().is_err());
        assert!("cmd+hyper+a".parse::<Shortcut>().is_err());
        assert!("cmd+ab".parse::<Shortcut>().is_err());
        assert!("".parse::<Shortcut>().is_err());
    }
}
