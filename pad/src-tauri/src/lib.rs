//! KayoijiPad: Kayoiji のエンジンを、入力メソッドとして入れずに試すためのテキストエリア。
//!
//! テキストエリアの打鍵をエンジンへ渡し、確定する文字列と未確定文字列を返す。
//! OS の入力メソッドは経由しない。

mod input_source;

use std::error::Error;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use kayoiji_core::engine::{Engine, EngineConfig, Key, Output, View};
use kayoiji_core::learning::Learning;
use kayoiji_core::resources::open_engine;
use serde::{Deserialize, Serialize};
use tauri::path::BaseDirectory;
use tauri::{App, Manager, State};

/// 辞書があるディレクトリを差し替える環境変数。開発時に使う。
const DATA_DIR_VARIABLE: &str = "KAYOIJI_DATA_DIR";

struct PadState {
    engine: Mutex<Engine>,
    /// 打鍵の時刻の基準。
    started: Instant,
}

impl PadState {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

/// テキストエリアから届くキー。
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
enum PadKey {
    Char(char),
    Space,
    Enter,
    Backspace,
    Escape,
    Tab,
    Up,
    Down,
    Left,
    Right,
    ShiftLeft,
    ShiftRight,
    Henkan,
    Muhenkan,
    ForceEnglish,
    Katakana,
    Hiragana,
    Symbols,
}

impl From<PadKey> for Key {
    fn from(key: PadKey) -> Self {
        match key {
            PadKey::Char(c) => Key::Char(c),
            PadKey::Space => Key::Space,
            PadKey::Enter => Key::Enter,
            PadKey::Backspace => Key::Backspace,
            PadKey::Escape => Key::Escape,
            PadKey::Tab => Key::Tab,
            PadKey::Up => Key::Up,
            PadKey::Down => Key::Down,
            PadKey::Left => Key::Left,
            PadKey::Right => Key::Right,
            PadKey::ShiftLeft => Key::ShiftLeft,
            PadKey::ShiftRight => Key::ShiftRight,
            PadKey::Henkan => Key::Henkan,
            PadKey::Muhenkan => Key::Muhenkan,
            PadKey::ForceEnglish => Key::ForceEnglish,
            PadKey::Katakana => Key::Katakana,
            PadKey::Hiragana => Key::Hiragana,
            PadKey::Symbols => Key::Symbols,
        }
    }
}

#[derive(Serialize)]
struct PadResponse {
    consumed: bool,
    commit: String,
    preedit: String,
    /// 未確定文字列の中で、候補を選んでいる (または打ち直している) 文節の範囲 (先頭からの文字数と長さ)。
    focus: Option<(usize, usize)>,
    /// 未確定文字列の中の、キャレットの位置 (先頭からの文字数)。文節を打ち直している間だけ入る。
    caret: Option<usize>,
    view: View,
}

#[derive(Serialize)]
struct PadReset {
    /// 確定した文字列。表示していた未確定文字列と同じとは限らない (何も打っていない文節の打ち直しは、
    /// 打ち直す前の変換で確定する)。
    committed: String,
    view: View,
}

fn response(engine: &Engine, output: Output) -> PadResponse {
    PadResponse {
        consumed: output.consumed,
        commit: output.commit,
        preedit: output.preedit,
        focus: output.focus,
        caret: output.caret,
        view: engine.view(),
    }
}

#[tauri::command]
fn pad_key(state: State<'_, PadState>, key: PadKey) -> PadResponse {
    let now = state.now();
    let mut engine = state.engine.lock().expect("engine lock");
    let output = engine.handle(key.into(), now);
    response(&engine, output)
}

/// 未確定文字列を、表示されているとおりに確定したことにする。カーソルを動かした時に呼ぶ。
/// `reason` は、画面側で確定のきっかけになった操作。意図しない確定の原因を調べるために記録する。
#[tauri::command]
fn pad_reset(state: State<'_, PadState>, reason: String) -> PadReset {
    let mut engine = state.engine.lock().expect("engine lock");
    let committed = engine.commit_composition();
    if !committed.is_empty() {
        eprintln!("kayoiji-pad: committed {} characters ({reason})", committed.chars().count());
    }
    PadReset {
        committed,
        view: engine.view(),
    }
}

/// OS の入力メソッドが有効かどうか。有効な間は、テキストエリアの入力を OS に任せる。
#[tauri::command]
fn pad_system_input_method() -> bool {
    input_source::input_method_active()
}

fn data_dir(app: &App) -> tauri::Result<PathBuf> {
    match std::env::var_os(DATA_DIR_VARIABLE) {
        Some(directory) => Ok(PathBuf::from(directory)),
        None => app.path().resolve("data", BaseDirectory::Resource),
    }
}

fn setup(app: &mut App) -> Result<(), Box<dyn Error>> {
    // 試し打ちの結果を、入力メソッド本体の学習内容に混ぜない。
    let engine = open_engine(&data_dir(app)?, Learning::in_memory(), EngineConfig::default())?;
    app.manage(PadState {
        engine: Mutex::new(engine),
        started: Instant::now(),
    });
    Ok(())
}

pub fn run() {
    tauri::Builder::default()
        .setup(setup)
        .invoke_handler(tauri::generate_handler![pad_key, pad_reset, pad_system_input_method])
        .run(tauri::generate_context!())
        .expect("error while running KayoijiPad");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_arrive_as_tagged_json() {
        // Arrange
        let json = r#"[{"type":"char","value":"a"},{"type":"space"},{"type":"shift_left"},{"type":"henkan"}]"#;

        // Act
        let keys: Vec<PadKey> = serde_json::from_str(json).expect("valid keys");
        let keys: Vec<Key> = keys.into_iter().map(Key::from).collect();

        // Assert
        assert_eq!(keys, [Key::Char('a'), Key::Space, Key::ShiftLeft, Key::Henkan]);
    }

    #[test]
    fn unknown_key_names_are_rejected() {
        assert!(serde_json::from_str::<PadKey>(r#"{"type":"other"}"#).is_err());
        assert!(serde_json::from_str::<PadKey>(r#"{"type":"char","value":"ab"}"#).is_err());
    }
}
