//! 利用者の設定。設定ディレクトリの `settings.toml` に保存する。

use std::fs;
use std::io;
use std::path::Path;

use crate::engine::{EngineConfig, Key};
use crate::shortcut::Shortcut;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// かなの入力中に打鍵が止まった所を、文節の区切りの手がかりにする。
    pub pause_marks: bool,
    /// 日本語入力で、何も入力していない時に英語を打ち始めたら (大文字、英語が続く記号、スペース)、直接入力に切り替える。
    pub leave_japanese_for_english: bool,
    /// 入力中にテキストパッド (文章を書いてから入力先へ流し込むエディター) を開くキー。
    pub textpad_shortcut: String,
    /// 入力中にカタカナにするキー。空なら使わない。
    pub katakana_shortcut: String,
    /// 入力中にひらがなにするキー。空なら使わない。
    pub hiragana_shortcut: String,
    /// 入力中に、候補を記号・絵文字・顔文字だけにするキー。空なら使わない。
    pub symbols_shortcut: String,
    /// 変換の先頭の候補を、言語モデル (zenz) で選び直す。モデルは、利用者が別にダウンロードする。
    pub neural_conversion: bool,
    /// 確定した変換を学習に記録する。無効の間も、覚えている候補は変換に使う。
    pub learning: bool,
    /// かなの入力中に、登録した語と覚えた語から、読みが前方一致するものを候補に出す。
    pub completions: bool,
    /// ほかのアプリがセキュア入力をオンにしたままで、日本語入力に切り替えられない間、画面に知らせる。
    pub secure_input_notice: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            pause_marks: true,
            leave_japanese_for_english: false,
            textpad_shortcut: "cmd+space".to_string(),
            katakana_shortcut: "cmd+i".to_string(),
            hiragana_shortcut: "cmd+u".to_string(),
            symbols_shortcut: "cmd+o".to_string(),
            neural_conversion: false,
            learning: true,
            completions: true,
            secure_input_notice: true,
        }
    }
}

impl Settings {
    /// ファイルが無ければ既定値を返す。手で書き換えたファイルも読むので、値の範囲もここで確かめる。
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let settings: Self =
            toml::from_str(&text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        settings
            .validate()
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message))?;
        Ok(settings)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // 書き込みの途中で終了しても、元のファイルが壊れないようにする。
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, toml::to_string_pretty(self).expect("settings serialize"))?;
        fs::rename(&temporary, path)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.textpad_shortcut()?;
        self.conversion_shortcuts()?;
        Ok(())
    }

    pub fn textpad_shortcut(&self) -> Result<Shortcut, String> {
        self.textpad_shortcut.parse()
    }

    /// 入力中の文字列の字種を変えるキーと、エンジンに渡すキー。使わないものは含めない。
    pub fn conversion_shortcuts(&self) -> Result<Vec<(Shortcut, Key)>, String> {
        [
            (&self.katakana_shortcut, Key::Katakana),
            (&self.hiragana_shortcut, Key::Hiragana),
            (&self.symbols_shortcut, Key::Symbols),
        ]
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, key)| Ok((text.parse()?, key)))
        .collect()
    }

    pub fn engine_config(&self) -> EngineConfig {
        EngineConfig {
            pause_mark_ms: if self.pause_marks { EngineConfig::default().pause_mark_ms } else { 0 },
            leave_japanese_for_english: self.leave_japanese_for_english,
            learning: self.learning,
            completions: self.completions,
            ..EngineConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let path = std::env::temp_dir().join("kayoiji-settings-missing/settings.toml");
        let settings = Settings::load(&path).expect("defaults");
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.engine_config().pause_mark_ms, 1000);
    }

    #[test]
    fn saved_settings_load_back() {
        // Arrange
        let path = std::env::temp_dir()
            .join(format!("kayoiji-settings-{}", std::process::id()))
            .join("settings.toml");
        let settings = Settings {
            pause_marks: false,
            leave_japanese_for_english: true,
            textpad_shortcut: "cmd+shift+e".to_string(),
            katakana_shortcut: "ctrl+i".to_string(),
            hiragana_shortcut: String::new(),
            symbols_shortcut: "ctrl+o".to_string(),
            neural_conversion: true,
            learning: false,
            completions: false,
            secure_input_notice: false,
        };

        // Act
        settings.save(&path).expect("saved");
        let loaded = Settings::load(&path).expect("loaded");

        // Assert
        assert_eq!(loaded, settings);
        assert_eq!(loaded.engine_config().pause_mark_ms, 0);
        assert!(loaded.engine_config().leave_japanese_for_english);
        assert!(!loaded.engine_config().completions);
        assert!(!loaded.engine_config().learning);
    }

    #[test]
    fn a_file_with_an_unreadable_shortcut_is_rejected() {
        // Arrange
        let path = std::env::temp_dir()
            .join(format!("kayoiji-settings-shortcut-{}", std::process::id()))
            .join("settings.toml");
        fs::create_dir_all(path.parent().expect("has parent")).expect("directory");
        fs::write(&path, "textpad_shortcut = \"e\"\n").expect("written");

        // Act
        let result = Settings::load(&path);

        // Assert
        assert_eq!(result.expect_err("rejected").kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_file_with_unknown_keys_still_loads() {
        // Arrange: 今の版に無い設定の項目が残っている
        let text = "sequence_timeout_ms = 350\nauto_switch = true\nneural_conversion = true\n";

        // Act
        let settings: Settings = toml::from_str(text).expect("valid");

        // Assert
        assert!(settings.neural_conversion);
        assert!(settings.pause_marks);
        assert!(!settings.engine_config().leave_japanese_for_english);
        assert!(settings.secure_input_notice);
        assert!(settings.engine_config().learning);
    }

    #[test]
    fn an_empty_conversion_shortcut_is_not_used() {
        // Arrange
        let settings = Settings {
            katakana_shortcut: "ctrl+i".to_string(),
            hiragana_shortcut: String::new(),
            ..Settings::default()
        };

        // Act
        let shortcuts = settings.conversion_shortcuts().expect("valid");

        // Assert
        let expected = [("ctrl+i", Key::Katakana), ("cmd+o", Key::Symbols)];
        assert_eq!(shortcuts, expected.map(|(text, key)| (text.parse().expect("valid"), key)));
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn an_unreadable_shortcut_is_rejected() {
        let unreadable_shortcut = Settings {
            textpad_shortcut: "e".to_string(),
            ..Settings::default()
        };
        assert!(unreadable_shortcut.validate().is_err());
        let unreadable_conversion_shortcut = Settings {
            symbols_shortcut: "o".to_string(),
            ..Settings::default()
        };
        assert!(unreadable_conversion_shortcut.validate().is_err());
        assert!(Settings::default().validate().is_ok());
    }
}
