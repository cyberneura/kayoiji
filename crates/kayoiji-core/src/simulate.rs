//! エンジンを、入力先のテキストを模した文字列に対して動かす。テストと CLI から使う。

use crate::engine::{Engine, Key, Output};

/// `{wait}` で空ける時間。打鍵が止まったとみなす時間 (`EngineConfig::pause_mark_ms`) より長くする。
const WAIT_MS: u64 = 1500;

pub struct Simulator {
    pub engine: Engine,
    /// 入力先に見えているテキスト。確定済みのテキストに未確定文字列を続けたもの。
    pub text: String,
    /// 確定済みのテキスト。
    pub committed: String,
    /// 打鍵の間隔。
    pub interval_ms: u64,
    time_ms: u64,
}

impl Simulator {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            text: String::new(),
            committed: String::new(),
            interval_ms: 50,
            time_ms: 0,
        }
    }

    pub fn clear(&mut self) {
        self.engine.reset();
        self.text.clear();
        self.committed.clear();
    }

    pub fn wait(&mut self, duration_ms: u64) {
        self.advance(duration_ms);
    }

    pub fn press(&mut self, key: Key) {
        self.advance(self.interval_ms);
        let output = self.engine.handle(key, self.time_ms);
        self.apply(output, Some(key));
    }

    /// 候補ウインドウに出ている、ここまでの変換の結果の `index` 番目の文節をクリックする。
    pub fn click(&mut self, index: usize) {
        self.advance(self.interval_ms);
        let view = self.engine.view();
        if let Some(output) = self.engine.retype_clause(index, (view.composition, &view.live), self.time_ms) {
            self.apply(output, None);
        }
    }

    fn advance(&mut self, duration_ms: u64) {
        self.time_ms += duration_ms;
    }

    fn apply(&mut self, output: Output, key: Option<Key>) {
        self.committed.push_str(&output.commit);
        if !output.consumed {
            match key {
                Some(Key::Char(c)) => self.committed.push(c),
                Some(Key::Space) => self.committed.push(' '),
                Some(Key::Enter) => self.committed.push('\n'),
                Some(Key::Tab) => self.committed.push('\t'),
                Some(Key::Backspace) => {
                    self.committed.pop();
                }
                _ => {}
            }
        }
        self.text = format!("{}{}", self.committed, output.preedit);
    }

    /// 打鍵の列を順に入力する。空白は変換・区切りのキー、改行は Enter として扱う。
    /// `{enter}` `{esc}` `{bs}` `{tab}` `{stab}` (Shift + Tab) `{up}` `{down}` `{left}` `{right}` `{home}` `{end}` `{sleft}` `{sright}` (Shift + 矢印)
    /// `{henkan}` `{muhenkan}` `{en}` `{kata}` `{hira}` `{sym}` `{forget}` `{other}` で特殊キーを、`{wait}` で打鍵の間隔を空けることを表す。
    pub fn run(&mut self, script: &str) {
        let mut rest = script;
        while let Some(c) = rest.chars().next() {
            if c == '{' {
                if let Some(end) = rest.find('}') {
                    let name = &rest[1..end];
                    rest = &rest[end + 1..];
                    match special_key(name) {
                        Some(key) => self.press(key),
                        None if name == "wait" => self.wait(WAIT_MS),
                        None => panic!("unknown key name: {{{name}}}"),
                    }
                    continue;
                }
            }
            rest = &rest[c.len_utf8()..];
            self.press(match c {
                ' ' => Key::Space,
                '\n' => Key::Enter,
                other => Key::Char(other),
            });
        }
    }
}

fn special_key(name: &str) -> Option<Key> {
    Some(match name {
        "enter" => Key::Enter,
        "esc" => Key::Escape,
        "bs" => Key::Backspace,
        "tab" => Key::Tab,
        "stab" => Key::ShiftTab,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "sleft" => Key::ShiftLeft,
        "sright" => Key::ShiftRight,
        "henkan" => Key::Henkan,
        "muhenkan" => Key::Muhenkan,
        "en" => Key::ForceEnglish,
        "kata" => Key::Katakana,
        "hira" => Key::Hiragana,
        "sym" => Key::Symbols,
        "forget" => Key::Forget,
        "other" => Key::Other,
        _ => return None,
    })
}
