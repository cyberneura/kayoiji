//! 入力の状態機械。
//!
//! 打鍵を 1 つずつ受け取り、入力先へ確定する文字列と、未確定文字列 (preedit) を返す。
//!
//! 状態は 4 つ。
//! - `Idle`: 何も入力していない。文字のキーで `Composing` に入る。
//! - `Composing`: 打鍵をかなに変換して、未確定文字列として表示する。「かな」キーで、文節の区切りを付けられる。
//! - `Completing`: 入力中のかなに前方一致する、登録した語と覚えた語を選んでいる。`Composing` から Tab で入る。
//! - `Converting`: 変換候補を選んでいる。「かな」キーで、候補を選んでいる文節だけを打ち直せる (`Reentry`)。
//!
//! 直接入力 (`InputMode::Direct`) の間は、入力モードを切り替えるキー以外の打鍵をそのまま入力先へ通す。

use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::converter::{self, Candidate, Conversion, Converter, Hints, ENGLISH_WORD_CHARS};
use crate::emoji_search::{EmojiSearch, EmojiView};
use crate::kana::{is_kana, to_katakana};
use crate::learning::{is_made_of, Learning, Retain};
use crate::romaji::{kana_reading, RomajiTable};
use crate::user_dictionary::{Problem, UserWord, Watched};

/// 区切り直した範囲を 1 語として覚える時の、読みの長さの上限 (文字数)。前の文節を区切り直すと後ろの
/// 文節も変換し直されるので、文の大半が 1 つの範囲になることがある。それは語ではないので覚えない。
const PHRASE_MAX_CHARS: usize = 12;
/// 何も入力していない時に、「かな」をこの時間 (ミリ秒) の内に 2 度押したら、かよいじメニューを出す。
/// 「英数」の 2 度押しは使えない。「英数」では OS の英字のキーボード配列に切り替わるので、
/// 2 度目が入力メソッドに届かない。
pub const DOUBLE_PRESS_MS: u64 = 400;

/// この読みの候補に、絵文字モードに入る候補を置く。
const EMOJI_SEARCH_READING: &str = "えもじ";
const EMOJI_SEARCH_CANDIDATE: &str = "絵文字を探す";
/// 覚える語を作る、辞書の語の数の下限。辞書の 1 語を分けて選んだだけなら、辞書がすでに変換できる。
const PHRASE_MIN_WORDS: usize = 2;
/// 変換中に、候補の絞り込みを始めるキー。
const NARROW_KEY: char = '/';
/// 覚えておく、取り消した入力の数。
const CANCELLED_INPUTS: usize = 3;
/// 取り消した入力として覚える、読みの長さの下限 (文字数)。
const CANCELLED_MIN_CHARS: usize = 3;
/// かよいじメニューに出す、取り消した入力 1 つあたりの言い直しの候補の数。
const CORRECTIONS_PER_INPUT: usize = 4;
/// 確定した入力として覚える、読みの長さの下限 (文字数)。これより短い入力は打ち直す方が速く、覚えると、
/// 句読点や助詞だけの確定が、戻したい長い入力を上書きする。
const RECALLED_MIN_CHARS: usize = 3;
/// 補完を出し始める、入力中のかなの長さ (文字数)。
const COMPLETION_MIN_CHARS: usize = 2;
/// 一度に出す補完の数。
const COMPLETIONS: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineConfig {
    pub candidates_per_page: usize,
    /// 何も入力していない時に英語を打ち始めたら、直接入力に切り替える。
    /// 英語を打ち始めたとみなすのは、大文字の英字、英語が続く記号、スペース。入力中は切り替えない。
    pub leave_japanese_for_english: bool,
    /// かなの入力中に、打鍵がこの時間 (ミリ秒) 止まったら、そこを文節の区切りの手がかりにする。0 なら使わない。
    pub pause_mark_ms: u64,
    /// 確定した変換を学習に記録する。止めている間も、覚えている候補は変換に使い、明示的に忘れる操作は効く。
    pub learning: bool,
    /// かなの入力中に、登録した語と覚えた語から、読みが前方一致するものを候補に出す。
    pub completions: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            candidates_per_page: 9,
            leave_japanese_for_english: false,
            pause_mark_ms: 1000,
            learning: true,
            completions: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// 文字を入力するキー。空白は `Space` で渡す。
    Char(char),
    Space,
    Enter,
    Backspace,
    Escape,
    /// かなの入力中は、出ている補完を選ぶ。
    Tab,
    /// Shift + Tab。補完を選んでいる間は、前の補完。かなの入力中は何もしない。ほかの状態では `Tab` と同じ。
    ShiftTab,
    Up,
    Down,
    Left,
    Right,
    /// かなの入力中のキャレットを、先頭・末尾へ動かす。ほかの状態では `Other` と同じ。
    Home,
    End,
    /// Shift + 左矢印。変換中の文節を縮める。
    ShiftLeft,
    /// Shift + 右矢印。変換中の文節を伸ばす。
    ShiftRight,
    /// 変換キー (JIS 配列の「かな」)。直接入力なら、日本語入力にする。かなの入力中は、文節の区切りを付ける。
    /// 変換中は、候補を選んでいる文節を打ち直す。何も入力していない時に続けて 2 度押すと、かよいじメニューを出す。
    Henkan,
    /// 無変換キー (JIS 配列の「英数」)。直接入力にする。直接入力の時は何もしない。
    Muhenkan,
    /// 入力中の日本語を、打鍵したままの英字に戻す。
    ForceEnglish,
    Katakana,
    /// ひらがなにする。
    Hiragana,
    /// 候補を、記号・絵文字・顔文字だけにする。
    Symbols,
    /// 変換中に、選んでいる候補を学習から消す。
    Forget,
    /// カーソル移動やショートカットなど、入力位置が変わりうる操作。
    Other,
}

/// 打鍵の結果として、入力先に対して行うこと。`commit`、`preedit` の順に適用する。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Output {
    /// true なら、打鍵そのものは入力先へ渡さない。false なら、`commit` を書き込んだ後に渡す。
    pub consumed: bool,
    /// 入力先に確定する文字列。
    pub commit: String,
    /// 適用後の未確定文字列。空なら未確定文字列は無い。
    pub preedit: String,
    /// 未確定文字列の中で、候補を選んでいる (または打ち直している) 文節の範囲 (先頭からの文字数と長さ)。
    pub focus: Option<(usize, usize)>,
    /// 未確定文字列の中の、キャレットの位置 (先頭からの文字数)。`None` なら、`focus` の範囲を選択するか、
    /// `focus` も無ければ末尾に置く。文節を打ち直している間と、
    /// かなの途中にキャレットを動かした時は、打っている位置。
    pub caret: Option<usize>,
    /// 未確定文字列の文節ごとの長さ (文字数)。文節に分かれていなければ空。
    pub clauses: Vec<usize>,
}

/// 状態遷移 1 回分の結果。未確定文字列は、遷移後の状態から求める。
#[derive(Debug, Default)]
struct Step {
    consumed: bool,
    commit: String,
}

impl Step {
    fn pass() -> Self {
        Self::default()
    }

    fn consume() -> Self {
        Self {
            consumed: true,
            ..Self::default()
        }
    }

    fn commit(text: String) -> Self {
        Self {
            consumed: true,
            commit: text,
        }
    }

    /// `text` を確定してから、打鍵を入力先へ渡す。
    fn commit_and_pass(text: String) -> Self {
        Self {
            consumed: false,
            commit: text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InputMode {
    /// すべての打鍵を日本語として入力する。
    Japanese,
    /// 入力モードを切り替えるキー以外の打鍵を、そのまま入力先へ通す。
    Direct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Direct,
    Composing,
    Converting,
    /// 絵文字モード。`View::candidates` が一覧の絵文字、`View::emoji` がそのほかの内容。
    Emoji,
    /// かよいじメニュー。`View::candidates` が項目。
    Menu,
}

/// 候補ウインドウに表示する内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    pub input_mode: InputMode,
    pub mode: Mode,
    /// 入力中のかな。変換中は、候補を選んでいる文節の読み。
    pub reading: String,
    /// 表示中のページの候補。かなの入力中は、読みが前方一致する補完。
    pub candidates: Vec<String>,
    /// `candidates` の中で選択されている位置。補完は、Tab で選び始めるまで `None`。
    pub selected: Option<usize>,
    /// 変換中の `candidates` のそれぞれを、学習で覚えているかどうか。`Key::Forget` で消せる。絞り込み中とほかの状態では空。
    pub learned: Vec<bool>,
    /// かよいじメニューの `candidates` の中で、選ぶとかなの入力に戻る項目 (最後に確定した入力) の位置。
    pub recall: Option<usize>,
    pub page: usize,
    pub page_count: usize,
    pub emoji: Option<EmojiView>,
    /// 変換中の文節ごとの表記。文節を打ち直している間は、打っているかなを含む、文節ごとの表示。
    pub segments: Vec<String>,
    /// `segments` の中で、候補を選んでいる (または打ち直している) 文節。
    pub focus: Option<usize>,
    /// 絞り込み中の読み (かな)。絞り込んでいなければ `None`。
    pub narrowing: Option<String>,
    /// かなの入力中に区切りを付けた時の、ここまでの読みを変換した結果 (文節ごとの表記)。区切りが無ければ空。
    pub live: Vec<String>,
    /// 「かな」で付けた区切りがあるので、確定すると、かなではなく `live` のとおりに入る。
    /// 打鍵が止まって付いた手がかりだけの時は、`live` が出ていても false (かなのまま確定する)。
    pub commits_live: bool,
    /// `live` の文節を選んで打ち直している (`Engine::retype_clause`)。`segments` と `focus` に、その文節を出す。
    pub retyping: bool,
    /// 入力の番号。入力を始めた時と終えた時に変わる。遅れて届いた操作や表示を見分ける。
    pub composition: u64,
}

#[derive(Debug, Clone)]
struct ConvertingSegment {
    reading: String,
    candidates: Vec<Candidate>,
    selected: usize,
    /// 絵文字モードに入る候補 (「絵文字を探す」) の位置。
    emoji_search_at: Option<usize>,
    /// 英単語にかかる文節。読みが英字のままの単語を含むので、どの候補を選んでも、読みに結び付けて覚えない。
    /// 候補ごとの印 (`Candidate::learnable`) では、後から足した候補 (カタカナ、絞り込みの漢字) が覚えられてしまう。
    english: bool,
}

impl ConvertingSegment {
    fn surface(&self) -> &str {
        &self.candidates[self.selected].surface
    }

    fn opens_emoji_search(&self) -> bool {
        self.emoji_search_at == Some(self.selected)
    }

    /// 絵文字モードに入らずに確定する時の表記。「絵文字を探す」を選んでいれば、単語の「絵文字」にする。
    fn committed_surface(&self) -> &str {
        if self.opens_emoji_search() {
            return &self.candidates[0].surface;
        }
        self.surface()
    }
}

/// 候補の絞り込み。候補を選んでいる文節の候補を、打った読みで絞る。
#[derive(Debug, Clone)]
struct Narrowing {
    /// 読みの元になった打鍵。
    raw: String,
    candidates: Vec<Candidate>,
    selected: usize,
}

impl Narrowing {
    fn query(&self) -> String {
        RomajiTable::global().parse(&self.raw).display()
    }

    /// 絞り込みに使う読み。かなになっていない末尾の英字 (打ち始めの「y」) は除く。除かないと、
    /// 子音を 1 つ打つたびに候補が無くなる。
    fn reading(&self) -> String {
        let reading: String = RomajiTable::global()
            .parse(&self.raw)
            .finalize()
            .iter()
            .map(|segment| segment.out.as_str())
            .collect();
        reading.trim_end_matches(|c: char| c.is_ascii_alphabetic()).to_string()
    }
}

/// かなの入力中に付けた、文節の区切り。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mark {
    /// 区切りの位置 (打鍵列の先頭からのバイト数)。
    at: usize,
    /// 「かな」キーで付けた区切り。語はここをまたげず、ローマ字もここで切って読む。false なら、打鍵が止まった
    /// 位置に付けた手がかりで、またぐ語のコストを上げるだけ。
    hard: bool,
}

/// 打鍵列を、「かな」キーで付けた区切りで分けたもの。それぞれを別々にローマ字として読む。
fn pieces<'a>(raw: &'a str, marks: &[Mark]) -> Vec<(usize, &'a str)> {
    let mut pieces = Vec::new();
    let mut start = 0;
    for mark in marks.iter().filter(|mark| mark.hard && mark.at < raw.len()) {
        pieces.push((start, &raw[start..mark.at]));
        start = mark.at;
    }
    pieces.push((start, &raw[start..]));
    pieces
}

/// 区切りごとの、入力中の表示。最後の区切りだけは、かなになっていない末尾の打鍵をそのまま出す。
fn displayed_pieces(raw: &str, marks: &[Mark]) -> Vec<String> {
    let pieces = pieces(raw, marks);
    let last = pieces.len() - 1;
    pieces
        .into_iter()
        .enumerate()
        .map(|(index, (_, piece))| {
            if index == last {
                RomajiTable::global().parse(piece).display()
            } else {
                kana_reading(piece)
            }
        })
        .collect()
}

/// 区切りを反映した読み。確定する時のかな。
fn marked_reading(raw: &str, marks: &[Mark]) -> String {
    pieces(raw, marks).into_iter().map(|(_, piece)| kana_reading(piece)).collect()
}

/// 読みから作る表記。`Words` のほかは、英単語として読まず、文節にも区切らない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Words,
    Katakana,
    Hiragana,
    Symbols,
}

/// 変換する読みと、その前提。
struct Plan {
    reading: String,
    hints: Hints,
    /// 読みの中の英単語と、その始まりの位置 (文字数)。
    english: Vec<(usize, String)>,
    /// 読みの元になった打鍵。つないだかなは `reading` と同じになる。
    typed: Vec<Unit>,
}

#[derive(Debug, Clone)]
struct Converting {
    /// かなの元になった打鍵。
    raw: String,
    /// かなの入力中に付けた区切り。かなに戻った時に引き継ぐ。
    marks: Vec<Mark>,
    /// 文節。それぞれが 1 つ以上の候補を持つ。
    segments: Vec<ConvertingSegment>,
    /// 候補を選んでいる文節。
    focus: usize,
    /// 変換を始めた時の、文節の終わりの位置 (読みの先頭からの文字数)。
    /// 利用者が区切り直した範囲を知るために覚えておく。カタカナにする変換は、文節に区切らずに
    /// 始めるので空にする。そこから区切り直しても、変換器の区切りを直したことにはならない。
    converted_ends: Vec<usize>,
    /// 変換の前提にした区切り。文節を伸び縮みさせた時の後ろの変換と、変換の置き換えにも使う。
    hints: Hints,
    /// 読みの中の英単語と、その始まりの位置 (文字数)。文節を打ち直した時に、後ろの英単語を引き継ぐ。
    english: Vec<(usize, String)>,
    /// 読みの元になった打鍵。つないだかなは、読み全体と同じになる。文節の打鍵を英単語として読む時に使う。
    typed: Vec<Unit>,
    narrowing: Option<Narrowing>,
    /// 変換を始めてから、まだ打鍵が無い。この間だけ、変換をほかの手段で選んだものに置き換えられる
    /// (`Engine::prefer_conversion`)。カタカナにする変換、英単語を含む変換、文節を打ち直した変換では立てない。
    /// エンジンから取り出した時 (`take_composition`) にも落とす。
    untouched: bool,
    /// 変換を、ほかの手段で選んだものに置き換えた (`Engine::prefer_conversion`)。
    preferred: bool,
    /// この変換を始める前に、利用者が見てかなに戻した変換。
    rejected: Vec<String>,
    /// 変換を始めてから学習を忘れた、表記と語の `(読み, 表記)`。忘れる前に作った候補がほかの文節に残っているので、
    /// 選び直さずに確定した時に、覚え直さない。
    forgotten: Vec<(String, String)>,
}

impl Converting {
    /// 読み全体。
    fn reading(&self) -> String {
        self.segments.iter().map(|segment| segment.reading.as_str()).collect()
    }

    /// 未確定文字列に出す、文節の表記。絞り込み中は、絞った候補で選んでいるものを出す。
    fn shown_surface(&self, index: usize) -> &str {
        if index == self.focus {
            if let Some(narrowing) = &self.narrowing {
                if let Some(candidate) = narrowing.candidates.get(narrowing.selected) {
                    return &candidate.surface;
                }
            }
        }
        self.segments[index].surface()
    }

    fn shown_surfaces(&self) -> Vec<String> {
        (0..self.segments.len())
            .map(|index| self.shown_surface(index).to_string())
            .collect()
    }

    fn display(&self) -> String {
        self.shown_surfaces().concat()
    }

    /// 絵文字モードに入らずに確定する時の文字列。絞り込み中は、表示している候補で確定する。
    fn committed_text(&self) -> String {
        (0..self.segments.len())
            .map(|index| match &self.narrowing {
                Some(narrowing) if index == self.focus && !narrowing.candidates.is_empty() => {
                    self.shown_surface(index)
                }
                _ => self.segments[index].committed_surface(),
            })
            .collect()
    }

    /// 「絵文字を探す」を選んでいたら、単語の「絵文字」を選び直す。絵文字モードに入らずに確定する前に呼ぶ。
    fn decline_emoji_search(&mut self) {
        for segment in &mut self.segments {
            if segment.opens_emoji_search() {
                segment.selected = 0;
            }
        }
    }

    fn focused(&mut self) -> &mut ConvertingSegment {
        &mut self.segments[self.focus]
    }

    /// 利用者が区切り直した範囲を返す。範囲は、文節ごとの読みと表記の並びと、変換を始めた時の
    /// 文節をまたいでまとめたかどうか。
    ///
    /// 変換を始めた時の区切りと今の区切りが一致する位置で全体を分け、その間の区切りが変わっている
    /// 部分を 1 つの範囲にする。「かよいじ」を「かよい」「じ」に分けて確定したなら、「かよいじ」が範囲になる。
    fn regrouped(&self) -> Vec<(Vec<(String, String)>, bool)> {
        let mut groups = Vec::new();
        let mut group_start = 0;
        let mut begin = 0;
        let mut end = 0;
        for (index, segment) in self.segments.iter().enumerate() {
            end += segment.reading.chars().count();
            if !self.converted_ends.contains(&end) {
                continue;
            }
            let group = &self.segments[group_start..=index];
            let merged = self.converted_ends.iter().any(|&converted| begin < converted && converted < end);
            // 覚えない候補 (Cmd+O の記号など) を選んだ文節を含む範囲は、語としても覚えない。
            let learnable = group.iter().all(|segment| segment.candidates[segment.selected].learnable);
            if (group.len() > 1 || merged) && learnable {
                groups.push((group, merged));
            }
            group_start = index + 1;
            begin = end;
        }
        groups
            .into_iter()
            .map(|(group, merged)| {
                let segments = group
                    .iter()
                    .map(|segment| (segment.reading.clone(), segment.surface().to_string()))
                    .collect();
                (segments, merged)
            })
            .collect()
    }

    /// 候補を選んでいる文節の、表示の中での範囲 (先頭からの文字数と長さ)。
    fn focus_range(&self) -> (usize, usize) {
        let start = (0..self.focus)
            .map(|index| self.shown_surface(index).chars().count())
            .sum();
        (start, self.shown_surface(self.focus).chars().count())
    }

    /// 絞り込む前の候補と、その中で選んでいる位置。候補は、候補を選んでいる文節の候補から
    /// 「絵文字を探す」を除いたもの。「絵文字を探す」を選んでいたら、先頭を選ぶ。
    fn unnarrowed(&self) -> (Vec<Candidate>, usize) {
        let segment = &self.segments[self.focus];
        let candidates = segment
            .candidates
            .iter()
            .enumerate()
            .filter(|(index, _)| segment.emoji_search_at != Some(*index))
            .map(|(_, candidate)| candidate.clone())
            .collect();
        let selected = match segment.emoji_search_at {
            Some(at) if at == segment.selected => 0,
            Some(at) if at < segment.selected => segment.selected - 1,
            _ => segment.selected,
        };
        (candidates, selected)
    }

    /// 絞り込みを始める。読みを打つまでは、選んでいる候補を変えない。
    fn start_narrowing(&mut self) {
        let (candidates, selected) = self.unnarrowed();
        self.narrowing = Some(Narrowing {
            raw: String::new(),
            candidates,
            selected,
        });
    }

    /// 絞り込みで選んだ候補を、文節の候補として選び、絞り込みを終える。
    /// 文節の候補に無い (絞り込みで足した漢字の) 候補は、文節の候補の末尾に足す。
    fn finish_narrowing(&mut self) -> bool {
        let Some(narrowing) = self.narrowing.take() else {
            return false;
        };
        let Some(chosen) = narrowing.candidates.into_iter().nth(narrowing.selected) else {
            return false;
        };
        let segment = &mut self.segments[self.focus];
        segment.selected = match segment
            .candidates
            .iter()
            .position(|candidate| candidate.surface == chosen.surface)
        {
            Some(index) => index,
            None => {
                segment.candidates.push(chosen);
                segment.candidates.len() - 1
            }
        };
        true
    }
}

/// 変換中の文節の打ち直し。打ち直す文節の前後は、変換した時のまま表示する。
#[derive(Debug, Clone)]
struct Reentry {
    /// 打ち直す前の変換。打ち直しをやめた時に戻る。打ち直す文節は `focus`。
    original: Converting,
}

impl Reentry {
    fn before(&self) -> &[ConvertingSegment] {
        &self.original.segments[..self.original.focus]
    }

    fn after(&self) -> &[ConvertingSegment] {
        &self.original.segments[self.original.focus + 1..]
    }
}

/// ここまでの変換の結果 (`Composing::live`) の 1 文節。
#[derive(Debug, Clone)]
struct LiveClause {
    /// 読みの長さ (文字数)。
    chars: usize,
    surface: String,
}

/// かなの入力中の、文節の打ち直し。ここまでの変換の結果を見て選んだ文節の分だけを、打ち直す。
#[derive(Debug, Clone)]
struct Retype {
    /// 打ち直す前の入力。打ち直しをやめた時に戻る。`live` は、打ち直す文節を選んだ時のもの。
    original: Composing,
    /// 打ち直す文節の、`original.live` の中の位置。
    index: usize,
    /// 打ち直す文節の前と後ろの打鍵。
    before: Keystrokes,
    after: Keystrokes,
}

impl Retype {
    /// 打ち直した打鍵を元の位置に入れた、打鍵列と区切り。打ち直した文節は、前後の文節とつなげない。
    fn joined(&self, typed: &str, marks: &[Mark]) -> Keystrokes {
        let start = self.before.raw.len();
        let end = start + typed.len();
        let mut joined = self.before.marks.clone();
        joined.push(Mark { at: start, hard: true });
        joined.extend(marks.iter().map(|mark| Mark { at: start + mark.at, ..*mark }));
        // 後ろに文節が無くても、区切りを付ける。付けないと、文節が 1 つの入力では区切りが無くなって、変換の結果が消える。
        joined.push(Mark { at: end, hard: true });
        joined.extend(self.after.marks.iter().map(|mark| Mark { at: end + mark.at, ..*mark }));
        joined.retain(|mark| mark.at > 0);
        joined.sort_by_key(|mark| (mark.at, !mark.hard));
        joined.dedup_by_key(|mark| mark.at);
        Keystrokes {
            raw: format!("{}{typed}{}", self.before.raw, self.after.raw),
            marks: joined,
        }
    }
}

/// 打鍵列の一部と、その中の区切り (この打鍵列の先頭からの位置)。
#[derive(Debug, Clone, Default)]
struct Keystrokes {
    raw: String,
    marks: Vec<Mark>,
}

/// 打鍵列を、読みの `begin` 文字目より前と、`end` 文字目より後ろに分ける。`typed` は打鍵列の全体の組 (`Plan::typed`)。
/// 分ける位置が組の途中に来たら、その組を、分かれた読みに替える。
fn split_keystrokes(raw: &str, marks: &[Mark], typed: &[Unit], begin: usize, end: usize) -> (Keystrokes, Keystrokes) {
    let (cut, _, head, _) = cut_units(typed, begin);
    let before = Keystrokes {
        raw: format!("{}{head}", &raw[..cut]),
        marks: marks.iter().filter(|mark| mark.at <= cut).copied().collect(),
    };
    let (_, cut, _, tail) = cut_units(typed, end);
    let after = Keystrokes {
        raw: format!("{tail}{}", &raw[cut..]),
        marks: marks
            .iter()
            .filter(|mark| mark.at >= cut)
            .map(|mark| Mark { at: mark.at - cut + tail.len(), ..*mark })
            .collect(),
    };
    (before, after)
}

/// 変換し直した結果 `live` のうち、打ち直した文節の前後を、打ち直す前の表記に戻す。変換し直すと、触っていない文節の
/// 表記まで変わることがある。
fn keep_clauses_around(live: &mut Vec<LiveClause>, before: &[LiveClause], after: &[LiveClause]) {
    let chars = |clauses: &[LiveClause]| -> usize { clauses.iter().map(|clause| clause.chars).sum() };
    let (begin, end) = (chars(before), chars(live).saturating_sub(chars(after)));
    // 打ち直した文節の前後には区切りがあるので、文節はそこをまたがない。
    let (mut at, mut head, mut middle) = (0, Vec::new(), Vec::new());
    let mut tail = Vec::new();
    for clause in live.drain(..) {
        let part = match at {
            _ if at < begin => &mut head,
            _ if at < end => &mut middle,
            _ => &mut tail,
        };
        at += clause.chars;
        part.push(clause);
    }
    // 英単語の前後の空白は、隣の文節で決まるので、作り直したものを使う。
    let kept = |old: &[LiveClause], new: Vec<LiveClause>| -> Vec<LiveClause> {
        let same = old.iter().map(|clause| clause.surface.trim()).eq(new.iter().map(|clause| clause.surface.trim()));
        if same { new } else { old.to_vec() }
    };
    live.extend(kept(before, head));
    live.append(&mut middle);
    live.extend(kept(after, tail));
}

/// 読みの `at` 文字目で組の列を分ける位置。戻り値は、そのまま残せる打鍵の終わりと始まり (バイト数) と、その間の打鍵の
/// 代わりに前と後ろに置く読み。
fn cut_units(units: &[Unit], at: usize) -> (usize, usize, String, String) {
    let (mut chars, mut bytes, mut count) = (0, 0, 0);
    let (mut head, mut tail) = (String::new(), String::new());
    let mut next = 0;
    while let Some(unit) = units.get(count).filter(|_| chars < at) {
        next = bytes + unit.raw.len();
        let length = unit.out.chars().count();
        if chars + length > at {
            let split = |(offset, _)| unit.out.split_at(offset);
            let (left, right) = unit.out.char_indices().nth(at - chars).map_or((unit.out.as_str(), ""), split);
            (head, tail) = (left.to_string(), right.to_string());
            break;
        }
        chars += length;
        bytes = next;
        count += 1;
    }
    // 後ろの打鍵とつながって読まれていた組 (`tta` の「っ」) は、切り離しても読みが変わらないように、かなに替える。
    // 替えた組につながって読まれていた組 (`ttta` の 1 つ目の「っ」) も、続けて替える。
    for unit in units[..count].iter().rev().take_while(|unit| kana_reading(&unit.raw) != unit.out) {
        bytes -= unit.raw.len();
        head.insert_str(0, &unit.out);
    }
    (bytes, next, head, tail)
}

#[derive(Debug, Clone, Default)]
struct Composing {
    /// 打鍵列。文節を打ち直した変換から戻った時は、かなが混ざる。
    raw: String,
    /// 文節の区切り。位置の昇順。
    marks: Vec<Mark>,
    /// 最後に文字か区切りを打った時刻。
    last_key_ms: Option<u64>,
    /// 変換中の文節を打ち直しているなら、その変換。`raw` は、打ち直している文節の分だけ。
    reentry: Option<Box<Reentry>>,
    /// ここまでの変換の結果の文節を打ち直しているなら、その前後。`raw` は、打ち直している文節の分だけ。
    /// `reentry` と同時には使わない。
    retype: Option<Box<Retype>>,
    /// 区切りを付けた時の、ここまでの読みを変換した結果。
    live: Vec<LiveClause>,
    /// この入力で、利用者が見てかなに戻した変換。
    rejected: Vec<String>,
    /// かよいじメニューで確定した入力から戻したまま、まだ打鍵が無い。
    restored: bool,
    /// キャレットの位置 (打鍵列の先頭からのバイト数)。末尾にある時は `None`。文節の区切りと同じ位置なら、区切りの後ろ。
    cursor: Option<usize>,
    /// キャレットを動かしてから、まだ文字を打っていない。キャレットの手前は、もう打ち終えたローマ字として扱う。
    cursor_moved: bool,
}

/// ローマ字 1 組分の打鍵と、そのかな。キャレットはこの単位で動く。ローマ字として読めない英字は、1 文字で 1 組。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unit {
    raw: String,
    out: String,
}

impl Unit {
    fn literal(raw: &str) -> Self {
        Self {
            raw: raw.to_string(),
            out: raw.to_string(),
        }
    }

    /// 打鍵を、読みそのものに替えたもの。前後に何が来ても読みが変わらない。
    fn fixed(&self) -> Self {
        Self::literal(&self.out)
    }

    /// 「かな」キーで付けた区切り。打鍵も読みも空。
    fn boundary() -> Self {
        Self::literal("")
    }

    fn is_boundary(&self) -> bool {
        self.raw.is_empty()
    }

    fn is_kana(&self) -> bool {
        !self.out.is_ascii()
    }
}

fn units(raw: &str) -> Vec<Unit> {
    let parsed = RomajiTable::global().parse(raw);
    let pending = parsed.pending.chars().map(|c| Unit::literal(&c.to_string())).collect::<Vec<_>>();
    let read = parsed.segments.into_iter().map(|segment| Unit {
        raw: segment.raw,
        out: segment.out,
    });
    read.chain(pending).collect()
}

fn joined_raw(units: &[Unit]) -> String {
    units.iter().map(|unit| unit.raw.as_str()).collect()
}

fn joined_out(units: &[Unit]) -> String {
    units.iter().map(|unit| unit.out.as_str()).collect()
}

/// 確定する時の読み (`kana_reading`) の組。末尾の `n` は「ん」にする。
fn settled_units(raw: &str) -> Vec<Unit> {
    let read = RomajiTable::global().parse(raw).finalize().into_iter();
    read.map(|segment| Unit { raw: segment.raw, out: segment.out }).collect()
}

/// 打鍵列の全体の、確定する時の読みの組。「かな」キーの区切りごとに読み、間に `Unit::boundary` を挟む。
fn settled_pieces(raw: &str, marks: &[Mark]) -> Vec<Unit> {
    let mut read = Vec::new();
    for (start, piece) in pieces(raw, marks) {
        if start > 0 {
            read.push(Unit::boundary());
        }
        read.extend(settled_units(piece));
    }
    read
}

/// 読みの `begin..end` (文字数) の元になった組。範囲の端が組の途中に来たら、その組は、範囲に入る分の読みに替える。
fn units_between(units: &[Unit], begin: usize, end: usize) -> Vec<Unit> {
    let mut found = Vec::new();
    let mut start = 0;
    for unit in units {
        if start > end {
            break;
        }
        let next = start + unit.out.chars().count();
        if begin <= start && next <= end {
            found.push(unit.clone());
        } else if start < end && begin < next {
            let part: String = unit.out.chars().take(end - start).skip(begin.saturating_sub(start)).collect();
            found.push(Unit::literal(&part));
        }
        start = next;
    }
    found
}

/// 打鍵列を `at` で 2 つに分けて、それぞれの組を返す。組の途中で分けた時は、分かれた打鍵を 1 文字ずつの組にする。
fn split_units(raw: &str, at: usize) -> (Vec<Unit>, Vec<Unit>) {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let mut start = 0;
    for unit in units(raw) {
        let end = start + unit.raw.len();
        if end <= at {
            left.push(unit);
        } else if start >= at {
            right.push(unit);
        } else {
            left.extend(unit.raw[..at - start].chars().map(|c| Unit::literal(&c.to_string())));
            right.extend(unit.raw[at - start..].chars().map(|c| Unit::literal(&c.to_string())));
        }
        start = end;
    }
    (left, right)
}

fn romaji_display(raw: &str) -> String {
    RomajiTable::global().parse(raw).display()
}

impl Composing {
    fn typing(c: char, time_ms: u64) -> Self {
        Self {
            raw: c.to_string(),
            last_key_ms: Some(time_ms),
            ..Self::default()
        }
    }

    /// 入力中のかなの表示。
    fn kana(&self) -> String {
        displayed_pieces(&self.raw, &self.marks).concat()
    }

    /// 未確定文字列。文節を打ち直している間は、前後の文節の表記で挟む。
    fn display(&self) -> String {
        match &self.reentry {
            Some(reentry) => {
                let surfaces = |segments: &[ConvertingSegment]| -> String {
                    segments.iter().map(ConvertingSegment::surface).collect()
                };
                format!("{}{}{}", surfaces(reentry.before()), self.kana(), surfaces(reentry.after()))
            }
            None => match self.kana_around() {
                Some((before, after)) => format!("{before}{}{after}", self.kana()),
                None => self.kana(),
            },
        }
    }

    /// 確定する時に入る、ここまでの変換の結果。「かな」で区切りを付けていなければ `None`。
    /// 打鍵が止まって付いた手がかりは、利用者が付けたものではないので、かなのまま確定する。
    fn live_text(&self) -> Option<String> {
        let marked = self.marks.iter().any(|mark| mark.hard);
        (marked && !self.live.is_empty()).then(|| self.live_surfaces().concat())
    }

    fn live_surfaces(&self) -> Vec<String> {
        self.live.iter().map(|clause| clause.surface.clone()).collect()
    }

    /// 文節を打ち直している時の、前後のかな。未確定文字列は、打ち直す前と同じく、かなで出す。
    fn kana_around(&self) -> Option<(String, String)> {
        let retype = self.retype.as_ref()?;
        let Keystrokes { raw, marks } = &retype.after;
        Some((marked_reading(&retype.before.raw, &retype.before.marks), displayed_pieces(raw, marks).concat()))
    }

    /// 確定する時の文字列。区切りを付けていれば、ここまでの変換の結果。かなになっていない末尾の `n` は「ん」にする。
    fn committed_text(&self) -> String {
        let kana = marked_reading(&self.raw, &self.marks);
        match &self.reentry {
            // 何も打っていない打ち直しは、打ち直す前の変換で確定する。表示のとおりに確定すると、その文節が消える。
            Some(reentry) if self.raw.is_empty() => reentry.original.committed_text(),
            Some(reentry) => {
                let surfaces = |segments: &[ConvertingSegment]| -> String {
                    segments.iter().map(ConvertingSegment::committed_surface).collect()
                };
                format!("{}{kana}{}", surfaces(reentry.before()), surfaces(reentry.after()))
            }
            None => self.live_text().unwrap_or(kana),
        }
    }

    /// 打鍵のほかの理由 (入力先の切り替え、ショートカット、入力モードの切り替え) で確定する時の文字列。
    /// 表示のとおりに確定する。何も打っていない打ち直しは、打ち直す前の変換で確定する。
    /// 区切りを付けていれば、候補ウインドウに出している、ここまでの変換の結果で確定する。
    fn settled_text(&self) -> String {
        match &self.reentry {
            Some(reentry) if self.raw.is_empty() => reentry.original.committed_text(),
            Some(_) => self.display(),
            None => self.live_text().unwrap_or_else(|| self.display()),
        }
    }

    /// 未確定文字列の文節ごとの表示。文節に分かれていなければ 1 つ。
    fn shown_clauses(&self) -> Vec<String> {
        let mut clauses: Vec<String> = Vec::new();
        if let Some(reentry) = &self.reentry {
            clauses.extend(reentry.before().iter().map(|segment| segment.surface().to_string()));
            clauses.push(self.kana());
            clauses.extend(reentry.after().iter().map(|segment| segment.surface().to_string()));
        } else if let Some((before, after)) = self.kana_around() {
            clauses.extend([before, self.kana(), after]);
        } else {
            clauses = displayed_pieces(&self.raw, &self.marks);
        }
        clauses
    }

    /// 候補ウインドウに出す文節の並びと、その中の打ち直している文節。打ち直していなければ空。
    fn retyped_clauses(&self) -> (Vec<String>, Option<usize>) {
        if let Some(reentry) = &self.reentry {
            return (self.shown_clauses(), Some(reentry.original.focus));
        }
        let Some(retype) = &self.retype else {
            return (Vec::new(), None);
        };
        let mut clauses = retype.original.live_surfaces();
        clauses[retype.index] = self.kana();
        (clauses, Some(retype.index))
    }

    /// 表示しているかなの中の、キャレットの位置 (文字数)。末尾にあれば `None`。
    fn caret(&self) -> Option<usize> {
        let cursor = self.cursor?;
        let shown = displayed_pieces(&self.raw, &self.marks);
        let mut before = 0;
        for ((start, piece), shown) in pieces(&self.raw, &self.marks).into_iter().zip(shown) {
            let length = shown.chars().count();
            if cursor < start + piece.len() {
                let head = romaji_display(&piece[..cursor - start]).chars().count();
                return Some(before + head.min(length));
            }
            before += length;
        }
        None
    }

    /// キャレットを動かす。末尾より前にある時は、打鍵列の途中に打てるようになる。
    /// 動いたら true。
    fn move_cursor(&mut self, key: Key) -> bool {
        let mut stops: Vec<usize> = Vec::new();
        for (start, piece) in pieces(&self.raw, &self.marks) {
            let mut at = start;
            for unit in units(piece) {
                stops.push(at);
                at += unit.raw.len();
            }
        }
        let before = self.cursor;
        let current = before.unwrap_or(self.raw.len());
        self.cursor = match key {
            Key::Left => stops.iter().rev().find(|&&stop| stop < current).or(stops.first()).copied(),
            Key::Right => stops.iter().find(|&&stop| stop > current).copied(),
            Key::Home => stops.first().copied(),
            _ => None,
        };
        let moved = self.cursor != before;
        self.cursor_moved |= moved;
        moved
    }

    /// キャレットのある、「かな」キーの区切りから区切りまでの範囲。
    fn piece_around(&self, cursor: usize) -> (usize, usize) {
        let hard = || self.marks.iter().filter(|mark| mark.hard).map(|mark| mark.at);
        let start = hard().filter(|&at| at <= cursor).max().unwrap_or(0);
        let end = hard().filter(|&at| at > cursor).min().unwrap_or(self.raw.len());
        (start, end)
    }

    /// キャレットの位置に 1 文字入れる。前後の読みが変わる時は、変わる所の打鍵をかなに替えておく。
    /// `paused` なら、入れた文字の前に区切りの手がかりを付ける。
    fn insert_at_cursor(&mut self, cursor: usize, c: char, paused: bool, converter: &Converter) {
        let (start, end) = self.piece_around(cursor);
        let (mut left, mut right) = split_units(&self.raw[start..end], cursor - start);
        if self.cursor_moved {
            fix_last(&mut left);
        }
        let mut head = joined_raw(&left);
        let typed_at = start + head.len();
        head.push(c);
        let heads = [romaji_display(&head), kana_reading(&head)];
        let mut fixed = fixed_count(&head, &heads, &right, converter);
        if fixed.is_none() {
            // 末尾に残っている `n` が、入れた文字とつながる。もう「ん」と決める。
            if let Some(last) = right.last_mut().filter(|last| last.out == "n") {
                last.out = "ん".to_string();
                fixed = fixed_count(&head, &heads, &right, converter);
            }
        }
        self.replace_piece(start, end, &head, &right, fixed.unwrap_or(0), cursor);
        if paused {
            let index = self.marks.partition_point(|mark| mark.at < typed_at);
            self.marks.insert(index, Mark { at: typed_at, hard: false });
        }
        self.cursor_moved = false;
    }

    /// キャレットの手前のかなを 1 文字消す。区切りの直後なら、区切りを消す。消すものが無ければ false。
    fn delete_before_cursor(&mut self, cursor: usize, converter: &Converter) -> bool {
        let after_mark = self.marks.iter().any(|mark| mark.hard && mark.at == cursor);
        let (left, right, start, end) = if after_mark {
            let (_, end) = self.piece_around(cursor);
            self.marks.retain(|mark| mark.at != cursor);
            let (start, _) = self.piece_around(cursor);
            // 区切りで切って読んでいたかなを変えない。末尾の `n` は「ん」になっている。
            let mut left = units(&self.raw[start..cursor]);
            if let Some(last) = left.last_mut().filter(|last| last.raw == "n") {
                last.out = "ん".to_string();
            }
            self.cursor_moved = true;
            (left, units(&self.raw[cursor..end]), start, end)
        } else {
            let (start, end) = self.piece_around(cursor);
            if cursor == start {
                return false;
            }
            let (left, right) = split_units(&self.raw[start..end], cursor - start);
            // 打っている途中なら、末尾の Backspace と同じだけ消す。打ち終えたかなは、1 組を丸ごと消す。
            let length = match left.last() {
                Some(last) if self.cursor_moved => last.raw.len(),
                _ => backspace_len(&self.raw[start..cursor]),
            };
            let kept = cursor - start - length;
            let (left, _) = split_units_at(left, kept);
            (left, right, start, end)
        };
        let head = joined_raw(&left);
        let mut expected = vec![joined_out(&left)];
        if !self.cursor_moved {
            expected.extend([romaji_display(&head), kana_reading(&head)]);
        }
        let (head, fixed) = match fixed_count(&head, &expected, &right, converter) {
            Some(fixed) => (head, fixed),
            None => {
                let mut left = left;
                fix_last(&mut left);
                let head = joined_raw(&left);
                let fixed = fixed_count(&head, &expected, &right, converter).unwrap_or(0);
                (head, fixed)
            }
        };
        self.replace_piece(start, end, &head, &right, fixed, cursor);
        true
    }

    /// キャレットの位置に、文節の区切りを付ける。もう区切りがあれば false。
    ///
    /// 大文字より後ろの英字に付けた区切りの後ろは、ローマ字として読み直す。`APIwoyobu` を途中で区切り忘れた時に、
    /// 後から「API」「を呼ぶ」に分けられる。
    fn mark_at_cursor(&mut self, cursor: usize) -> bool {
        let (start, end) = self.piece_around(cursor);
        if cursor == start {
            // 先頭か、もう区切りのある所。
            return false;
        }
        let (mut left, right) = split_units(&self.raw[start..end], cursor - start);
        if self.cursor_moved {
            // 区切りの手前で切って読んでも、読みが変わらないようにする (`tta` の「っ」など)。
            if kana_reading(&joined_raw(&left)) != joined_out(&left) {
                fix_last(&mut left);
            }
        }
        self.replace_piece(start, end, &joined_raw(&left), &right, 0, cursor);
        let at = self.cursor.expect("the cursor is before the right side");
        let index = self.marks.partition_point(|mark| mark.at < at);
        self.marks.insert(index, Mark { at, hard: true });
        self.cursor_moved = true;
        true
    }

    /// 打鍵列の `start..end` を、キャレットの手前 `head` と、後ろの `right` (先頭の `fixed` 組をかなに替える) に置き換える。
    /// 区切りは、置き換えで動いた分だけずらす。キャレットの位置に付いていた手がかりは消す。
    fn replace_piece(&mut self, start: usize, end: usize, head: &str, right: &[Unit], fixed: usize, cursor: usize) {
        let new_cursor = start + head.len();
        let mut tail = String::new();
        // 後ろの組の終わりの、前の位置と新しい位置。
        let mut moved = vec![(cursor, new_cursor)];
        let mut old = cursor;
        for (index, unit) in right.iter().enumerate() {
            old += unit.raw.len();
            tail.push_str(if index < fixed { &unit.out } else { &unit.raw });
            moved.push((old, new_cursor + tail.len()));
        }
        let new_end = new_cursor + tail.len();
        self.raw.replace_range(start..end, &format!("{head}{tail}"));
        self.marks.retain_mut(|mark| {
            if mark.at <= start || mark.at < cursor && mark.at <= new_cursor {
                return true;
            }
            if mark.at <= cursor {
                return false;
            }
            mark.at = if mark.at >= end {
                mark.at - end + new_end
            } else {
                moved.iter().rev().find(|(old, _)| *old <= mark.at).map_or(new_cursor, |&(_, new)| new)
            };
            true
        });
        // 消した所に残った手がかりは、かなの途中を指すことがある。
        let raw = &self.raw;
        self.marks.retain(|mark| mark.at > 0 && raw.is_char_boundary(mark.at));
        self.cursor = Some(new_cursor);
    }

    fn has_mark_at_end(&self) -> bool {
        self.marks.last().is_some_and(|mark| mark.at == self.raw.len())
    }

    /// 最後の区切りより後ろの打鍵。
    fn last_piece(&self) -> &str {
        pieces(&self.raw, &self.marks).last().map_or("", |(_, piece)| piece)
    }

    /// 今のまま確定した時に、確定した入力として覚える打鍵列と区切り。
    fn recalled(self) -> Recalled {
        match self.reentry {
            None => Recalled {
                raw: self.raw,
                marks: self.marks,
            },
            // 何も打っていない打ち直しは、打ち直す前の変換で確定する。
            Some(reentry) if self.raw.is_empty() => Recalled {
                raw: reentry.original.raw,
                marks: reentry.original.marks,
            },
            // 打ち直している文節の打鍵は、前後の文節の打鍵とつながらない。変換し直した時と同じく、読みを打鍵列の代わりにして、
            // 打ち直した文節を前後の文節とつなげない。
            Some(reentry) => {
                let original = &reentry.original;
                let readings = |segments: &[ConvertingSegment]| -> String {
                    segments.iter().map(|segment| segment.reading.as_str()).collect()
                };
                let mut raw = readings(reentry.before());
                let before_chars = raw.chars().count();
                let after_start = before_chars + original.segments[original.focus].reading.chars().count();
                let mut ends: Vec<usize> = Vec::new();
                for (_, piece) in pieces(&self.raw, &self.marks) {
                    ends.push(raw.len());
                    raw.push_str(&kana_reading(piece));
                }
                ends.push(raw.len());
                let typed_end = raw.chars().count();
                raw.push_str(&readings(reentry.after()));
                // 前後の文節に付いていた区切りは、打ち直した文節の長さに合わせてずらす。
                let moved = original.hints.hard.iter().filter_map(|&position| {
                    if position < before_chars {
                        Some(position)
                    } else {
                        (position > after_start).then(|| typed_end + position - after_start)
                    }
                });
                ends.extend(moved.filter_map(|position| raw.char_indices().nth(position).map(|(offset, _)| offset)));
                ends.retain(|&at| at > 0 && at < raw.len());
                ends.sort_unstable();
                ends.dedup();
                Recalled {
                    marks: ends.into_iter().map(|at| Mark { at, hard: true }).collect(),
                    raw,
                }
            }
        }
    }
}

/// かなの入力中に出す、読みが前方一致する語。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Completion {
    reading: String,
    surface: String,
}

/// 補完を選んでいる状態。
#[derive(Debug)]
struct Completing {
    /// 選び始める前の入力。
    composing: Composing,
    /// 空にならない。
    items: Vec<Completion>,
    selected: usize,
}

impl Completing {
    fn surface(&self) -> &str {
        &self.items[self.selected].surface
    }

    /// 選んでいる補完で確定した時に、確定した入力として覚えるもの。打っていない残りの読みも含める。
    fn recalled(self) -> Recalled {
        Recalled {
            raw: self.items[self.selected].reading.clone(),
            marks: Vec::new(),
        }
    }
}

#[derive(Debug)]
enum State {
    Idle,
    Composing(Composing),
    Completing(Completing),
    Converting(Converting),
}

/// 利用者が取り消した入力。かよいじメニューで、言い直しの候補を出す。
#[derive(Debug, Clone)]
struct Cancelled {
    raw: String,
    /// 取り消す前に、利用者が見てかなに戻した変換。言い直しの候補には出さない。
    rejected: Vec<String>,
    /// 最後に確定した入力 (`Engine::recalled`) より後に取り消した。かよいじメニューで、その入力より先に並べる。
    recent: bool,
}

/// 最後に確定した入力。かよいじメニューで、かなの入力に戻せる。
#[derive(Debug, Clone)]
struct Recalled {
    raw: String,
    marks: Vec<Mark>,
}

/// かよいじメニュー。
#[derive(Debug)]
struct Menu {
    items: Vec<MenuItem>,
    selected: usize,
}

#[derive(Debug)]
enum MenuItem {
    /// 取り消した入力の言い直し。選ぶと、この表記を確定する。`reading` は、この表記に変換した読み。
    Correction { surface: String, reading: String },
    /// 最後に確定した入力。選ぶと、かなの入力中に戻る。
    Recall(Recalled),
}

impl MenuItem {
    /// 候補ウインドウに出す文字列。確定した入力は、かなの入力中と同じ表示にする。
    fn label(&self) -> String {
        match self {
            Self::Correction { surface, .. } => surface.clone(),
            Self::Recall(recalled) => displayed_pieces(&recalled.raw, &recalled.marks).concat(),
        }
    }
}

/// エンジンから取り出した、入力中の未確定文字列 (`Engine::take_composition`)。
pub struct Composition {
    state: Box<State>,
    input_mode: InputMode,
    text: String,
}

impl Composition {
    /// 取り出した時に確定していたら、入力先に入っていた文字列。
    pub fn text(&self) -> &str {
        &self.text
    }
}

pub struct Engine {
    converter: Converter,
    learning: Learning,
    config: EngineConfig,
    state: State,
    /// 今の入力の番号 (`View::composition`)。
    composition: u64,
    input_mode: InputMode,
    last_error: Option<io::Error>,
    /// 絵文字モード。入っていなければ `None`。
    emoji_search: Option<EmojiSearch>,
    /// かよいじメニュー。出していなければ `None`。
    menu: Option<Menu>,
    /// 取り消した入力。新しいものが先頭。
    cancelled: Vec<Cancelled>,
    /// 最後に確定した入力。
    recalled: Option<Recalled>,
    /// 何も入力していない時に、最後に「かな」が押された時刻。2 度押しを見分ける。
    last_henkan_ms: Option<u64>,
    /// 変換の先頭の候補を、外 (言語モデル) で選び直しているかどうか (`Engine::set_advised`)。
    advised: bool,
    /// 学習の内容が変わるたびに増える番号 (`Engine::learning_revision`)。
    learning_revision: u64,
    /// 利用者が登録した語のファイル (`Engine::watch_user_dictionary`)。
    user_dictionary: Option<Watched>,
    /// 今使っている登録した語。
    registered: Vec<UserWord>,
    user_dictionary_problems: Vec<Problem>,
}

impl Engine {
    pub fn new(mut converter: Converter, learning: Learning, config: EngineConfig) -> Self {
        // 登録した語を使うものは、登録した語を読んだ後で覚えさせる (`register`)。
        let registered = converter.registered_checker();
        for words in learning.usable_phrases(registered) {
            converter.learn_phrase(words);
        }
        Self {
            converter,
            learning,
            state: State::Idle,
            composition: 0,
            input_mode: InputMode::Japanese,
            last_error: None,
            emoji_search: None,
            menu: None,
            cancelled: Vec::new(),
            recalled: None,
            last_henkan_ms: None,
            advised: false,
            learning_revision: 0,
            user_dictionary: None,
            registered: Vec::new(),
            user_dictionary_problems: Vec::new(),
            config,
        }
    }

    /// 利用者が登録した語をファイルから読む。変わったら、次に入力を始める時に読み直す。
    /// 読めなかった時は、`take_error` で原因を返す。
    pub fn watch_user_dictionary(&mut self, path: PathBuf) {
        self.user_dictionary = Some(Watched::new(path));
        self.reload_user_dictionary();
    }

    /// 登録した語のファイルの、読めずに飛ばした行。
    pub fn user_dictionary_problems(&self) -> &[Problem] {
        &self.user_dictionary_problems
    }

    /// 登録した語のファイルが変わっていれば読み直す。入力の途中では呼ばない。区切りや候補が、途中で変わる。
    fn reload_user_dictionary(&mut self) {
        let Some(file) = &mut self.user_dictionary else {
            return;
        };
        match file.read_if_changed() {
            None => {}
            Some(Ok(parsed)) => {
                self.user_dictionary_problems = parsed.problems;
                self.register(parsed.words);
            }
            // 前に読んだ語を使い続ける。
            Some(Err(error)) => {
                let error = io::Error::new(error.kind(), format!("{}: {error}", file.path().display()));
                self.last_error = Some(error);
            }
        }
    }

    /// 登録した語を差し替える。
    fn register(&mut self, words: Vec<UserWord>) {
        if words == self.registered {
            return;
        }
        self.converter.register(&words);
        self.registered = words;
        self.learning_revision += 1;
        // 登録した語を含む覚えた語は、登録した語を引けるようになってから覚えさせる。
        self.relearn_phrases();
    }

    /// 設定を差し替える。入力中の文字列は変えない。
    pub fn set_config(&mut self, config: EngineConfig) {
        self.config = config;
    }

    pub fn converter(&self) -> &Converter {
        &self.converter
    }

    /// 学習内容の保存に失敗していれば、その原因を取り出す。
    pub fn take_error(&mut self) -> Option<io::Error> {
        self.last_error.take()
    }

    /// 未確定文字列を捨てて、最初の状態に戻す。入力モードは変えない。
    pub fn reset(&mut self) {
        self.state = State::Idle;
        self.composition += 1;
        self.emoji_search = None;
        self.menu = None;
    }

    pub fn composition(&self) -> u64 {
        self.composition
    }

    pub fn input_mode(&self) -> InputMode {
        self.input_mode
    }

    /// 入力モードを切り替える。入力中の文字列は確定する。
    pub fn set_input_mode(&mut self, mode: InputMode) -> Output {
        let mut step = Step::consume();
        if mode == self.input_mode {
            return self.output(step);
        }
        step.commit = self.settle();
        self.input_mode = mode;
        self.output(step)
    }

    /// 未確定文字列を、表示されているとおりに確定する。入力先が切り替わる時に呼ぶ。
    /// 戻り値は、入力先に確定する文字列。
    pub fn commit_composition(&mut self) -> String {
        self.settle()
    }

    /// 未確定文字列を、表示されているとおりに確定して、最初の状態に戻す。戻り値は、確定する文字列。
    fn settle(&mut self) -> String {
        let text = self.composition_text();
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Converting(converting) => self.remember_committed(Recalled {
                raw: converting.raw,
                marks: converting.marks,
            }),
            State::Composing(composing) => {
                let composing = self.finish_retype(composing);
                self.remember_committed(composing.recalled());
            }
            State::Completing(completing) => self.remember_committed(completing.recalled()),
            State::Idle => {}
        }
        self.reset();
        text
    }

    /// 今の未確定文字列を確定したら、入力先に入る文字列。状態は変えない。
    pub fn composition_text(&self) -> String {
        match &self.state {
            State::Converting(converting) => converting.committed_text(),
            State::Composing(composing) if composing.retype.is_some() => self.finish_retype(composing.clone()).settled_text(),
            State::Composing(composing) => composing.settled_text(),
            State::Completing(completing) => completing.surface().to_string(),
            // かよいじメニューと絵文字モードの間は、未確定文字列が無い。
            State::Idle => String::new(),
        }
    }

    /// 入力中の未確定文字列を、変換の状態ごと取り出す。エンジンは、何も入力していない状態に戻る。
    /// 別の入力先で続ける時 (テキストパッドを開いた時) に使う。
    ///
    /// 取り出すのは、かなの入力中 (補完を選んでいる間を含む) と変換中だけ。絵文字モードの検索語は取り出さない。
    pub fn take_composition(&mut self) -> Option<Composition> {
        if self.emoji_search.is_some() {
            return None;
        }
        if matches!(self.state, State::Idle) {
            return None;
        }
        let text = self.composition_text();
        let mut state = std::mem::replace(&mut self.state, State::Idle);
        // 取り出した変換は、別の入力先 (テキストパッド) に出し直される。出し直した後に置き換えない。
        if let State::Converting(converting) = &mut state {
            converting.untouched = false;
        }
        let input_mode = self.input_mode;
        self.reset();
        Some(Composition {
            state: Box::new(state),
            input_mode,
            text,
        })
    }

    /// 取り出した未確定文字列を戻して、入力先に出すための出力を返す。
    ///
    /// 戻せるのは、取り出した後に何も入力しておらず、入力モードも変わっていない時だけ。戻せない時は、
    /// 受け取ったものをそのまま返す。呼び出し側は、文字列 (`Composition::text`) として扱う。
    pub fn restore_composition(&mut self, composition: Composition) -> Result<Output, Composition> {
        let idle = self.emoji_search.is_none() && self.menu.is_none() && matches!(self.state, State::Idle);
        if !idle || self.input_mode != composition.input_mode {
            return Err(composition);
        }
        self.state = *composition.state;
        Ok(self.output(Step::consume()))
    }

    /// 現在の未確定文字列。
    pub fn preedit(&self) -> String {
        // 絵文字モードの検索語とかよいじメニューは、候補ウインドウにだけ出す。入力先に未確定文字列として
        // 出すと、入力先が切り替わった時などに、検索語が確定されてしまう。
        if self.emoji_search.is_some() || self.menu.is_some() {
            return String::new();
        }
        match &self.state {
            State::Idle => String::new(),
            State::Composing(composing) => composing.display(),
            State::Completing(completing) => completing.surface().to_string(),
            State::Converting(converting) => converting.display(),
        }
    }

    pub fn view(&self) -> View {
        let idle = View {
            input_mode: self.input_mode,
            mode: Mode::Direct,
            reading: String::new(),
            candidates: Vec::new(),
            selected: None,
            learned: Vec::new(),
            recall: None,
            page: 0,
            page_count: 0,
            emoji: None,
            segments: Vec::new(),
            focus: None,
            narrowing: None,
            live: Vec::new(),
            commits_live: false,
            retyping: false,
            composition: self.composition,
        };
        if let Some(search) = &self.emoji_search {
            return View {
                mode: Mode::Emoji,
                candidates: search.items(),
                selected: search.selected(),
                emoji: Some(search.view()),
                ..idle
            };
        }
        if let Some(menu) = &self.menu {
            return View {
                mode: Mode::Menu,
                candidates: menu.items.iter().map(MenuItem::label).collect(),
                selected: (!menu.items.is_empty()).then_some(menu.selected),
                recall: menu.items.iter().position(|item| matches!(item, MenuItem::Recall(_))),
                page_count: 1,
                ..idle
            };
        }
        match &self.state {
            State::Idle => idle,
            State::Composing(composing) => {
                let (segments, focus) = composing.retyped_clauses();
                View {
                    mode: Mode::Composing,
                    reading: composing.kana(),
                    candidates: self.completions(composing).into_iter().map(|completion| completion.surface).collect(),
                    segments,
                    focus,
                    live: composing.live_surfaces(),
                    commits_live: composing.live_text().is_some(),
                    retyping: composing.retype.is_some(),
                    ..idle
                }
            }
            // 変換中 (`Mode::Converting`) にはしない。絞り込みや文節の操作など、変換のキーは効かない。
            State::Completing(completing) => View {
                mode: Mode::Composing,
                reading: completing.composing.kana(),
                candidates: completing.items.iter().map(|completion| completion.surface.clone()).collect(),
                selected: Some(completing.selected),
                ..idle
            },
            State::Converting(converting) => {
                let segment = &converting.segments[converting.focus];
                let (candidates, selected) = match &converting.narrowing {
                    Some(narrowing) => (&narrowing.candidates, narrowing.selected),
                    None => (&segment.candidates, segment.selected),
                };
                let per_page = self.config.candidates_per_page.max(1);
                let page = selected / per_page;
                let learned = match &converting.narrowing {
                    Some(_) => Vec::new(),
                    None => candidates
                        .iter()
                        .skip(page * per_page)
                        .take(per_page)
                        .map(|candidate| self.learning.remembers(&segment.reading, &candidate.surface))
                        .collect(),
                };
                View {
                    mode: Mode::Converting,
                    reading: segment.reading.clone(),
                    candidates: candidates
                        .iter()
                        .skip(page * per_page)
                        .take(per_page)
                        .map(|candidate| candidate.surface.clone())
                        .collect(),
                    selected: (!candidates.is_empty()).then_some(selected % per_page),
                    learned,
                    page,
                    page_count: candidates.len().div_ceil(per_page),
                    segments: converting.shown_surfaces(),
                    focus: Some(converting.focus),
                    narrowing: converting.narrowing.as_ref().map(Narrowing::query),
                    ..idle
                }
            }
        }
    }

    /// 打鍵を 1 つ処理する。`time_ms` は単調増加する時刻。
    pub fn handle(&mut self, key: Key, time_ms: u64) -> Output {
        // どのキーでも、変換に手を付けたとみなす。
        self.touch();
        let typing = self.emoji_search.is_none()
            && self.menu.is_none()
            && matches!(self.state, State::Composing(_) | State::Completing(_));
        let key = match key {
            Key::Home | Key::End if !typing => Key::Other,
            Key::ShiftTab if !typing => Key::Tab,
            key => key,
        };
        if self.emoji_search.is_some() && key != Key::Muhenkan {
            return self.handle_emoji(key);
        }
        if key == Key::Muhenkan {
            // 直接入力の時は、何も変えない。入力先へ通すと、このキーで空白を入力する入力先がある。
            self.last_henkan_ms = None;
            return self.set_input_mode(InputMode::Direct);
        }
        if self.input_mode == InputMode::Direct {
            return match key {
                Key::Henkan => {
                    // 直接入力から戻る「かな」も、2 度押しの 1 度目に数える。
                    self.last_henkan_ms = Some(time_ms);
                    self.set_input_mode(InputMode::Japanese)
                }
                _ => Output::default(),
            };
        }
        // 「かな」は、かよいじメニューで前の入力を変換し直すことがある。
        if self.menu.is_none() && matches!((&self.state, key), (State::Idle, Key::Henkan)) {
            self.reload_user_dictionary();
        }
        if self.menu.is_some() {
            if let Some(output) = self.handle_menu(key, time_ms) {
                return output;
            }
        }
        // 2 度押しを数えるのは、何も入力していない時の「かな」だけ。入力中の「かな」は、文節の区切りと
        // 打ち直しに使う。
        if key == Key::Henkan && matches!(self.state, State::Idle) {
            if self.pressed_henkan_twice(time_ms) {
                self.open_menu();
            }
            return self.output(Step::consume());
        }
        // 間にほかのキーを挟んだ「かな」は、続けて 2 度押したことにしない。
        self.last_henkan_ms = None;
        if let Some(output) = self.leave_japanese_for_english(key) {
            return output;
        }
        let state = std::mem::replace(&mut self.state, State::Idle);
        let typing = !matches!(state, State::Idle);
        let step = match state {
            State::Idle => self.idle_key(key, time_ms),
            State::Composing(composing) => self.handle_composing(composing, key, time_ms),
            State::Completing(completing) => self.handle_completing(completing, key, time_ms),
            State::Converting(converting) => self.handle_converting(converting, key, time_ms),
        };
        if typing && matches!(self.state, State::Idle) {
            self.composition += 1;
        }
        self.output(step)
    }

    /// 「かな」が押されたことを記録して、続けて 2 度押されたかどうかを返す。
    fn pressed_henkan_twice(&mut self, time_ms: u64) -> bool {
        let twice = self
            .last_henkan_ms
            .is_some_and(|last| time_ms.saturating_sub(last) <= DOUBLE_PRESS_MS);
        // 3 度目を、次の 2 度押しの 2 度目として数えない。
        self.last_henkan_ms = (!twice).then_some(time_ms);
        twice
    }

    /// エンジンに渡さなかった「かな」を、2 度押しの 1 度目として数える。OS が「かな」で入力メソッドを
    /// 選び直した直後の打鍵は、切り替えの一部としてエンジンに渡さない。
    pub fn mark_henkan(&mut self, time_ms: u64) {
        self.last_henkan_ms = Some(time_ms);
    }

    /// かよいじメニューを出す。項目は、取り消した入力の言い直しの候補と、最後に確定した入力。新しい入力のものが先。
    fn open_menu(&mut self) {
        let mut items: Vec<MenuItem> = Vec::new();
        // 最後に確定した入力より先に並べる項目の数。取り消した入力は新しいものが先頭なので、先に並べる項目が前に固まる。
        let mut recent = 0;
        for cancelled in &self.cancelled {
            for corrected in self.converter.corrections(&cancelled.raw, &cancelled.rejected, CORRECTIONS_PER_INPUT) {
                let known = items
                    .iter()
                    .any(|item| matches!(item, MenuItem::Correction { surface, .. } if *surface == corrected.surface));
                if !known {
                    items.push(MenuItem::Correction {
                        surface: corrected.surface,
                        reading: corrected.reading,
                    });
                    recent += usize::from(cancelled.recent);
                }
            }
        }
        let limit = self.config.candidates_per_page.max(1);
        // 言い直しの候補が多くても、確定した入力の項目は残す。項目を 1 つしか出せない時は、新しい入力のものを出す。
        items.truncate(limit - usize::from(self.recalled.is_some() && limit > 1));
        if let Some(recalled) = self.recalled.clone() {
            items.insert(recent.min(items.len()), MenuItem::Recall(recalled));
        }
        items.truncate(limit);
        self.menu = Some(Menu { items, selected: 0 });
    }

    /// かよいじメニューの打鍵。矢印や Space で選び、Enter か数字で確定する。打鍵を処理し終えたら出力を返す。
    /// `None` なら、メニューを閉じた上で、打鍵を普段どおりに処理する。
    fn handle_menu(&mut self, key: Key, time_ms: u64) -> Option<Output> {
        let menu = self.menu.as_mut().expect("the menu is open");
        let count = menu.items.len();
        let chosen = match key {
            Key::Down | Key::Space | Key::Tab | Key::Henkan | Key::Right if count > 0 => {
                menu.selected = (menu.selected + 1) % count;
                return Some(self.output(Step::consume()));
            }
            Key::Up | Key::Left if count > 0 => {
                menu.selected = (menu.selected + count - 1) % count;
                return Some(self.output(Step::consume()));
            }
            Key::Enter if count > 0 => Some(menu.selected),
            Key::Char(digit @ '1'..='9') if (digit as usize - '1' as usize) < count => Some(digit as usize - '1' as usize),
            Key::Escape | Key::Backspace => {
                self.menu = None;
                return Some(self.output(Step::consume()));
            }
            // 項目が無い時の Enter や矢印は、閉じるだけにする。入力先に通すと、メニューを見ている間に改行が入る。
            Key::Enter | Key::Down | Key::Up | Key::Left | Key::Right | Key::Space | Key::Tab | Key::Henkan => {
                self.menu = None;
                return Some(self.output(Step::consume()));
            }
            _ => None,
        };
        let mut menu = self.menu.take().expect("the menu is open");
        let index = chosen?;
        match menu.items.swap_remove(index) {
            MenuItem::Correction { surface, reading } => {
                // 言い直した入力は、もう候補に出さない。
                self.cancelled.clear();
                // 取り消した打鍵ではなく、確定した表記の読みを覚える。打鍵のままだと、補正する前のかなに戻る。
                self.remember_committed(Recalled {
                    raw: reading,
                    marks: Vec::new(),
                });
                Some(self.output(Step::commit(surface)))
            }
            MenuItem::Recall(recalled) => {
                let mut composing = Composing {
                    raw: recalled.raw,
                    marks: recalled.marks,
                    last_key_ms: Some(time_ms),
                    restored: true,
                    ..Composing::default()
                };
                self.refresh_live(&mut composing);
                self.state = State::Composing(composing);
                Some(self.output(Step::consume()))
            }
        }
    }

    /// 絵文字モードの打鍵。文字で検索語を打ち、矢印で選び、Enter で確定する。
    fn handle_emoji(&mut self, key: Key) -> Output {
        let search = self.emoji_search.as_mut().expect("in the emoji search");
        let step = match key {
            Key::Char(c) => {
                search.type_char(c);
                Step::consume()
            }
            Key::Backspace => {
                // 検索語が空なら、絵文字モードをやめる。
                if !search.backspace() {
                    self.emoji_search = None;
                }
                Step::consume()
            }
            Key::Space | Key::Right => {
                search.move_selection(1, 0);
                Step::consume()
            }
            Key::Left => {
                search.move_selection(-1, 0);
                Step::consume()
            }
            Key::Up => {
                search.move_selection(0, -1);
                Step::consume()
            }
            Key::Down => {
                search.move_selection(0, 1);
                Step::consume()
            }
            Key::ShiftLeft | Key::ShiftRight => {
                search.switch_group(key == Key::ShiftRight);
                Step::consume()
            }
            Key::Tab | Key::ShiftTab => {
                search.toggle_variants();
                Step::consume()
            }
            Key::Enter => match search.chosen() {
                Some(text) => {
                    self.emoji_search = None;
                    self.state = State::Idle;
                    Step::commit(text)
                }
                None => Step::consume(),
            },
            Key::Escape => {
                if !search.close_variants() {
                    self.emoji_search = None;
                }
                Step::consume()
            }
            // カーソル移動やショートカットは、絵文字モードをやめてから入力先に通す。
            Key::Other | Key::Forget | Key::Home | Key::End => {
                self.emoji_search = None;
                Step::pass()
            }
            Key::Henkan | Key::Muhenkan | Key::ForceEnglish | Key::Katakana | Key::Hiragana | Key::Symbols => {
                Step::consume()
            }
        };
        self.output(step)
    }

    fn output(&self, step: Step) -> Output {
        let lengths = |clauses: Vec<String>| -> Vec<usize> {
            clauses.iter().map(|clause| clause.chars().count()).filter(|&length| length > 0).collect()
        };
        let (focus, caret, clauses) = match &self.state {
            _ if self.emoji_search.is_some() || self.menu.is_some() => (None, None, Vec::new()),
            State::Idle => (None, None, Vec::new()),
            State::Converting(converting) => (Some(converting.focus_range()), None, lengths(converting.shown_surfaces())),
            State::Completing(completing) => {
                let length = completing.surface().chars().count();
                (Some((0, length)), None, vec![length])
            }
            State::Composing(composing) => match &composing.reentry {
                Some(reentry) => {
                    let start: usize = reentry.before().iter().map(|segment| segment.surface().chars().count()).sum();
                    let length = composing.kana().chars().count();
                    (Some((start, length)), Some(start + composing.caret().unwrap_or(length)), lengths(composing.shown_clauses()))
                }
                None if composing.retype.is_some() => {
                    let start = composing.kana_around().map_or(0, |(before, _)| before.chars().count());
                    let length = composing.kana().chars().count();
                    (Some((start, length)), Some(start + composing.caret().unwrap_or(length)), lengths(composing.shown_clauses()))
                }
                // 区切りが無ければ、文節に分けない。
                None if composing.marks.iter().any(|mark| mark.hard) => {
                    (None, composing.caret(), lengths(composing.shown_clauses()))
                }
                None => (None, composing.caret(), Vec::new()),
            },
        };
        Output {
            consumed: step.consumed,
            commit: step.commit,
            preedit: self.preedit(),
            focus,
            caret,
            clauses,
        }
    }

    /// 何も入力していない時に英語を打ち始めたら、直接入力にする (設定で有効な時)。
    /// 英語を打ち始めていなければ `None`。打った文字は、直接入力にした後の打鍵として入力先に通す。
    /// スペースも抜ける。日本語の文の中でスペースを打つのは、たいてい英語の前だから。
    fn leave_japanese_for_english(&mut self, key: Key) -> Option<Output> {
        if !self.config.leave_japanese_for_english {
            return None;
        }
        // 抜けるのは、何も入力していない時だけ。何文字か入力している途中の大文字や英語らしい並びは、
        // 打ち間違いとみなして日本語入力を続ける。
        if !matches!(self.state, State::Idle) {
            return None;
        }
        let c = match key {
            Key::Char(c) => c,
            Key::Space => ' ',
            _ => return None,
        };
        if !(c == ' ' || c.is_ascii_uppercase() || leads_english(c)) {
            return None;
        }
        self.reset();
        self.input_mode = InputMode::Direct;
        Some(self.output(Step::commit_and_pass(String::new())))
    }

    /// 入力中の文字列が無い時の打鍵。文字のキーは、記号も含めて日本語の入力を始める。
    /// それ以外のキーは入力先のもの。
    fn idle_key(&mut self, key: Key, time_ms: u64) -> Step {
        let Key::Char(c) = key else {
            return Step::pass();
        };
        self.reload_user_dictionary();
        self.composition += 1;
        self.state = State::Composing(Composing::typing(c, time_ms));
        Step::consume()
    }

    /// ここまでの変換の結果 (`View::live`) の `index` 番目の文節を、打ち直し始める。候補ウインドウで文節をクリックした時に呼ぶ。
    /// `shown` は、クリックした時に出ていた `View::composition` と `View::live`。その後の打鍵や入力先の切り替えで
    /// 変わっていれば、違う文節を消さないように何もしない。
    pub fn retype_clause(&mut self, index: usize, shown: (u64, &[String]), time_ms: u64) -> Option<Output> {
        if self.emoji_search.is_some() || self.menu.is_some() {
            return None;
        }
        let State::Composing(composing) = &self.state else {
            return None;
        };
        composing.live_text()?;
        let (composition, live) = shown;
        if composition != self.composition || index >= live.len() || composing.live_surfaces() != live {
            return None;
        }
        let begin: usize = composing.live[..index].iter().map(|clause| clause.chars).sum();
        let end = begin + composing.live[index].chars;
        let plan = self.plan(&composing.raw, &composing.marks, false);
        let (before, after) = split_keystrokes(&composing.raw, &composing.marks, &plan.typed, begin, end);
        // 学習を消すと、同じ打鍵でも英単語の切り方が変わることがある。`live` を作った時の読みと合わなければ、位置も合わない。
        let total: usize = composing.live.iter().map(|clause| clause.chars).sum();
        if total != plan.reading.chars().count() {
            return None;
        }
        // 同じ区切りの中の大文字や英単語は、後ろの打鍵の読み方も変える。切り離すと前後の文節の読みが変わるなら、打ち直さない。
        let same = |part: &Keystrokes, from: usize, to: usize| {
            let alone = self.plan(&part.raw, &part.marks, false);
            let english = plan.english.iter().filter(|(at, _)| (from..to).contains(at));
            alone.reading.chars().eq(plan.reading.chars().skip(from).take(to - from))
                && alone.english.into_iter().eq(english.map(|(at, word)| (at - from, word.clone())))
        };
        if !same(&before, 0, begin) || !same(&after, end, total) {
            return None;
        }
        let retype = Retype {
            original: composing.clone(),
            index,
            before,
            after,
        };
        self.last_henkan_ms = None;
        self.state = State::Composing(Composing {
            last_key_ms: Some(time_ms),
            retype: Some(Box::new(retype)),
            ..Composing::default()
        });
        Some(self.output(Step::consume()))
    }

    /// 文節の打ち直しを終えて、打ち直した打鍵を元の位置に入れる。何も打っていなければ、打ち直す前の入力に戻る。
    /// 打ち直していなければ、何も変えない。
    fn finish_retype(&self, mut composing: Composing) -> Composing {
        let Some(retype) = composing.retype.take() else {
            return composing;
        };
        let last_key_ms = composing.last_key_ms;
        if composing.raw.is_empty() {
            return Composing { last_key_ms, ..retype.original };
        }
        let Keystrokes { raw, marks } = retype.joined(&composing.raw, &composing.marks);
        let (before, after) = (&retype.original.live[..retype.index], &retype.original.live[retype.index + 1..]);
        let mut joined = Composing {
            raw,
            marks,
            last_key_ms,
            rejected: retype.original.rejected.clone(),
            ..Composing::default()
        };
        self.refresh_live(&mut joined);
        keep_clauses_around(&mut joined.live, before, after);
        joined
    }

    /// 文節を打ち直している間の、かなの入力中とは働きの違うキー (`differs_in_retype`)。
    fn handle_retype(&mut self, mut composing: Composing, key: Key, time_ms: u64) -> Step {
        match key {
            // 全体への操作は、打ち直しを終えてから行う。
            Key::Space | Key::Other | Key::Forget if !composing.raw.is_empty() || key != Key::Space => {
                let joined = self.finish_retype(composing);
                return self.handle_composing(joined, key, time_ms);
            }
            // 全体を 1 つの文節にするキーと、全体を英字に戻すキー。1 つの文節だけを変えられないので、何もしない。
            Key::Katakana | Key::Hiragana | Key::Symbols | Key::ForceEnglish => {
                self.state = State::Composing(composing);
                return Step::consume();
            }
            Key::Escape => composing.raw.clear(),
            // Enter と Tab。何も打っていない時の Space と Backspace も、文節の打ち直し (`Reentry`) と同じく、打ち直しをやめる。
            _ => {}
        }
        // 打ち直しを終えるまでの時間を、打鍵が止まった時間に数えない。
        composing.last_key_ms = Some(time_ms);
        self.state = State::Composing(self.finish_retype(composing));
        Step::consume()
    }

    fn handle_composing(&mut self, mut composing: Composing, key: Key, time_ms: u64) -> Step {
        if composing.retype.is_some() && differs_in_retype(key, composing.raw.is_empty()) {
            return self.handle_retype(composing, key, time_ms);
        }
        let restored = std::mem::take(&mut composing.restored);
        if let Some(cursor) = composing.cursor {
            let changed = match key {
                Key::Char(c) => {
                    let paused = !composing.cursor_moved && self.paused(&composing, time_ms);
                    composing.insert_at_cursor(cursor, c, paused, &self.converter);
                    Some(true)
                }
                Key::Backspace => Some(composing.delete_before_cursor(cursor, &self.converter)),
                Key::Henkan => Some(composing.mark_at_cursor(cursor)),
                _ => None,
            };
            if let Some(changed) = changed {
                composing.restored = restored && !changed;
                if key != Key::Backspace {
                    composing.last_key_ms = Some(time_ms);
                }
                self.refresh_live(&mut composing);
                self.state = State::Composing(composing);
                return Step::consume();
            }
        }
        match key {
            Key::Left | Key::Right | Key::Home | Key::End => {
                if composing.move_cursor(key) {
                    composing.last_key_ms = Some(time_ms);
                }
                // 動かしただけなら、確定した入力から戻したままの内容。
                composing.restored = restored;
                self.state = State::Composing(composing);
                Step::consume()
            }
            Key::Char(c) => {
                if self.paused(&composing, time_ms) {
                    composing.marks.push(Mark {
                        at: composing.raw.len(),
                        hard: false,
                    });
                }
                composing.raw.push(c);
                composing.last_key_ms = Some(time_ms);
                self.refresh_live(&mut composing);
                self.state = State::Composing(composing);
                Step::consume()
            }
            Key::Henkan => {
                let end = composing.raw.len();
                if let Some(mark) = composing.marks.last_mut().filter(|mark| mark.at == end) {
                    // 打鍵が止まって付いた手がかりを、利用者が付けた区切りにする。
                    mark.hard = true;
                } else if end > 0 {
                    // 何も打っていない所 (打ち直しを始めた直後) には、区切りを付けない。
                    composing.marks.push(Mark { at: end, hard: true });
                }
                composing.last_key_ms = Some(time_ms);
                self.refresh_live(&mut composing);
                self.state = State::Composing(composing);
                Step::consume()
            }
            Key::Space if composing.raw.is_empty() => self.cancel_reentry(composing),
            Key::Space => self.begin_conversion(composing, Form::Words),
            Key::Katakana | Key::Hiragana | Key::Symbols if composing.raw.is_empty() => self.cancel_reentry(composing),
            Key::Katakana => self.begin_conversion(composing, Form::Katakana),
            Key::Hiragana => self.begin_conversion(composing, Form::Hiragana),
            Key::Symbols => {
                let reading = marked_reading(&composing.raw, &composing.marks);
                if self.converter.symbols(&reading).is_empty() {
                    composing.restored = restored;
                    self.state = State::Composing(composing);
                    return Step::consume();
                }
                self.begin_conversion(composing, Form::Symbols)
            }
            Key::Enter => {
                let text = composing.committed_text();
                self.state = State::Idle;
                self.remember_committed(composing.recalled());
                Step::commit(text)
            }
            Key::Backspace => {
                if composing.raw.is_empty() {
                    return self.cancel_reentry(composing);
                }
                let end = composing.raw.len();
                // 末尾に残った手がかりは、利用者には見えない。それを消すだけの Backspace にはしない。
                composing.marks.retain(|mark| mark.hard || mark.at < end);
                if composing.has_mark_at_end() {
                    // 区切りの直後の Backspace は、区切りを消す。
                    composing.marks.pop();
                } else {
                    let length = backspace_len(composing.last_piece());
                    composing.raw.truncate(composing.raw.len() - length);
                    let end = composing.raw.len();
                    composing.marks.retain(|mark| mark.at <= end && mark.at > 0);
                }
                if composing.raw.is_empty() && composing.reentry.is_none() && composing.retype.is_none() {
                    return Step::consume();
                }
                self.refresh_live(&mut composing);
                self.state = State::Composing(composing);
                Step::consume()
            }
            Key::Escape if composing.reentry.is_some() => self.cancel_reentry(composing),
            // Esc は、入力の取り消し。かよいじメニューで言い直せるように、取り消した入力を覚えておく。
            // 確定した入力から戻しただけの入力は、確定した入力として残っているので覚えない。覚えると、入力先に
            // 確定済みの表記が、言い直しの先頭に出る。
            Key::Escape => {
                if !restored {
                    self.remember_cancelled(composing);
                }
                Step::consume()
            }
            Key::ForceEnglish if composing.reentry.is_some() => {
                self.state = State::Composing(composing);
                Step::consume()
            }
            Key::ForceEnglish => Step::commit(composing.raw),
            Key::Tab => {
                let items = self.completions(&composing);
                // 選ぶのをやめた時に、選び始める前と同じ入力へ戻す。
                composing.restored = restored && !items.is_empty();
                self.state = if items.is_empty() {
                    State::Composing(composing)
                } else {
                    State::Completing(Completing {
                        composing,
                        items,
                        selected: 0,
                    })
                };
                Step::consume()
            }
            // 日本語の入力は、確定の操作があるまで続ける。カーソル移動のキーでは確定しない。
            Key::ShiftTab | Key::Up | Key::Down | Key::ShiftLeft | Key::ShiftRight => {
                self.state = State::Composing(composing);
                Step::consume()
            }
            Key::Muhenkan => unreachable!("handled before the state"),
            Key::Other | Key::Forget => {
                // ショートカットは入力先のもの。表示されているとおりに確定してから渡す。
                let text = composing.settled_text();
                self.reset();
                self.remember_committed(composing.recalled());
                Step::commit_and_pass(text)
            }
        }
    }

    /// かなの入力中に出す補完。登録した語、区切り直して覚えた語、文節ごとに覚えた候補の順に並べ、
    /// 同じ組の中では、読みの短いものを先にする。無ければ空。
    fn completions(&self, composing: &Composing) -> Vec<Completion> {
        // 区切りがある間は「ここまでの変換」を、打ち直しの間は前後の文節を、候補ウインドウに出している。
        let retyping = composing.reentry.is_some() || composing.retype.is_some();
        if !self.config.completions || retyping || !composing.marks.is_empty() {
            return Vec::new();
        }
        let typed = RomajiTable::global().parse(&composing.raw);
        let prefix = typed.text();
        let shown = typed.display();
        if !prefix.chars().all(is_kana) || prefix.chars().count() < COMPLETION_MIN_CHARS {
            return Vec::new();
        }
        // かなになる前の子音 (`kayoij` の `j`) も読みと比べる。比べないと、ローマ字の途中で候補が消えたり出たりする。
        let endings = RomajiTable::global().continuations(&typed.pending);
        let matches = |reading: &str| {
            let rest = reading.strip_prefix(prefix.as_str());
            rest.is_some_and(|rest| typed.pending.is_empty() || endings.iter().any(|ending| rest.starts_with(ending)))
        };

        let registered = self.registered.iter().map(|word| (word.reading.as_str(), word.surface.as_str()));
        let phrases = self.learning.usable_phrase_surfaces(self.converter.registered_checker());
        let mut found: Vec<Completion> = Vec::new();
        let mut add = |words: &mut dyn Iterator<Item = (&str, &str)>| {
            if found.len() == COMPLETIONS {
                return;
            }
            let mut words: Vec<(&str, &str)> = words.filter(|(reading, _)| matches(reading)).collect();
            words.sort_by_key(|(reading, _)| reading.chars().count());
            for (reading, surface) in words {
                if found.len() == COMPLETIONS {
                    return;
                }
                // 打ったかなのままの表記は、Enter で確定できる。
                if surface != shown && !found.iter().any(|known| known.surface == surface) {
                    found.push(Completion {
                        reading: reading.to_string(),
                        surface: surface.to_string(),
                    });
                }
            }
        };
        add(&mut { registered });
        add(&mut { phrases });
        add(&mut self.learning.conversions_from(&prefix).filter(|(reading, surface)| self.is_usable(reading, surface)));
        found
    }

    /// 補完を選んでいる間の打鍵。
    fn handle_completing(&mut self, mut completing: Completing, key: Key, time_ms: u64) -> Step {
        let count = completing.items.len();
        match key {
            Key::Tab | Key::Space | Key::Down => completing.selected = (completing.selected + 1) % count,
            Key::ShiftTab | Key::Up => completing.selected = (completing.selected + count - 1) % count,
            Key::Enter => return Step::commit(self.commit_completion(completing)),
            Key::Char(digit @ '1'..='9') => {
                let index = digit as usize - '1' as usize;
                if index < count {
                    completing.selected = index;
                    return Step::commit(self.commit_completion(completing));
                }
            }
            // 選んだまま次の文字を打ったら、変換中と同じく、確定して入力を続ける。
            Key::Char(_) => {
                let committed = self.commit_completion(completing);
                let mut step = self.idle_key(key, time_ms);
                step.commit.insert_str(0, &committed);
                return step;
            }
            Key::Escape | Key::Backspace => {
                // 選んでいた時間を、打鍵が止まった時間に数えない。
                completing.composing.last_key_ms = Some(time_ms);
                self.state = State::Composing(completing.composing);
                return Step::consume();
            }
            // 入力中のかなへの操作。選ぶのをやめて、かなに対して行う。
            Key::Henkan | Key::Katakana | Key::Hiragana | Key::Symbols | Key::ForceEnglish => {
                return self.handle_composing(completing.composing, key, time_ms);
            }
            Key::Left | Key::Right | Key::Home | Key::End | Key::ShiftLeft | Key::ShiftRight => {}
            Key::Muhenkan => unreachable!("handled before the state"),
            Key::Other | Key::Forget => {
                return Step::commit_and_pass(self.commit_completion(completing));
            }
        }
        self.state = State::Completing(completing);
        Step::consume()
    }

    /// 選んでいる補完で確定する。戻り値は、確定する文字列。登録した語と、もう覚えている語なので、学習には記録しない。
    fn commit_completion(&mut self, completing: Completing) -> String {
        let text = completing.surface().to_string();
        self.state = State::Idle;
        self.remember_committed(completing.recalled());
        text
    }

    /// 打鍵が止まっていたかどうか。止まっていたら、次の文字の前に区切りの手がかりを付ける。
    /// かなになっていない打鍵 (`k`) の後では付けない。ローマ字の途中で考え込んだだけ。
    fn paused(&self, composing: &Composing, time_ms: u64) -> bool {
        let pause = self.config.pause_mark_ms;
        let end = composing.cursor.unwrap_or(composing.raw.len());
        let start = composing.marks.iter().filter(|mark| mark.hard && mark.at <= end).map(|mark| mark.at).max().unwrap_or(0);
        pause > 0
            && !composing.raw.is_empty()
            && !composing.marks.iter().any(|mark| mark.at == end)
            && composing.last_key_ms.is_some_and(|last| time_ms.saturating_sub(last) >= pause)
            && RomajiTable::global().parse(&composing.raw[start..end]).pending.is_empty()
    }

    /// 文節の打ち直しをやめて、打ち直す前の変換に戻る。打ち直していなければ、何も入力していない状態に戻る。
    fn cancel_reentry(&mut self, composing: Composing) -> Step {
        if let Some(reentry) = composing.reentry {
            self.state = State::Converting(reentry.original);
        }
        Step::consume()
    }

    fn remember_cancelled(&mut self, composing: Composing) {
        if marked_reading(&composing.raw, &composing.marks).chars().count() < CANCELLED_MIN_CHARS {
            return;
        }
        // 「かな」で付けた区切りは、ローマ字の読み方を変える。区切りがあれば、区切りごとに読んだかなを覚える。
        let raw = if composing.marks.iter().any(|mark| mark.hard) {
            marked_reading(&composing.raw, &composing.marks)
        } else {
            composing.raw
        };
        self.cancelled.retain(|known| known.raw != raw);
        self.cancelled.insert(
            0,
            Cancelled {
                raw,
                rejected: composing.rejected,
                recent: true,
            },
        );
        self.cancelled.truncate(CANCELLED_INPUTS);
    }

    /// 確定した入力を覚える。かよいじメニューで、かなの入力に戻せる。
    fn remember_committed(&mut self, recalled: Recalled) {
        if marked_reading(&recalled.raw, &recalled.marks).chars().count() < RECALLED_MIN_CHARS {
            return;
        }
        self.recalled = Some(recalled);
        for cancelled in &mut self.cancelled {
            cancelled.recent = false;
        }
    }

    /// 打鍵列から、変換する読みと前提を作る。「かな」キーの区切りごとにローマ字として読み、読めない所は
    /// 英単語として読む。`correct` なら、打ち間違いを補正する。
    fn plan(&self, raw: &str, marks: &[Mark], correct: bool) -> Plan {
        let mut plan = Plan {
            reading: String::new(),
            hints: Hints::default(),
            english: Vec::new(),
            typed: Vec::new(),
        };
        for (start, piece) in pieces(raw, marks) {
            let offset = plan.reading.chars().count();
            if offset > 0 {
                plan.hints.hard.push(offset);
                plan.typed.push(Unit::boundary());
            }
            if let Some(anglicized) = self.converter.anglicize(piece) {
                let mut end = 0;
                for (&start, (_, word)) in anglicized.starts.iter().zip(&anglicized.words) {
                    plan.typed.extend(settled_units(&piece[end..start]));
                    plan.typed.push(Unit::literal(word));
                    end = start + word.len();
                }
                plan.typed.extend(settled_units(&piece[end..]));
                for (position, word) in anglicized.words {
                    let at = offset + position;
                    // 英単語は、前の文節に付けずに、そこから文節を始める。
                    if at > 0 && !plan.hints.hard.contains(&at) {
                        plan.hints.hard.push(at);
                    }
                    plan.english.push((at, word));
                }
                plan.reading.push_str(&anglicized.reading);
                continue;
            }
            let reading = kana_reading(piece);
            let corrected = if correct {
                self.converter
                    .correct_reading(piece, reading.clone(), |reading| !self.chosen(reading).is_empty())
            } else {
                reading.clone()
            };
            // 補正で読みが変わったら、打鍵の位置と読みの位置が合わない。手がかりは使わない。
            if corrected != reading {
                plan.typed.push(Unit::literal(&corrected));
            } else {
                plan.typed.extend(settled_units(piece));
                let length = reading.chars().count();
                for mark in marks.iter().filter(|mark| !mark.hard && mark.at > start && mark.at < start + piece.len()) {
                    let position = kana_reading(&piece[..mark.at - start]).chars().count();
                    if position > 0 && position < length {
                        plan.hints.soft.push(offset + position);
                    }
                }
            }
            plan.reading.push_str(&corrected);
        }
        plan
    }

    /// 区切りを付けた入力の、ここまでの読みを変換した結果を作り直す。区切りが無ければ空にする。
    fn refresh_live(&self, composing: &mut Composing) {
        composing.live.clear();
        if composing.marks.is_empty() || composing.reentry.is_some() || composing.retype.is_some() {
            return;
        }
        let plan = self.plan(&composing.raw, &composing.marks, false);
        let clauses = self.converter.clauses_with(&plan.reading, &plan.hints);
        let count = clauses.len();
        let mut begin = 0;
        for (index, (reading, surface)) in clauses.into_iter().enumerate() {
            let english = plan.english.iter().find(|(at, _)| *at == begin).map(|(_, word)| word.as_str());
            let chars = reading.chars().count();
            begin += chars;
            let shown = match english.and_then(|word| surface.strip_prefix(word).map(|rest| (word, rest))) {
                Some((word, rest)) => {
                    let trailing = index + 1 < count && !plan.english.iter().any(|(at, _)| *at == begin);
                    spaced(word, rest, index > 0, trailing)
                }
                None => self.usable_conversions(&reading).into_iter().next().unwrap_or(surface),
            };
            composing.live.push(LiveClause { chars, surface: shown });
        }
    }

    /// 文節のうち英単語で始まるものの候補を、前後に空白を入れた英単語にする。
    /// `preceded` は、`segments` の前にも文節があるかどうか。
    fn space_english(&self, segments: &mut [ConvertingSegment], english: &[(usize, String)], preceded: bool) {
        let count = segments.len();
        let mut begin = 0;
        for (index, segment) in segments.iter_mut().enumerate() {
            let at = begin;
            begin += segment.reading.chars().count();
            let Some((_, word)) = english.iter().find(|(position, _)| *position == at) else {
                continue;
            };
            let Some(rest) = segment.candidates[0].surface.strip_prefix(word.as_str()).map(str::to_string) else {
                continue;
            };
            // 英単語が続く時は、間の空白を後ろの単語の側に 1 つだけ入れる。
            let (leading, trailing) = (preceded || index > 0, index + 1 < count && !english.iter().any(|(position, _)| *position == begin));
            let mut capitalized = word.clone();
            capitalized[..1].make_ascii_uppercase();
            let mut surfaces = vec![
                spaced(word, &rest, leading, trailing),
                spaced(&capitalized, &rest, leading, trailing),
                spaced(&word.to_ascii_uppercase(), &rest, leading, trailing),
                // 英単語ではなかった時のために、打鍵をかなとして読んだものも選べるようにする。
                format!("{}{rest}", kana_reading(word)),
            ];
            surfaces.dedup();
            segment.english = true;
            segment.candidates = surfaces
                .into_iter()
                .map(|surface| Candidate {
                    surface,
                    learnable: false,
                })
                .collect();
            segment.selected = 0;
        }
    }

    fn begin_conversion(&mut self, composing: Composing, form: Form) -> Step {
        if composing.reentry.is_some() {
            return self.convert_reentry(composing, form);
        }
        let plan = if form != Form::Words {
            Plan {
                reading: marked_reading(&composing.raw, &composing.marks),
                hints: Hints::default(),
                english: Vec::new(),
                typed: settled_pieces(&composing.raw, &composing.marks),
            }
        } else {
            self.plan(&composing.raw, &composing.marks, true)
        };
        let mut segments: Vec<ConvertingSegment> = if form != Form::Words {
            // 字種を決めて変換する時は、文節に区切らずに全体を 1 つとして扱う。
            let mut segment = self.learned(self.converter.segment(&plan.reading, None));
            self.select_form(&mut segment, form);
            vec![segment]
        } else {
            let converted = self.converter.segments_with(&plan.reading, &plan.hints);
            converted.into_iter().map(|segment| self.learned(segment)).collect()
        };
        let alone = segments.len() == 1;
        self.drop_abbreviations(&mut segments, alone);
        self.space_english(&mut segments, &plan.english, false);
        if form != Form::Symbols {
            self.offer_english_words(&mut segments, &plan.typed, 0);
        }
        let converted_ends = if form != Form::Words { Vec::new() } else { segment_ends(&segments) };
        let mut converting = Converting {
            raw: composing.raw,
            marks: composing.marks,
            segments,
            focus: 0,
            converted_ends,
            untouched: form == Form::Words && plan.english.is_empty(),
            hints: plan.hints,
            english: plan.english,
            typed: plan.typed,
            narrowing: None,
            preferred: false,
            rejected: composing.rejected,
            forgotten: Vec::new(),
        };
        if form != Form::Symbols {
            self.offer_emoji_search(&mut converting);
        }
        self.state = State::Converting(converting);
        Step::consume()
    }

    /// 打ち直した文節と、その後ろの文節を変換し直す。前の文節は、選んだ表記のまま残して、変換の前提にする。
    /// 後ろの文節に付いていた区切りと英単語は、打ち直した文節の長さに合わせてずらして引き継ぐ。
    fn convert_reentry(&mut self, composing: Composing, form: Form) -> Step {
        let reentry = composing.reentry.expect("re-entering a segment");
        let original = &reentry.original;
        let chars = |segments: &[ConvertingSegment]| -> usize {
            segments.iter().map(|segment| segment.reading.chars().count()).sum()
        };
        let before = reentry.before().to_vec();
        let before_chars = chars(&before);
        let after_start = before_chars + original.segments[original.focus].reading.chars().count();
        let after: String = reentry.after().iter().map(|segment| segment.reading.as_str()).collect();
        let mut plan = if form != Form::Words {
            // 字種を決めて変換する文節は、英単語として読まない。
            Plan {
                reading: marked_reading(&composing.raw, &composing.marks),
                hints: Hints::default(),
                english: Vec::new(),
                typed: settled_pieces(&composing.raw, &composing.marks),
            }
        } else {
            self.plan(&composing.raw, &composing.marks, true)
        };
        let typed = plan.reading.chars().count();
        if !after.is_empty() {
            // 打ち直した文節は、後ろの文節とつなげない。
            plan.hints.hard.push(typed);
            plan.reading.push_str(&after);
        }
        let moved = |position: usize| (position > after_start).then(|| typed + position - after_start);
        plan.hints.hard.extend(original.hints.hard.iter().filter_map(|&position| moved(position)));
        plan.hints.soft.extend(original.hints.soft.iter().filter_map(|&position| moved(position)));
        plan.english.extend(
            original
                .english
                .iter()
                .filter(|(position, _)| *position >= after_start)
                .map(|(position, word)| (typed + position - after_start, word.clone())),
        );
        plan.hints.left = before
            .last()
            .and_then(|segment| self.converter.right_id(&segment.reading, segment.surface()));
        let mut tail: Vec<ConvertingSegment> = if form != Form::Words {
            let mut segment = self.learned(self.converter.segment(&plan.reading[..plan.reading.len() - after.len()], None));
            self.select_form(&mut segment, form);
            let rest = self.converter.segments_with(&after, &plan.hints.tail(typed));
            std::iter::once(segment).chain(rest.into_iter().map(|segment| self.learned(segment))).collect()
        } else {
            let converted = self.converter.segments_with(&plan.reading, &plan.hints);
            converted.into_iter().map(|segment| self.learned(segment)).collect()
        };
        self.space_english(&mut tail, &plan.english, !before.is_empty());
        let mut before = before;
        if let Some(last) = before.last_mut().filter(|_| !tail.is_empty()) {
            // 前の文節が英単語なら、その後ろの空白を、後ろに続く文節に合わせる。英単語が続くなら、空白は後ろの単語の側にある。
            let start = before_chars - last.reading.chars().count();
            let next_is_english = plan.english.iter().any(|(position, _)| *position == 0);
            if let Some((_, word)) = original.english.iter().find(|(position, _)| *position == start) {
                let bare = last.reading == *word;
                for candidate in last.candidates.iter_mut().filter(|candidate| !candidate.learnable) {
                    let trimmed = candidate.surface.trim_end_matches(' ');
                    let is_word = trimmed.trim_start_matches(' ').eq_ignore_ascii_case(word);
                    if bare && is_word {
                        candidate.surface = if next_is_english { trimmed.to_string() } else { format!("{trimmed} ") };
                    }
                }
            }
        }
        // 変換全体での位置に直す。前の文節の区切りと英単語は、そのまま残す。
        let mut hints = Hints {
            hard: original.hints.hard.iter().copied().filter(|&position| position <= before_chars).collect(),
            soft: original.hints.soft.iter().copied().filter(|&position| position <= before_chars).collect(),
            left: None,
        };
        hints.hard.extend(plan.hints.hard.iter().map(|position| position + before_chars));
        hints.soft.extend(plan.hints.soft.iter().map(|position| position + before_chars));
        if before_chars > 0 && !hints.hard.contains(&before_chars) {
            hints.hard.push(before_chars);
        }
        hints.hard.sort_unstable();
        let mut english: Vec<(usize, String)> =
            original.english.iter().filter(|(position, _)| *position < before_chars).cloned().collect();
        english.extend(plan.english.into_iter().map(|(position, word)| (position + before_chars, word)));
        // 打ち直した文節の打鍵は、前後の文節の打鍵とつながらない。
        let mut typed_units = units_between(&original.typed, 0, before_chars);
        typed_units.push(Unit::boundary());
        typed_units.append(&mut plan.typed);
        typed_units.push(Unit::boundary());
        typed_units.extend(units_between(&original.typed, after_start, after_start + after.chars().count()));
        let alone = before.is_empty() && tail.len() == 1;
        self.drop_abbreviations(&mut tail, alone);
        // 記号だけに絞るのは、打ち直した文節だけ。
        let skipped = usize::from(form == Form::Symbols);
        let skipped_chars = chars(&tail[..skipped]);
        self.offer_english_words(&mut tail[skipped..], &typed_units, before_chars + skipped_chars);
        let focus = before.len();
        let mut segments = before;
        segments.append(&mut tail);
        // かなに戻った時に続きから打てるように、読みを打鍵列の代わりにする。区切りは、読みの位置から作り直す。
        let raw: String = segments.iter().map(|segment| segment.reading.as_str()).collect();
        let offset = |position: usize| raw.char_indices().nth(position).map(|(offset, _)| offset);
        let mut marks: Vec<Mark> = hints
            .hard
            .iter()
            .map(|&position| (position, true))
            .chain(hints.soft.iter().map(|&position| (position, false)))
            .filter_map(|(position, hard)| offset(position).map(|at| Mark { at, hard }))
            .collect();
        marks.sort_by_key(|mark| mark.at);
        marks.dedup_by_key(|mark| mark.at);
        let mut converting = Converting {
            marks,
            converted_ends: segment_ends(&segments),
            segments,
            focus,
            hints,
            english,
            typed: typed_units,
            narrowing: None,
            untouched: false,
            preferred: reentry.original.preferred,
            rejected: reentry.original.rejected,
            forgotten: reentry.original.forgotten,
            raw,
        };
        if form != Form::Symbols {
            self.offer_emoji_search(&mut converting);
        }
        self.state = State::Converting(converting);
        Step::consume()
    }

    /// 変換の先頭の候補を選び直せる読みと、変換を始めているかどうか。
    ///
    /// かなを入力している間と、変換を始めてから打鍵が無い間だけ返す。かなを入力している間に返すのは、
    /// 変換を始める前に選び終えておけるようにするため。文節を打ち直している間は返さない。
    pub fn conversion_reading(&self) -> Option<(String, bool)> {
        match &self.state {
            State::Composing(composing) if composing.reentry.is_none() && composing.retype.is_none() => {
                Some((marked_reading(&composing.raw, &composing.marks), false))
            }
            State::Converting(converting) if converting.untouched => Some((converting.reading(), true)),
            _ => None,
        }
    }

    /// 変換に手を付けたとみなして、置き換えられる時間を終わらせる。エンジンに渡さない打鍵があった時に呼ぶ。
    pub fn touch(&mut self) {
        if let State::Converting(converting) = &mut self.state {
            converting.untouched = false;
        }
    }

    /// 読み全体の、辞書の変換の上位 `limit` 件。コストの小さい順。入力中の読みなら、利用者が付けた区切りを守る。
    pub fn conversions(&self, reading: &str, limit: usize) -> Vec<Conversion> {
        self.converter.convert_with(reading, limit, &self.hints_for(reading))
    }

    /// 入力中の読みに利用者が付けた区切り。`reading` が入力中の読みでなければ、区切りは無い。
    fn hints_for(&self, reading: &str) -> Hints {
        match &self.state {
            State::Converting(converting) if converting.reading() == reading => converting.hints.clone(),
            State::Composing(composing) if !composing.marks.is_empty() => {
                let plan = self.plan(&composing.raw, &composing.marks, false);
                if plan.reading == reading {
                    plan.hints
                } else {
                    Hints::default()
                }
            }
            _ => Hints::default(),
        }
    }

    /// 学習の内容が変わるたびに変わる番号。学習が変わると、同じ読みでも辞書の変換が変わる。
    pub fn learning_revision(&self) -> u64 {
        self.learning_revision
    }

    /// 変換の先頭の候補を、外 (言語モデル) で選び直しているかどうかを伝える。
    ///
    /// 選び直している間は、利用者が選び直した文節だけを覚える (`commit`)。出たままの表記を確定しただけの文節まで
    /// 覚えると、言語モデルが文に合わせて選んだ表記が、その読みに固定されてしまう。
    pub fn set_advised(&mut self, advised: bool) {
        self.advised = advised;
    }

    /// 読み全体の変換を `surface` に置き換える。`surface` は、`conversions` が返した表記から選んだもの。
    ///
    /// 置き換えるのは、変換を始めてから打鍵が無く、読みが変わっていない時だけ。利用者が候補を選んだり
    /// 区切り直したりした後では、見ている変換を変えない。表示が変わらなかった時は `None` を返す。
    ///
    /// 利用者が選んだ表記 (`chosen`) は、置き換えた後も文節の先頭に置く。その表記が出ている文節の区切りや、
    /// 区切り直して覚えた語を、`surface` が変えてしまう時は置き換えない。利用者が付けた区切りも守る。
    pub fn prefer_conversion(&mut self, reading: &str, surface: &str, limit: usize) -> Option<Output> {
        let State::Converting(converting) = &self.state else {
            return None;
        };
        if !converting.untouched || converting.reading() != reading {
            return None;
        }
        let mut segments: Vec<ConvertingSegment> = self
            .converter
            .segments_of(reading, surface, limit, &converting.hints)?
            .into_iter()
            .map(|segment| self.with_candidates_first(self.chosen(&segment.reading).to_vec(), segment))
            .collect();
        let shown = |segments: &[ConvertingSegment]| -> Vec<(String, String)> {
            segments
                .iter()
                .map(|segment| (segment.reading.clone(), segment.surface().to_string()))
                .collect()
        };
        if shown(&segments) == shown(&converting.segments) {
            return None;
        }
        // 利用者が選んだ表記が出ている文節は、同じ位置に同じ読みで残す。
        let spans = segment_spans(&segments);
        let keeps_choices = segment_spans(&converting.segments)
            .iter()
            .filter(|(_, reading)| !self.chosen(reading).is_empty())
            .all(|span| spans.contains(span));
        // 区切り直して覚えた語の表記は、出ている数を減らさない。
        let text = |segments: &[ConvertingSegment]| -> String {
            segments.iter().map(ConvertingSegment::surface).collect()
        };
        let (before, after) = (text(&converting.segments), text(&segments));
        let keeps_phrases = self
            .learning
            .phrase_surfaces()
            .filter(|(phrase, _)| reading.contains(phrase))
            .all(|(_, surface)| after.matches(surface).count() >= before.matches(surface).count());
        // 登録した語が出ている位置には、同じ語を残す。
        let shown = |segments: &[ConvertingSegment]| -> Vec<(usize, String)> {
            let mut begin = 0;
            let mut shown = Vec::new();
            for segment in segments {
                let words = self.converter.registered_in(&segment.reading).into_iter();
                let used = words.filter(|(position, _, word)| match position {
                    0 => segment.surface().starts_with(word),
                    _ => segment.surface().contains(word),
                });
                shown.extend(used.map(|(position, _, word)| (begin + position, word.to_string())));
                begin += segment.reading.chars().count();
            }
            shown
        };
        let kept = shown(&segments);
        let keeps_registered = shown(&converting.segments).iter().all(|word| kept.contains(word));
        if !keeps_choices || !keeps_phrases || !keeps_registered {
            return None;
        }
        let State::Converting(mut converting) = std::mem::replace(&mut self.state, State::Idle) else {
            unreachable!("the state was checked above");
        };
        converting.converted_ends = segment_ends(&segments);
        self.offer_english_words(&mut segments, &converting.typed, 0);
        converting.segments = segments;
        converting.focus = 0;
        converting.preferred = true;
        self.offer_emoji_search(&mut converting);
        self.state = State::Converting(converting);
        Some(self.output(Step::consume()))
    }

    /// 文節の読みに、利用者が選んだ表記。無ければ空。
    ///
    /// 候補を選び直して確定した読み (`Learning::is_picked`) は、覚えている表記をそのまま返す。
    /// その印が無い読み (印を付けるようになる前の記録と、出たままの表記を確定した記録) は、覚えている表記が 1 つだけで、
    /// それがその読みの辞書の変換の先頭と同じなら、選んだものとは扱わない。
    fn chosen(&self, reading: &str) -> Vec<String> {
        let learned = self.usable_conversions(reading);
        if self.is_picked(reading) {
            return learned;
        }
        let [only] = &learned[..] else {
            return learned;
        };
        let default = self.converter.convert(reading, 1);
        if default.first().is_some_and(|conversion| conversion.surface == *only) {
            return Vec::new();
        }
        learned
    }

    /// 文節の読みの候補を、利用者が選び直して確定したかどうか。最後に選んだ表記が、登録を消した語を使ったものなら false。
    fn is_picked(&self, reading: &str) -> bool {
        self.learning.is_picked(reading)
            && self.learning.conversions(reading).first() == self.usable_conversions(reading).first()
    }

    /// 文節の読みに覚えている表記のうち、今も作れるもの。登録を消した語を使った表記を除く。
    fn usable_conversions(&self, reading: &str) -> Vec<String> {
        self.learning.conversions(reading).iter().filter(|surface| self.is_usable(reading, surface)).cloned().collect()
    }

    /// 覚えている表記を、今も作れるかどうか。登録を消した語を使った表記なら false。
    fn is_usable(&self, reading: &str, surface: &str) -> bool {
        let mut words = self.learning.registered_words(reading, surface).iter();
        words.all(|(reading, surface)| self.converter.is_registered(reading, surface))
    }

    /// 利用者が以前に確定した表記を、候補の先頭に置く。
    fn learned(&self, segment: converter::Segment) -> ConvertingSegment {
        // 出たままの表記を確定しただけの記録は、後から登録した語より先に出さない。
        let registered = !self.converter.registered_in(&segment.reading).is_empty();
        let first = if registered && !self.is_picked(&segment.reading) {
            Vec::new()
        } else {
            self.usable_conversions(&segment.reading)
        };
        self.with_candidates_first(first, segment)
    }

    /// 短縮よみは、入力の全体が 1 つの文節の時 (`alone`) だけ候補にする。
    ///
    /// `rebuilt` は、候補を作り直した文節だけ。ほかの文節では、利用者が選んだ候補を消すことがある。短縮よみと同じ表記を
    /// 足しうる `offer_english_words` より前に呼ぶ。
    fn drop_abbreviations(&self, rebuilt: &mut [ConvertingSegment], alone: bool) {
        if alone {
            return;
        }
        for segment in rebuilt {
            let mut index = 0;
            while index < segment.candidates.len() {
                if self.converter.is_abbreviation(&segment.reading, &segment.candidates[index].surface) {
                    segment.candidates.remove(index);
                    segment.selected -= usize::from(segment.selected > index);
                } else {
                    index += 1;
                }
            }
        }
    }

    /// `first` の表記を、文節の候補の先頭に置く。
    fn with_candidates_first(&self, first: Vec<String>, segment: converter::Segment) -> ConvertingSegment {
        let mut candidates: Vec<Candidate> = first
            .into_iter()
            .map(|surface| Candidate {
                surface,
                learnable: true,
            })
            .collect();
        for candidate in segment.candidates {
            if !candidates.iter().any(|known| known.surface == candidate.surface) {
                candidates.push(candidate);
            }
        }
        ConvertingSegment {
            reading: segment.reading,
            candidates,
            selected: 0,
            emoji_search_at: None,
            english: false,
        }
    }

    /// 文節の候補から、`form` の表記を選ぶ。`Form::Symbols` では、ほかの候補を除く。記号が無ければ何も変えない。
    fn select_form(&self, segment: &mut ConvertingSegment, form: Form) {
        match form {
            Form::Words => {}
            Form::Katakana => select_surface(segment, to_katakana(&segment.reading)),
            Form::Hiragana => select_surface(segment, segment.reading.clone()),
            Form::Symbols => {
                let symbols = self.converter.symbols(&segment.reading);
                if !symbols.is_empty() {
                    segment.candidates = symbols;
                    segment.selected = 0;
                    segment.emoji_search_at = None;
                }
            }
        }
    }

    /// 変換が「えもじ」の 1 文節だけなら、単語の「絵文字」の次に、絵文字モードに入る候補を置く。
    /// 文節がほかにもある時は置かない。絵文字は、確定した文字列の後ろにしか入れられない。
    fn offer_emoji_search(&self, converting: &mut Converting) {
        for segment in &mut converting.segments {
            if let Some(at) = segment.emoji_search_at.take() {
                segment.candidates.remove(at);
                if segment.selected >= at {
                    segment.selected = segment.selected.saturating_sub(1);
                }
            }
        }
        let [segment] = converting.segments.as_mut_slice() else {
            return;
        };
        if segment.reading != EMOJI_SEARCH_READING || self.converter.emoji().is_none() {
            return;
        }
        let at = segment.candidates.len().min(1);
        segment.candidates.insert(
            at,
            Candidate {
                surface: EMOJI_SEARCH_CANDIDATE.to_string(),
                learnable: false,
            },
        );
        if segment.selected >= at {
            segment.selected += 1;
        }
        segment.emoji_search_at = Some(at);
    }

    /// 候補を選んでいる文節を 1 文字伸ばす、または縮める。後ろの文節は変換し直す。
    fn resize_segment(&self, converting: &mut Converting, grow: bool) {
        let focus = converting.focus;
        let mut head: Vec<char> = converting.segments[focus].reading.chars().collect();
        let mut tail: Vec<char> = converting.segments[focus + 1..]
            .iter()
            .flat_map(|segment| segment.reading.chars())
            .collect();
        if grow {
            if tail.is_empty() {
                return;
            }
            head.push(tail.remove(0));
        } else {
            if head.len() <= 1 {
                return;
            }
            tail.insert(0, head.pop().expect("more than one character"));
        }
        let before: usize = converting.segments[..focus].iter().map(|segment| segment.reading.chars().count()).sum();
        // 後ろの文節では、利用者が付けた区切りを守る。伸び縮みさせた文節は、利用者が決めた範囲を優先する。
        let hints = converting.hints.tail(before + head.len());
        let head: String = head.into_iter().collect();
        let tail: String = tail.into_iter().collect();
        converting.segments.truncate(focus);
        converting.segments.push(self.learned(self.converter.segment(&head, None)));
        for segment in self.converter.segments_with(&tail, &hints) {
            converting.segments.push(self.learned(segment));
        }
        let alone = converting.segments.len() == 1;
        self.drop_abbreviations(&mut converting.segments[focus..], alone);
        // 作り直した文節にも、英単語の空白と、覚えない扱いを付け直す。
        let english: Vec<(usize, String)> = converting
            .english
            .iter()
            .filter(|(position, _)| *position >= before)
            .map(|(position, word)| (position - before, word.clone()))
            .collect();
        self.space_english(&mut converting.segments[focus..], &english, focus > 0);
        // 伸び縮みで英単語の途中から始まるようになった文節は、英単語の候補にならない。それも覚えない。
        let mut begin = before;
        for segment in &mut converting.segments[focus..] {
            let end = begin + segment.reading.chars().count();
            let overlaps = converting.english.iter().any(|(position, word)| begin < position + word.len() && *position < end);
            segment.english |= overlaps;
            begin = end;
        }
        self.offer_english_words(&mut converting.segments[focus..], &converting.typed, before);
    }

    /// ローマ字として読める英単語 (`api`、`made`) で始まる文節に、英単語のままの候補を足す。`begin` は、`segments` の
    /// 前の読みの長さ (文字数)。
    ///
    /// 普通の日本語と重なる語 (まで、あれ) が多いので、先頭の候補は変えずに末尾に置く。学習にも覚えない。
    fn offer_english_words(&self, segments: &mut [ConvertingSegment], typed: &[Unit], begin: usize) {
        let mut begin = begin;
        for segment in segments {
            let end = begin + segment.reading.chars().count();
            let units = units_between(typed, begin, end);
            begin = end;
            let Some((word, rest)) = self.leading_english_word(&units).filter(|_| !segment.english) else {
                continue;
            };
            let mut capitalized = word.clone();
            capitalized[..1].make_ascii_uppercase();
            for word in [word.clone(), capitalized, word.to_ascii_uppercase()] {
                let surface = format!("{word}{rest}");
                if !segment.candidates.iter().any(|known| known.surface == surface) {
                    segment.candidates.push(Candidate { surface, learnable: false });
                }
            }
        }
    }

    /// 打鍵の先頭の英単語と、残りのかな。英単語が長くなるように分ける。
    ///
    /// 英単語にするのは、かなとして読めた打鍵だけで、「かな」キーの区切りをまたがない。英単語の終わりは、かなの切れ目に限る。
    /// `apiso` を `apis` と「お」に分けない。`nn` だけは間でも分ける
    /// (`openni` は「おぺんい」と読まれているが、`open` と「に」のつもりで打っている)。
    fn leading_english_word(&self, typed: &[Unit]) -> Option<(String, String)> {
        let typed = &typed[typed.iter().take_while(|unit| unit.is_boundary()).count()..];
        let mut raw = String::new();
        let mut found = None;
        for (index, unit) in typed.iter().enumerate().take_while(|(_, unit)| !unit.is_boundary() && unit.is_kana()) {
            if raw.len() + unit.raw.len() > *ENGLISH_WORD_CHARS.end() {
                break;
            }
            raw.push_str(&unit.raw);
            let after = &typed[index + 1..];
            let marked = after.first().is_some_and(Unit::is_boundary);
            if unit.raw == "nn" && self.converter.is_english_word(&raw[..raw.len() - 1]) {
                let next = after.first().map_or("", |next| next.raw.as_str());
                let rest = kana_reading(&format!("n{next}")) + &joined_out(after.get(1..).unwrap_or(&[]));
                if follows_word(&rest) {
                    found = Some((raw[..raw.len() - 1].to_string(), rest));
                }
            }
            if self.converter.is_english_word(&raw) {
                let rest = joined_out(after);
                if follows_word(&rest) || (marked && has_no_letters(&rest)) {
                    found = Some((raw.clone(), rest));
                }
            }
        }
        found
    }

    fn handle_converting(&mut self, mut converting: Converting, key: Key, time_ms: u64) -> Step {
        if converting.narrowing.is_some() {
            return self.handle_narrowing(converting, key, time_ms);
        }
        match key {
            Key::Space | Key::Down => {
                let segment = converting.focused();
                segment.selected = (segment.selected + 1) % segment.candidates.len();
                self.state = State::Converting(converting);
                Step::consume()
            }
            Key::Up => {
                let segment = converting.focused();
                segment.selected = (segment.selected + segment.candidates.len() - 1) % segment.candidates.len();
                self.state = State::Converting(converting);
                Step::consume()
            }
            // 候補を選んでいる文節を打ち直す。前後の文節は、そのまま表示しておく。
            Key::Henkan => {
                converting.decline_emoji_search();
                self.state = State::Composing(Composing {
                    last_key_ms: Some(time_ms),
                    reentry: Some(Box::new(Reentry { original: converting })),
                    ..Composing::default()
                });
                Step::consume()
            }
            Key::Left | Key::Right => {
                converting.focus = if key == Key::Left {
                    converting.focus.saturating_sub(1)
                } else {
                    (converting.focus + 1).min(converting.segments.len() - 1)
                };
                self.state = State::Converting(converting);
                Step::consume()
            }
            Key::ShiftLeft | Key::ShiftRight => {
                self.resize_segment(&mut converting, key == Key::ShiftRight);
                self.offer_emoji_search(&mut converting);
                self.state = State::Converting(converting);
                Step::consume()
            }
            Key::Char(digit @ '1'..='9') => {
                let per_page = self.config.candidates_per_page.max(1);
                let offset = digit as usize - '1' as usize;
                let segment = converting.focused();
                let index = segment.selected / per_page * per_page + offset;
                if offset >= per_page || index >= segment.candidates.len() {
                    self.state = State::Converting(converting);
                    return Step::consume();
                }
                segment.selected = index;
                // 最後の文節で選んだら確定する。それ以外は、次の文節へ進む。
                if converting.focus + 1 == converting.segments.len() {
                    return self.commit(converting);
                }
                converting.focus += 1;
                self.state = State::Converting(converting);
                Step::consume()
            }
            Key::Enter => self.commit(converting),
            Key::Backspace | Key::Escape => {
                let mut rejected = converting.rejected;
                let shown: String = converting.segments.iter().map(ConvertingSegment::committed_surface).collect();
                if !rejected.contains(&shown) {
                    rejected.push(shown);
                }
                let mut composing = Composing {
                    raw: converting.raw,
                    marks: converting.marks,
                    last_key_ms: Some(time_ms),
                    rejected,
                    ..Composing::default()
                };
                self.refresh_live(&mut composing);
                self.state = State::Composing(composing);
                Step::consume()
            }
            Key::ForceEnglish => Step::commit(converting.raw),
            Key::Katakana | Key::Hiragana | Key::Symbols => {
                let form = match key {
                    Key::Katakana => Form::Katakana,
                    Key::Hiragana => Form::Hiragana,
                    _ => Form::Symbols,
                };
                self.select_form(converting.focused(), form);
                self.state = State::Converting(converting);
                Step::consume()
            }
            Key::Forget => {
                self.forget_candidate(&mut converting);
                self.state = State::Converting(converting);
                Step::consume()
            }
            Key::Muhenkan => unreachable!("handled before the state"),
            Key::Char(NARROW_KEY) => {
                converting.start_narrowing();
                self.state = State::Converting(converting);
                Step::consume()
            }
            Key::Char(_) => {
                // 候補を選んだまま次の文字を打ったら、その候補で確定して入力を続ける。
                let committed = self.commit(converting);
                if let Some(search) = &mut self.emoji_search {
                    // 「絵文字を探す」を選んだまま打った文字は、検索語の 1 文字目にする。
                    if let Key::Char(c) = key {
                        search.type_char(c);
                    }
                    return committed;
                }
                let mut step = self.idle_key(key, time_ms);
                step.commit.insert_str(0, &committed.commit);
                step
            }
            Key::Tab | Key::ShiftTab | Key::Other | Key::Home | Key::End => {
                converting.decline_emoji_search();
                let committed = self.commit(converting);
                self.reset();
                Step::commit_and_pass(committed.commit)
            }
        }
    }

    /// 絞り込み中の打鍵。文字で読みを打ち、Space や矢印で選び、Enter で文節の候補に選ぶ。
    /// 数字は、絞り込む前と同じく、選んで次の文節へ進むか確定する。
    fn handle_narrowing(&mut self, mut converting: Converting, key: Key, time_ms: u64) -> Step {
        let narrowing = converting.narrowing.as_mut().expect("narrowing");
        let per_page = self.config.candidates_per_page.max(1);
        match key {
            Key::Char(digit @ '1'..='9') => {
                let offset = digit as usize - '1' as usize;
                let index = narrowing.selected / per_page * per_page + offset;
                if offset >= per_page || index >= narrowing.candidates.len() {
                    self.state = State::Converting(converting);
                    return Step::consume();
                }
                narrowing.selected = index;
                converting.finish_narrowing();
                if converting.focus + 1 == converting.segments.len() {
                    return self.commit(converting);
                }
                converting.focus += 1;
            }
            Key::Char(c) => {
                narrowing.raw.push(c);
                self.refresh_narrowing(&mut converting);
            }
            Key::Backspace if narrowing.raw.is_empty() => converting.narrowing = None,
            Key::Backspace => {
                let len = backspace_len(&narrowing.raw);
                narrowing.raw.truncate(narrowing.raw.len() - len);
                self.refresh_narrowing(&mut converting);
            }
            Key::Escape => converting.narrowing = None,
            Key::Space | Key::Down | Key::Henkan if !narrowing.candidates.is_empty() => {
                narrowing.selected = (narrowing.selected + 1) % narrowing.candidates.len();
            }
            Key::Up if !narrowing.candidates.is_empty() => {
                let count = narrowing.candidates.len();
                narrowing.selected = (narrowing.selected + count - 1) % count;
            }
            Key::Enter => {
                converting.finish_narrowing();
            }
            // Tab やショートカットは表示中の候補で確定してから通すので、絞り込みで選んでいる候補を
            // 文節の候補にしてから渡す。
            Key::Tab | Key::Other | Key::Home | Key::End => {
                converting.finish_narrowing();
                return self.handle_converting(converting, key, time_ms);
            }
            // 記号が無ければ、絞り込みも続ける。
            Key::Symbols if self.converter.symbols(&converting.segments[converting.focus].reading).is_empty() => {}
            Key::ForceEnglish | Key::Katakana | Key::Hiragana | Key::Symbols => {
                converting.narrowing = None;
                return self.handle_converting(converting, key, time_ms);
            }
            _ => {}
        }
        self.state = State::Converting(converting);
        Step::consume()
    }

    /// 選んでいる候補を学習から消して、文節の候補を出し直す。覚えていない候補では何もしない。
    /// 文節の区切りは変えない。見ている変換の、ほかの文節まで変わらないようにする。
    fn forget_candidate(&mut self, converting: &mut Converting) {
        let segment = converting.focused();
        let (reading, surface) = (segment.reading.clone(), segment.surface().to_string());
        if !self.learning.remembers(&reading, &surface) {
            return;
        }
        let words = self.learning.phrase_surfaces().filter(|&word| is_made_of(word, &reading, &surface));
        converting.forgotten.extend(words.map(|(reading, surface)| (reading.to_string(), surface.to_string())));
        let saved = self.learning.forget_surface(&reading, &surface);
        converting.forgotten.push((reading.clone(), surface));
        self.learning_saved(saved);
        self.relearn_phrases();
        let segment = converting.focused();
        let mut renewed = self.learned(self.converter.segment(&reading, None));
        renewed.english = segment.english;
        *segment = renewed;
        let before: usize = converting.segments[..converting.focus].iter().map(|segment| segment.reading.chars().count()).sum();
        let alone = converting.segments.len() == 1;
        let focused = &mut converting.segments[converting.focus..=converting.focus];
        self.drop_abbreviations(focused, alone);
        self.offer_english_words(focused, &converting.typed, before);
        self.offer_emoji_search(converting);
    }

    /// 学習をすべて消す。入力中の文字列は変えない。ファイルに書けなかった時は、その原因を返す
    /// (このエンジンの記録は消えていて、ファイルは次に記録する時に消し直す)。
    pub fn forget_learning(&mut self) -> io::Result<()> {
        if let State::Converting(converting) = &mut self.state {
            for segment in &converting.segments {
                let shown = &segment.candidates[segment.selected].surface;
                converting.forgotten.push((segment.reading.clone(), shown.clone()));
            }
        }
        let saved = self.learning.forget_all();
        self.learning_revision += 1;
        self.relearn_phrases();
        saved
    }

    fn refresh_narrowing(&self, converting: &mut Converting) {
        let (base, unnarrowed_selected) = converting.unnarrowed();
        let narrowing = converting.narrowing.as_mut().expect("narrowing");
        let reading = narrowing.reading();
        if reading.is_empty() {
            narrowing.candidates = base;
            narrowing.selected = unnarrowed_selected;
            return;
        }
        narrowing.candidates = self.converter.narrow(&base, &reading);
        narrowing.selected = 0;
    }

    /// すべての文節を、選択中の候補で確定する。「絵文字を探す」を選んだ文節があれば、ほかの文節を
    /// 確定して、絵文字モードに入る。
    fn commit(&mut self, converting: Converting) -> Step {
        let opens_emoji_search = converting.segments.iter().any(ConvertingSegment::opens_emoji_search);
        if self.config.learning {
            self.learn(&converting);
        } else if self.learning.has_unsaved() {
            // 止めている間は、覚えることも、違う候補を選んだ語を忘れることもしない。書けずに残っている変更
            // (明示的に忘れた候補など) だけは、記録している時と同じく、確定のたびに書き直す。
            let saved = self.learning.save();
            self.learning_saved(saved);
        }
        let text: String = converting
            .segments
            .iter()
            .filter(|segment| !segment.opens_emoji_search())
            .map(ConvertingSegment::surface)
            .collect();
        self.state = State::Idle;
        if opens_emoji_search {
            self.emoji_search = self.converter.emoji().cloned().map(EmojiSearch::new);
        } else {
            self.remember_committed(Recalled {
                raw: converting.raw,
                marks: converting.marks,
            });
        }
        Step::commit(text)
    }

    /// 確定する変換を学習に記録する。
    fn learn(&mut self, converting: &Converting) {
        // 変換を始めた時の文節。位置と読みが同じで、先頭の候補のままの文節は、利用者が選び直していない。
        let converted: Vec<(usize, usize)> = std::iter::once(0)
            .chain(converting.converted_ends.iter().copied())
            .zip(converting.converted_ends.iter().copied())
            .collect();
        let mut begin = 0;
        for segment in &converting.segments {
            let end = begin + segment.reading.chars().count();
            let candidate = &segment.candidates[segment.selected];
            let picked = segment.selected != 0 || !converted.contains(&(begin, end));
            // 言語モデルが選んだ変換は、言語モデルを止めた後に確定しても、出たままの表記を覚えない。
            let only_picked = self.advised || converting.preferred;
            // 英小文字が残る読みは、英単語かその断片か、かなにならなかった打鍵。英単語の文節の印 (`english`) は、
            // 伸び縮みや打ち直しで文節を作り直すと外れることがあるので、読みでも確かめる。
            let latin = segment.english || segment.reading.chars().any(|c| c.is_ascii_lowercase());
            let forgotten = segment.selected == 0
                && converting.forgotten.iter().any(|(reading, surface)| {
                    is_made_of((reading, surface), &segment.reading, &candidate.surface)
                });
            if candidate.learnable && !latin && !forgotten && (picked || !only_picked) {
                self.learn_conversion(&segment.reading, &candidate.surface, picked);
            }
            begin = end;
        }
        if !converting.segments.iter().any(ConvertingSegment::opens_emoji_search) {
            for (segments, merged) in converting.regrouped() {
                self.learn_phrase(&segments, merged);
            }
        }
    }

    /// 学習の保存の結果を受け取る。保存の時にほかのプロセスの記録を読み込んで、覚えた語が
    /// 変わっていたら、変換器に覚えさせ直す。覚えさせ直さないと、ほかのプロセスで忘れた語が
    /// このプロセスの変換に残り続ける。
    fn learning_saved(&mut self, saved: io::Result<()>) {
        if let Err(error) = saved {
            self.last_error = Some(error);
        }
        self.learning_revision += 1;
        if self.learning.take_outside_changes() {
            self.relearn_phrases();
        }
    }

    /// 変換器が覚えている語を、記録に合わせる。
    fn relearn_phrases(&mut self) {
        self.converter.forget_phrases();
        let registered = self.converter.registered_checker();
        for words in self.learning.usable_phrases(registered) {
            self.converter.learn_phrase(words);
        }
    }

    fn learn_conversion(&mut self, reading: &str, surface: &str, picked: bool) {
        // 区切り直して覚えた語と違う表記を選んだら、その語は忘れる。覚えたままにすると、
        // 文の途中ではその語が出続ける。
        if self.learning.phrase(reading).is_some_and(|known| known != surface) {
            self.forget_phrase(reading);
        }
        let registered = self.converter.registered_words(reading, surface);
        let saved = self.learning.record_choice(reading, surface, picked, registered);
        self.learning_saved(saved);
    }

    fn forget_phrase(&mut self, reading: &str) {
        self.converter.forget_phrase(reading);
        let saved = self.learning.forget_phrase(reading);
        self.learning_saved(saved);
    }

    /// 利用者が区切り直して確定した範囲 (文節ごとの読みと表記) を、1 語として覚える。
    /// 同じ読みを次に変換した時に先頭に出し、助詞が続く時や文の途中でも、変換に使う。
    ///
    /// 覚えるのは、範囲から末尾の助詞や助動詞を除いた部分。「かよい」「じを」を「通い」「路を」で
    /// 確定したら、「かよいじ」を「通い路」として覚える。助詞ごと覚えると、ほかの助詞が続く時に
    /// 効かない上に、後ろに続く語とのつながりを誤る。
    fn learn_phrase(&mut self, segments: &[(String, String)], merged: bool) {
        let converter = &self.converter;
        let mut words = Vec::new();
        for (reading, surface) in segments {
            // 辞書の語だけで作れない表記 (ひらがなのまま、カタカナ) を含む範囲は覚えない。
            // 語の前後のつながりを辞書から決められない。
            let Some(found) = converter.words(reading, surface) else {
                return;
            };
            words.extend(found);
        }
        // 辞書の付属語には、助詞や助動詞のほかに接尾語 (「路」「時」) も入っている。かなのままの
        // 付属語だけを助詞や助動詞とみなして除く。利用者が漢字で選んだ接尾語は、語の一部として残す。
        while words.last().is_some_and(|word| word.function && word.reading == word.surface) {
            words.pop();
        }
        let words: Vec<(String, String)> = words.into_iter().map(|word| (word.reading, word.surface)).collect();
        let reading: String = words.iter().map(|(reading, _)| reading.as_str()).collect();
        let surface: String = words.iter().map(|(_, surface)| surface.as_str()).collect();
        if reading.chars().count() > PHRASE_MAX_CHARS {
            return;
        }
        if words.len() < PHRASE_MIN_WORDS {
            // 文節をまとめて辞書の 1 語を選んだ時は、変換器が 2 つに分けてしまう語として覚える。
            // 覚えないと、次の変換でもまた分かれて、文節ごとに覚えた候補が当たらない。
            let split_by_converter = merged
                && words.len() == 1
                && converter
                    .convert(&reading, 1)
                    .first()
                    .is_none_or(|best| best.surface != surface);
            if !split_by_converter {
                return;
            }
        }
        if let Some(dropped) = self.learning.phrase_to_drop(&reading).map(str::to_string) {
            self.converter.forget_phrase(&dropped);
        }
        if !self.converter.learn_phrase(&words) {
            return;
        }
        let registered = self.converter.registered_among(words.clone());
        let saved = self.learning.record_phrase_with(&words, registered);
        self.learning_saved(saved);
        // 同じ読みの文節で以前に選んだ表記は忘れる。残すと、語より先に出る。
        // ここで語の表記を文節の選択として記録することはしない。「ゆきが」を「雪賀」と覚えた時に
        // 記録すると、「雪が積もる」の文節「ゆきが」まで「雪賀」になる。
        let saved = self.learning.retain_conversions(&reading, Retain::Equal(surface.clone()));
        self.learning_saved(saved);
        // この語を含む読みで以前に選んだ表記が残っていると、助詞が付いた読みでは、語を覚える前の
        // 選択が先頭に出続ける。変換にこの語が使われる読みに限って、語を使っていない選択を忘れる。
        for known in self.learning.readings_containing(&reading) {
            let uses_phrase = self
                .converter
                .convert(&known, 1)
                .first()
                .is_some_and(|best| best.surface.contains(&surface));
            if !uses_phrase {
                continue;
            }
            let saved = self.learning.retain_conversions(&known, Retain::Containing(surface.clone()));
            self.learning_saved(saved);
        }
    }
}

/// 文節を打ち直している間 (`Composing::retype`) に、かなの入力中とは働きの違うキーかどうか。
fn differs_in_retype(key: Key, nothing_typed: bool) -> bool {
    match key {
        Key::Backspace => nothing_typed,
        Key::Enter | Key::Tab | Key::Escape | Key::Space | Key::Other | Key::Forget => true,
        Key::Katakana | Key::Hiragana | Key::Symbols | Key::ForceEnglish => true,
        _ => false,
    }
}

/// 英単語の前後に空白を入れた表記。`rest` は、英単語に続く助詞など。日本語の文の中の英単語は、前後を空ける。
/// 文の先頭と末尾には空白を付けない。
fn spaced(word: &str, rest: &str, leading: bool, trailing: bool) -> String {
    let before = if leading { " " } else { "" };
    let after = if trailing || !rest.is_empty() { " " } else { "" };
    format!("{before}{word}{after}{rest}")
}

/// 最後の組の読みが、次に続く打鍵で変わるなら、かなに替える (「かん」の `n`、「かった」の 1 つ目の `t`)。
fn fix_last(units: &mut [Unit]) {
    if romaji_display(&joined_raw(units)) == joined_out(units) {
        return;
    }
    if let Some(last) = units.last_mut().filter(|last| last.is_kana()) {
        *last = last.fixed();
    }
}

/// 組の並びを、打鍵の `at` バイト目で分ける。
fn split_units_at(units: Vec<Unit>, at: usize) -> (Vec<Unit>, Vec<Unit>) {
    let mut end = 0;
    let count = units
        .iter()
        .take_while(|unit| {
            end += unit.raw.len();
            end <= at
        })
        .count();
    let kept: usize = units[..count].iter().map(|unit| unit.raw.len()).sum();
    let mut left = units;
    let mut right = left.split_off(count);
    // 組の途中までを残す時は、残す打鍵を 1 文字ずつの組にする。
    if kept < at && !right.is_empty() {
        let unit = right.remove(0);
        left.extend(unit.raw[..at - kept].chars().map(|c| Unit::literal(&c.to_string())));
    }
    (left, right)
}

/// `head` に `right` をつなげた時に、それぞれの読みが変わらないように、`right` の先頭からかなに替える組の数。
/// `heads` は、`head` の読みとして認めるもの。替えても読みが変わるなら `None`。
///
/// 英単語の綴りを直している所と、英単語の手前では、かなに替えない。替えると、英単語として読めなくなる。
fn fixed_count(head: &str, heads: &[String], right: &[Unit], converter: &Converter) -> Option<usize> {
    let out = joined_out(right);
    let keeps = |fixed: usize| {
        let tail: String = right.iter().enumerate().map(|(index, unit)| if index < fixed { &*unit.out } else { &*unit.raw }).collect();
        let shown = romaji_display(&format!("{head}{tail}"));
        shown.strip_suffix(out.as_str()).is_some_and(|shown| heads.iter().any(|head| head == shown))
    };
    if keeps(0) {
        return Some(0);
    }
    let raw = joined_raw(right);
    if converter.starts_with_english(&raw) || converter.has_english_across(&format!("{head}{raw}"), head.len()) {
        return None;
    }
    (1..=right.len()).find(|&fixed| keeps(fixed))
}

/// かなの入力中の Backspace で、打鍵列の末尾から消すバイト数。かな 1 文字分の打鍵を消す。
fn backspace_len(raw: &str) -> usize {
    let table = RomajiTable::global();
    let parsed = table.parse(raw);
    if !parsed.pending.is_empty() {
        return 1;
    }
    let Some((last, kept)) = parsed.segments.split_last() else {
        return raw.len();
    };
    if !last.raw.is_ascii() {
        return last.raw.len();
    }
    // 促音の規則 ("kk" → っ + k) は、次のかなと打鍵を共有する。「がっか」の "ka" をすべて消すと
    // "gak" になり、手前の「っ」まで消える。手前のかなが変わらない範囲で、できるだけ多く消す。
    let kept: String = kept.iter().map(|segment| segment.out.as_str()).collect();
    (1..=last.raw.len())
        .rev()
        .find(|length| table.parse(&raw[..raw.len() - length]).text() == kept)
        .unwrap_or(last.raw.len())
}

/// 文節の終わりの位置 (読みの先頭からの文字数)。
fn segment_ends(segments: &[ConvertingSegment]) -> Vec<usize> {
    segments
        .iter()
        .scan(0, |end, segment| {
            *end += segment.reading.chars().count();
            Some(*end)
        })
        .collect()
}

/// 文節の始まりの位置 (読みの先頭からの文字数) と読み。
fn segment_spans(segments: &[ConvertingSegment]) -> Vec<(usize, &str)> {
    segments
        .iter()
        .scan(0, |begin, segment| {
            let span = (*begin, segment.reading.as_str());
            *begin += segment.reading.chars().count();
            Some(span)
        })
        .collect()
}

/// 文節の候補から `surface` を選ぶ。無ければ末尾に足す。
fn select_surface(segment: &mut ConvertingSegment, surface: String) {
    segment.selected = match segment.candidates.iter().position(|candidate| candidate.surface == surface) {
        Some(index) => index,
        None => {
            segment.candidates.push(Candidate {
                surface,
                learnable: true,
            });
            segment.candidates.len() - 1
        }
    };
}

/// 英単語の後ろに続けられる読みかどうか。「ん」で始まるなら、英単語の途中で分けている。
fn follows_word(rest: &str) -> bool {
    !rest.starts_with('ん') && has_no_letters(rest)
}

fn has_no_letters(text: &str) -> bool {
    !text.contains(|c: char| c.is_ascii_alphabetic())
}

/// 打つと、続けて英語を打つと分かる記号 ("@"、"#")。
/// ローマ字の表で日本語の記号になるもの (句読点、中黒、かぎ括弧、長音記号、波ダッシュ)、
/// ローマ字の一部として打つ "'"、日本語の文末に付ける "!" と "?" は含めない。
fn leads_english(c: char) -> bool {
    c.is_ascii_punctuation() && !matches!(c, ',' | '.' | '[' | ']' | '-' | '~' | '\'' | '!' | '?' | '/')
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::converter::tests::sample_converter;
    use crate::english::tests::sample_lexicon;
    use crate::simulate::Simulator;
    use std::sync::Arc;

    pub(crate) fn simulator() -> Simulator {
        simulator_from(EngineConfig::default())
    }

    fn simulator_from(config: EngineConfig) -> Simulator {
        Simulator::new(Engine::new(
            sample_converter().with_english(Arc::new(sample_lexicon())),
            Learning::in_memory(),
            config,
        ))
    }

    fn typed(script: &str) -> String {
        let mut simulator = simulator();
        simulator.run(script);
        simulator.text
    }





    #[test]
    fn typing_within_the_timeout_is_one_sequence() {
        // Arrange
        let mut simulator = simulator();
        simulator.interval_ms = 200;

        // Act
        simulator.run("tatoe");

        // Assert
        assert_eq!(simulator.text, "たとえ");
    }

    #[test]
    fn space_converts_a_word_that_is_japanese_at_the_boundary() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("kore ");

        // Assert
        assert_eq!(simulator.text, "これ");
        assert_eq!(simulator.engine.view().mode, Mode::Converting);
    }










    #[test]
    fn typing_after_a_conversion_commits_and_stays_japanese() {
        // Arrange
        let mut simulator = simulator();

        // Act / Assert
        simulator.run("kyouha ");
        assert_eq!(simulator.text, "今日は");

        simulator.run("hare");
        assert_eq!(simulator.text, "今日ははれ");
        assert_eq!(simulator.engine.view().mode, Mode::Composing);

        simulator.run(" {enter}");
        assert_eq!(simulator.text, "今日は晴れ");
    }




    #[test]
    fn particle_in_japanese_flow_stays_japanese() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("kore to ");

        // Assert
        assert_eq!(simulator.text, "これと");
        assert_eq!(simulator.engine.view().mode, Mode::Converting);
    }



    #[test]
    fn japanese_flow_continues_on_the_next_line() {
        assert_eq!(typed("kore {enter}\nmade "), "これ\nまで");
    }


    #[test]
    fn digits_do_not_break_japanese_flow() {
        assert_eq!(typed("kore {enter}3wo "), "これ3を");
    }



    #[test]
    fn deleting_a_tentative_word_keeps_japanese_flow() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kore k");
        assert_eq!(simulator.text, "これk");

        // Act
        simulator.run("{bs}");

        // Assert
        assert_eq!(simulator.text, "これ");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);

        simulator.run("to");
        assert_eq!(simulator.text, "これと");
    }

    #[test]
    fn deleting_committed_japanese_keeps_japanese_flow() {
        assert_eq!(typed("kore {enter}{bs}to"), "こと");
    }




    #[test]
    fn candidates_cycle_in_both_directions() {
        // Arrange
        let mut simulator = simulator();

        // Act / Assert
        simulator.run("kyou ");
        assert_eq!(simulator.text, "今日");
        simulator.run(" ");
        assert_eq!(simulator.text, "京");
        simulator.run("{up}");
        assert_eq!(simulator.text, "今日");
        simulator.run("{up}");
        assert_eq!(simulator.text, "キョウ");
        simulator.run("{down}");
        assert_eq!(simulator.text, "今日");
    }

    #[test]
    fn a_digit_selects_and_commits_a_candidate() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyou ");

        // Act
        simulator.run("3");

        // Assert
        assert_eq!(simulator.text, "教");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn a_digit_beyond_the_list_is_ignored() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kore ");

        // Act
        simulator.run("9");

        // Assert
        assert_eq!(simulator.text, "これ");
        assert_eq!(simulator.engine.view().mode, Mode::Converting);
    }

    #[test]
    fn view_lists_the_candidates_on_the_current_page() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("kyou  ");
        let view = simulator.engine.view();

        // Assert
        assert_eq!(view.reading, "きょう");
        assert_eq!(
            view.candidates,
            ["今日", "京", "教", "2026-11-25", "20261125", "2026/11/25", "2026年11月25日", "11月25日", "きょう"]
        );
        assert_eq!(view.selected, Some(1));
        assert_eq!((view.page, view.page_count), (0, 2));
    }

    #[test]
    fn each_segment_has_its_own_candidates() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");
        assert_eq!(simulator.text, "今日は晴れ");
        assert_eq!(simulator.engine.view().reading, "きょうは");

        // Act / Assert
        simulator.run("{right}");
        assert_eq!(simulator.engine.view().reading, "はれ");
        simulator.run(" ");
        assert_eq!(simulator.text, "今日は腫れ");
        simulator.run("{left} ");
        assert_eq!(simulator.text, "京は腫れ");
        simulator.run("{enter}");
        assert_eq!(simulator.text, "京は腫れ");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn forgetting_the_selected_candidate_restores_the_order_and_keeps_converting() {
        // Arrange: 「京」と「教」を覚えている
        let mut simulator = simulator();
        simulator.run("kyou 2{enter}");
        simulator.clear();
        simulator.run("kyou {down}{down}{enter}");
        simulator.clear();
        simulator.run("kyou ");
        assert_eq!(simulator.text, "教");
        assert_eq!(simulator.engine.view().learned[..3], [true, true, false]);

        // Act
        let revision = simulator.engine.learning_revision();
        simulator.run("{forget}");

        // Assert: 消えるのは「教」だけ。残りの覚えた候補が先頭に来て、辞書の候補としての「教」は残る。
        let view = simulator.engine.view();
        assert_eq!(view.mode, Mode::Converting);
        assert_eq!(simulator.text, "京");
        assert_eq!(view.candidates[..3], ["京", "今日", "教"]);
        assert_eq!(view.learned[..3], [true, false, false]);
        assert_ne!(simulator.engine.learning_revision(), revision);

        // もう一度押すと「京」も忘れて、学習の無い時の並びに戻る。次の変換でも出ない。
        simulator.run("{forget}");
        assert_eq!(simulator.text, "今日");
        simulator.run("{esc} ");
        assert_eq!(simulator.text, "今日");
    }

    #[test]
    fn forgetting_does_nothing_for_a_candidate_that_is_not_learned() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyou 2{enter}");
        simulator.clear();
        simulator.run("kyou  ");
        let view = simulator.engine.view();
        let revision = simulator.engine.learning_revision();

        // Act
        simulator.run("{forget}");

        // Assert
        assert_eq!(simulator.engine.view(), view);
        assert_eq!(simulator.engine.learning_revision(), revision);
    }

    /// 補完に出る語を、登録した語・区切り直して覚えた語・文節ごとに覚えた候補の 3 つの組とも用意したところ。
    fn simulator_with_completions() -> Simulator {
        let mut simulator = simulator();
        simulator.run("kyou 2{enter}");
        simulator.run("hame {sleft}{enter}");
        simulator.clear();
        let words = "かよいじ\tKayoiji\t固有名詞\nかよい\t通い\t名詞\nはめい\t破銘\t名詞\nめあど\tme@example.com\t短縮よみ\n";
        simulator.engine.register(crate::user_dictionary::parse(words).words);
        simulator
    }

    fn shown_completions(simulator: &mut Simulator, script: &str) -> Vec<String> {
        simulator.clear();
        simulator.run(script);
        let view = simulator.engine.view();
        assert_eq!((view.mode, view.selected), (Mode::Composing, None), "{script}");
        view.candidates
    }

    #[test]
    fn words_whose_reading_starts_with_the_typed_kana_are_offered() {
        let mut simulator = simulator_with_completions();
        let mut shown = |script| shown_completions(&mut simulator, script);

        // 同じ組の中では、読みの短い順
        assert_eq!(shown("kayo"), ["通い", "Kayoiji"]);
        assert_eq!(shown("kayoiji"), ["Kayoiji"]);
        // 登録した語、区切り直して覚えた語の順。読みが同じ長さでなくても、組の順が先
        assert_eq!(shown("hame"), ["破銘", "歯目"]);
        assert_eq!(shown("kyou"), ["京"]);
        assert_eq!(shown("mea"), ["me@example.com"]);
        // かなが 1 文字の間と、一致が無い時は出さない
        assert!(shown("ka").is_empty());
        assert!(shown("kayoijiha").is_empty());
        assert!(shown("kayoI").is_empty());
    }

    #[test]
    fn a_consonant_being_typed_is_compared_with_the_rest_of_the_reading() {
        let mut simulator = simulator_with_completions();
        simulator.engine.register(crate::user_dictionary::parse("かんな\t鉋\t名詞\nはっぱ\t葉っぱ\t名詞\nかんい\t簡易\t名詞\n").words);
        let mut shown = |script| shown_completions(&mut simulator, script);

        assert_eq!(shown("kannn"), ["鉋"]);
        assert_eq!(shown("kannk"), Vec::<String>::new());
        assert_eq!(shown("happ"), ["葉っぱ"]);
        assert_eq!(shown("kann"), ["鉋", "簡易"]);
        assert!(shown("kan").is_empty(), "the typed kana is still one character");
    }

    #[test]
    fn learned_words_are_offered_before_the_whole_reading_is_typed() {
        // Arrange
        let mut simulator = simulator();
        let word = |reading: &str, surface: &str| (reading.to_string(), surface.to_string());
        simulator.engine.learning.record_phrase(&[word("かよい", "通い"), word("じ", "路")]).expect("recorded");
        for (reading, surface) in [("かようび", "火曜日"), ("かよう", "通う"), ("かよ", "かよ")] {
            simulator.engine.learning.record_pick(reading, surface).expect("recorded");
        }
        simulator.engine.register(crate::user_dictionary::parse("かよか\tかよ\t名詞\n").words);

        // Act / Assert: 上限は 3 つの組の合計。打ったかなと同じ表記は、打ちかけの子音がある時だけ出す
        assert_eq!(shown_completions(&mut simulator, "kayo"), ["通い路", "通う", "火曜日"]);
        assert_eq!(shown_completions(&mut simulator, "kayok"), ["かよ"]);
        let revision = simulator.engine.learning_revision();
        simulator.run("{esc}kayo{tab}{tab}{enter}");
        assert_eq!(simulator.committed, "通う");
        assert_eq!(simulator.engine.learning_revision(), revision);
    }

    #[test]
    fn time_spent_choosing_is_not_a_pause_in_typing() {
        // Arrange
        let mut simulator = simulator_with_completions();

        // Act
        simulator.run("kayo{tab}{wait}{esc}i");

        // Assert
        assert_eq!(simulator.engine.view().candidates, ["通い", "Kayoiji"]);
        assert!(simulator.engine.view().live.is_empty());
    }

    #[test]
    fn at_most_three_completions_are_offered() {
        // Arrange
        let mut simulator = simulator();
        let words = "かなえ\tA\t名詞\nかなう\tB\t名詞\nかなざわ\tC\t名詞\nかなり\tD\t名詞\nかなた\tB\t名詞\n";
        simulator.engine.register(crate::user_dictionary::parse(words).words);

        // Act / Assert: 同じ表記は 1 度だけ
        assert_eq!(shown_completions(&mut simulator, "kana"), ["A", "B", "D"]);
    }

    #[test]
    fn tab_and_shift_tab_move_between_completions_and_enter_commits() {
        // Arrange
        let mut simulator = simulator_with_completions();

        // Act / Assert
        simulator.run("kayo{tab}");
        assert_eq!(simulator.text, "通い");
        assert_eq!(simulator.engine.view().selected, Some(0));
        assert_eq!(simulator.engine.view().reading, "かよ");
        simulator.run("{tab}");
        assert_eq!(simulator.text, "Kayoiji");
        simulator.run("{tab}");
        assert_eq!(simulator.text, "通い");
        simulator.run("{stab}");
        assert_eq!(simulator.text, "Kayoiji");
        simulator.run("{enter}");
        assert_eq!(simulator.committed, "Kayoiji");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn escape_and_backspace_go_back_to_the_typed_kana() {
        for key in ["{esc}", "{bs}"] {
            // Arrange
            let mut simulator = simulator_with_completions();
            simulator.run("kayoij{left}{tab}{tab}");

            // Act
            simulator.run(key);

            // Assert: キャレットの位置も、選び始める前のまま
            assert_eq!(simulator.text, "かよいj");
            assert!(matches!(&simulator.engine.state, State::Composing(composing) if composing.caret() == Some(3)));
            assert_eq!(simulator.engine.view().selected, None);
            assert_eq!(simulator.engine.view().candidates, ["Kayoiji"]);
            simulator.run("{end}i{enter}");
            assert_eq!(simulator.committed, "かよいじ");
        }
    }

    #[test]
    fn a_digit_commits_the_completion_and_a_letter_commits_and_keeps_typing() {
        let run = |script: &str| {
            let mut simulator = simulator_with_completions();
            simulator.run(script);
            (simulator.committed.clone(), simulator.text.clone())
        };
        let pair = |committed: &str, text: &str| (committed.to_string(), text.to_string());

        assert_eq!(run("kayo{tab}2"), pair("Kayoiji", "Kayoiji"));
        assert_eq!(run("kayo{tab}3"), pair("", "通い"));
        assert_eq!(run("kayo{tab}wo"), pair("通い", "通いを"));
        assert_eq!(run("kayo{tab}{other}"), pair("通い", "通い"));
        // 選び始めるまでは、数字も文字の入力
        assert_eq!(run("kayo2{enter}"), pair("かよ2", "かよ2"));
        assert_eq!(run("kayo{stab}{enter}"), pair("かよ", "かよ"));
    }

    #[test]
    fn keys_for_the_kana_leave_the_selection() {
        let run = |script: &str| {
            let mut simulator = simulator_with_completions();
            simulator.run(script);
            simulator.text
        };

        assert_eq!(run("kayo{tab}{kata}{enter}"), "カヨ");
        assert_eq!(run("kayo{tab}{en}"), "kayo");
        assert_eq!(run("kayo{tab}{henkan}iji{enter}"), "かよいじ");
        // 矢印は、選んでいる補完を変えるだけか、何もしない
        assert_eq!(run("kayo{tab}{left}{home}{down}"), "Kayoiji");
        assert_eq!(run("kayo{tab} {up}"), "通い");
    }

    #[test]
    fn nothing_changes_until_tab_is_pressed() {
        // Arrange: 補完を出す時と出さない時で、同じ打鍵をする
        let scripts = [
            "kyou", "kyou ", "kyou {enter}", "kyou{enter}", "kyou{esc}", "kyou{bs}", "kyou{henkan}ha", "kyou{down}{up}",
            "kyou1", "kayo {enter}", "hame{left}{sleft}{sright}", "kyou{other}", "kyou{kata}",
        ];
        let run = |script: &str, completions: bool| {
            let mut simulator = simulator_with_completions();
            simulator.engine.set_config(EngineConfig { completions, ..EngineConfig::default() });
            simulator.run(script);
            (simulator.committed.clone(), simulator.text.clone(), simulator.engine.view().mode)
        };

        // Act / Assert
        for script in scripts {
            assert_eq!(run(script, true), run(script, false), "{script}");
        }
    }

    #[test]
    fn tab_does_nothing_when_there_is_no_completion() {
        // Arrange
        let mut simulator = simulator_with_completions();
        simulator.run("ha{tab}{stab}re");

        // Act / Assert
        assert_eq!(simulator.text, "はれ");
        assert!(simulator.engine.view().candidates.is_empty());
        simulator.engine.set_config(EngineConfig { completions: false, ..EngineConfig::default() });
        assert!(shown_completions(&mut simulator, "kayo{tab}").is_empty());
        assert_eq!(simulator.text, "かよ");
    }

    #[test]
    fn completions_are_hidden_while_the_window_shows_something_else() {
        // Arrange
        let mut simulator = simulator_with_completions();

        // Act / Assert: 区切りを付けた入力、打鍵が止まった入力、文節の打ち直し
        assert!(shown_completions(&mut simulator, "kayo{henkan}").is_empty());
        assert!(shown_completions(&mut simulator, "kayo{wait}i").is_empty());
        assert!(shown_completions(&mut simulator, "kyou {henkan}kayo").is_empty());
        simulator.run("{tab}");
        assert_eq!(simulator.engine.view().selected, None);
    }

    #[test]
    fn forgotten_and_unregistered_words_are_not_offered() {
        // Arrange: 登録した語を使って確定した候補も覚えている
        let mut simulator = simulator_with_completions();
        simulator.run("kayoiji {enter}");
        assert!(!simulator.engine.learning.conversions("かよいじ").is_empty());

        // Act / Assert
        simulator.engine.register(Vec::new());
        assert!(shown_completions(&mut simulator, "kayo").is_empty());
        assert_eq!(shown_completions(&mut simulator, "hame"), ["歯目"]);
        simulator.engine.forget_learning().expect("forgotten");
        assert!(shown_completions(&mut simulator, "hame").is_empty());
        assert!(shown_completions(&mut simulator, "kyou").is_empty());
    }

    #[test]
    fn a_committed_completion_can_be_recalled_with_its_whole_reading() {
        // Arrange
        let mut simulator = simulator_with_completions();
        simulator.run("kayo{tab}{tab}{enter}");

        // Act: かよいじメニューから、最後に確定した入力をかなに戻す
        simulator.run("{henkan}{henkan}{enter}");

        // Assert
        assert_eq!(simulator.text, "Kayoijiかよいじ");
    }

    #[test]
    fn a_selected_completion_is_committed_when_the_input_moves_away() {
        // Arrange
        let mut simulator = simulator_with_completions();
        simulator.run("kayo{tab}");

        // Act / Assert
        assert_eq!(simulator.engine.composition_text(), "通い");
        let composition = simulator.engine.take_composition().expect("composing");
        assert_eq!(composition.text(), "通い");
        assert!(simulator.engine.restore_composition(composition).is_ok());
        assert_eq!(simulator.engine.commit_composition(), "通い");
    }

    /// 「京」と、「はめ」を区切り直した「歯目」を覚えて、学習を止めたところ。
    fn simulator_with_learning_paused() -> Simulator {
        let mut simulator = simulator();
        simulator.run("kyou 2{enter}");
        simulator.run("hame {sleft}{enter}");
        simulator.clear();
        set_learning(&mut simulator, false);
        simulator
    }

    fn set_learning(simulator: &mut Simulator, learning: bool) {
        simulator.engine.set_config(EngineConfig { learning, ..EngineConfig::default() });
    }

    #[test]
    fn nothing_is_learned_or_forgotten_while_learning_is_paused() {
        // Arrange
        let mut simulator = simulator_with_learning_paused();
        let revision = simulator.engine.learning_revision();
        let known = simulator.engine.learning.conversions("きょう").to_vec();

        // Act: 覚えた候補を別の候補に選び直す。覚えた語も、区切り直しも、別の候補で確定する
        simulator.run("kyou {down}{down}{enter}");
        simulator.run("hame {down}{enter}");
        simulator.run("kyouhahare {down}{right}{down}{enter}");
        simulator.run("kyouha {sleft}{down}{enter}");
        // 確定する時に止めていれば、変換を始めた時に止めていなくても記録しない
        set_learning(&mut simulator, true);
        simulator.run("kyou {down}{down}");
        set_learning(&mut simulator, false);
        simulator.run("{enter}");

        // Assert
        assert_eq!(simulator.engine.learning_revision(), revision);
        assert_eq!(simulator.engine.learning.conversions("きょう"), known);
        simulator.clear();
        simulator.run("hame ");
        assert_eq!(simulator.text, "歯目");
    }

    #[test]
    fn learned_candidates_are_used_and_can_be_forgotten_while_learning_is_paused() {
        // Arrange
        let mut simulator = simulator_with_learning_paused();

        // Act / Assert: 覚えた候補は先頭に出て、選んで消せる
        simulator.run("kyou ");
        assert_eq!(simulator.text, "京");
        assert!(simulator.engine.view().learned[0]);
        simulator.run("{forget}{enter}");
        assert!(!simulator.engine.learning.remembers("きょう", "京"));

        // まとめて消す操作も効く
        simulator.engine.forget_learning().expect("in memory");
        assert_eq!(simulator.engine.learning.phrase("はめ"), None);
    }

    #[test]
    fn a_forgotten_candidate_that_was_not_saved_is_saved_while_learning_is_paused() {
        // Arrange: 「京」を覚えたファイル
        let directory = std::env::temp_dir().join(format!("kayoiji-engine-paused-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("directory");
        let path = directory.join("learning.json");
        let open = || Learning::load(&path).expect("readable");
        let mut simulator = Simulator::new(Engine::new(sample_converter(), open(), EngineConfig::default()));
        simulator.run("kyou 2{enter}");
        set_learning(&mut simulator, false);

        // Act: 書けない間に忘れて、書けるようになった後で、ふつうに確定する
        let lock = path.with_extension("json.lock");
        std::fs::remove_file(&lock).expect("removed");
        std::fs::create_dir(&lock).expect("blocks the lock file");
        simulator.run("kyou {forget}{enter}");
        assert!(simulator.engine.take_error().is_some());
        assert!(open().remembers("きょう", "京"));
        std::fs::remove_dir(&lock).expect("unblocked");
        simulator.run("hare {enter}");

        // Assert
        assert!(simulator.engine.take_error().is_none());
        assert!(!open().remembers("きょう", "京"));
        assert!(open().conversions("はれ").is_empty());
        std::fs::remove_dir_all(&directory).expect("cleaned up");
    }

    #[test]
    fn learning_starts_again_when_it_is_resumed() {
        // Arrange
        let mut simulator = simulator_with_learning_paused();
        simulator.run("kyou {down}{down}{enter}");

        // Act
        set_learning(&mut simulator, true);
        simulator.run("kyou {down}{down}{enter}");
        simulator.clear();
        simulator.run("kyou ");

        // Assert
        assert_eq!(simulator.text, "教");
    }

    #[test]
    fn forgetting_changes_only_the_focused_segment() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare {down}{right}{down}{enter}");
        simulator.clear();
        simulator.run("kyouhahare ");
        assert_eq!(simulator.text, "京は腫れ");

        // Act
        simulator.run("{right}{forget}");

        // Assert
        assert_eq!(simulator.text, "京は晴れ");
        assert_eq!(simulator.engine.view().focus, Some(1));
    }

    #[test]
    fn forgetting_a_regrouped_word_removes_it_from_the_middle_of_a_sentence() {
        // Arrange: 「はめ」を「は」「め」に区切り直して覚えると、助詞が続いてもその語になる
        let mut simulator = simulator();
        simulator.run("hamega ");
        let before = simulator.text.clone();
        simulator.clear();
        simulator.run("hame {sleft}{enter}");
        let learned = simulator.text.clone();
        simulator.clear();
        simulator.run("hamega ");
        assert_eq!(simulator.text, format!("{learned}が"));
        assert!(simulator.engine.view().learned[0]);

        // Act: 助詞の付いた文節で忘れる
        simulator.run("{forget}");
        assert_eq!(simulator.text, before);

        // Assert
        simulator.clear();
        simulator.run("hamegahamega ");
        assert!(!simulator.text.contains(&learned), "{}", simulator.text);
    }

    #[test]
    fn a_forgotten_candidate_left_in_another_segment_is_not_learned_again() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("ame {down}{enter}");
        let picked = simulator.engine.learning.conversions("あめ")[0].clone();
        simulator.run("ame{henkan}ame ");
        assert!(simulator.engine.learning.remembers("あめ", &picked));

        // Act
        simulator.run("{forget}{enter}");

        // Assert
        assert!(!simulator.engine.learning.is_picked("あめ"));
        assert!(!simulator.engine.learning.remembers("あめ", &picked));
    }

    /// `user_dictionary.tsv` の内容 `text` を登録した語にしたエンジン。
    fn simulator_with_words(text: &str) -> Simulator {
        let mut simulator = simulator();
        simulator.engine.register(crate::user_dictionary::parse(text).words);
        simulator
    }

    #[test]
    fn a_registered_word_is_converted_alone_with_particles_and_inside_a_sentence() {
        for (script, expected) in [
            ("kayoizi ", "Kayoiji"),
            ("kayoiziwo ", "Kayoijiを"),
            ("watashinokayoizigataberu ", "私のKayoijiが食べる"),
            ("kyouhakayoizidesu ", "今日はKayoijiです"),
        ] {
            let mut simulator = simulator_with_words("かよいじ\tKayoiji\t固有名詞\n");
            simulator.run(script);
            assert_eq!(simulator.text, expected, "{script}");
        }
    }

    #[test]
    fn every_word_registered_for_a_reading_is_a_candidate() {
        // Arrange: 辞書にある読みにも登録できる
        let mut simulator = simulator_with_words("あめ\tAMeDAS\t名詞\nあめ\tアメ株\t名詞\n");

        // Act
        simulator.run("ame ");

        // Assert
        let candidates = simulator.engine.view().candidates;
        assert_eq!(candidates[..2], ["AMeDAS", "アメ株"]);
        assert!(candidates.contains(&"雨".to_string()));
    }

    #[test]
    fn an_abbreviation_is_used_only_for_the_whole_reading() {
        let words = "かね\tよろしくお願いします。\t短縮よみ\n";
        for (script, expected) in [("kane ", "よろしくお願いします。"), ("kanewo ", "鐘を")] {
            let mut simulator = simulator_with_words(words);
            simulator.run(script);
            assert_eq!(simulator.text, expected, "{script}");
        }
    }

    #[test]
    fn a_registered_word_stays_when_the_learning_is_forgotten() {
        // Arrange
        let mut simulator = simulator_with_words("かよいじ\tKayoiji\t固有名詞\n");
        simulator.run("kayoiziwo {enter}kayoizi {forget}{enter}");

        // Act
        simulator.engine.forget_learning().expect("in memory");
        simulator.clear();
        simulator.run("kayoiziwo ");

        // Assert
        assert_eq!(simulator.text, "Kayoijiを");
    }

    #[test]
    fn a_removed_word_is_no_longer_a_candidate_even_after_it_was_used() {
        // Arrange: 単独でも助詞付きでも確定して、学習にも覚えさせる
        let mut simulator = simulator_with_words("かよいじ\tKayoiji\t固有名詞\n");
        simulator.run("kayoizi {enter}kayoiziwo {enter}");
        assert!(simulator.engine.learning.remembers("かよいじを", "Kayoijiを"));
        simulator.clear();

        // Act
        simulator.engine.register(Vec::new());

        // Assert
        for script in ["kayoizi ", "{esc}{esc}kayoiziwo "] {
            simulator.run(script);
            let candidates = simulator.engine.view().candidates;
            assert!(!candidates.iter().any(|candidate| candidate.contains("Kayoiji")), "{candidates:?}");
        }

        // 登録し直せば、また出る。書き換えている途中のファイルが空に見えても、学習は失わない。
        simulator.engine.register(crate::user_dictionary::parse("かよいじ\tKayoiji\t固有名詞\n").words);
        assert_eq!(simulator.engine.learned(simulator.engine.converter.segment("かよいじ", None)).surface(), "Kayoiji");
    }

    #[test]
    fn a_choice_that_did_not_use_a_removed_word_stays() {
        // Arrange: 「は → 飴」は登録してあるだけで、選んだ「飴は」は「あめ」と助詞の「は」でできている
        let mut simulator = simulator_with_words("は\t飴\t名詞\n");
        simulator.run("ameha ");
        while simulator.text != "飴は" {
            simulator.run("{down}");
        }
        simulator.run("{enter}");
        simulator.clear();

        // Act
        simulator.engine.register(Vec::new());

        // Assert
        simulator.run("ameha ");
        assert_eq!(simulator.text, "飴は");
    }

    #[test]
    fn a_learned_span_with_a_removed_word_in_the_middle_is_not_used() {
        // Arrange
        let mut simulator = simulator_with_words("ぬぬ\tNU\t名詞\n");
        let words = words(&[("あめ", "雨"), ("ぬぬ", "NU"), ("あめ", "雨")]);
        simulator.engine.learn_phrase(&words, false);
        assert_eq!(simulator.engine.converter.convert("あめぬぬあめ", 1)[0].surface, "雨NU雨");

        // Act
        simulator.engine.register(Vec::new());

        // Assert: 登録し直せば、また使う
        assert!(!simulator.engine.converter.convert("あめぬぬあめ", 1)[0].surface.contains("NU"));
        simulator.engine.register(crate::user_dictionary::parse("ぬぬ\tNU\t名詞\n").words);
        assert_eq!(simulator.engine.converter.phrase_surface_for_test("あめぬぬあめ"), Some("雨NU雨"));
        // 登録を消してから起動し直しても、使わない。
        let restarted = Engine::new(sample_converter(), simulator.engine.learning, EngineConfig::default());
        assert_eq!(restarted.converter.phrase_surface_for_test("あめぬぬあめ"), None);
    }

    #[test]
    fn a_word_far_down_the_list_is_also_forgotten_when_removed() {
        // Arrange: 語の並びを探す数より多い語を、同じ読みに登録する
        let words: String = (0..40).map(|number| format!("ぬぬ\tnu{number}\t名詞\n")).collect();
        let mut simulator = simulator_with_words(&words);
        for (typed, reading, surface) in [("nunu", "ぬぬ", "nu39"), ("nunuwo", "ぬぬを", "nu39を")] {
            simulator.engine.learn_conversion(reading, surface, true);
            assert_eq!(simulator.engine.usable_conversions(reading), [surface], "{typed}");
        }

        // Act
        simulator.engine.register(Vec::new());

        // Assert
        assert!(simulator.engine.usable_conversions("ぬぬ").is_empty());
        assert!(simulator.engine.usable_conversions("ぬぬを").is_empty());
    }

    #[test]
    fn a_registered_word_comes_before_a_default_that_was_only_entered() {
        // Arrange: 登録する前に、出たままの「雨」と、選び直した「教」を確定しておく
        let mut simulator = simulator();
        simulator.run("ame {enter}kyou {down}{down}{enter}");
        let words = "あめ\tAMeDAS\t名詞\nきょう\tKyo\t名詞\n";
        simulator.engine.register(crate::user_dictionary::parse(words).words);
        simulator.clear();

        // Act / Assert
        simulator.run("ame ");
        assert_eq!(simulator.text, "AMeDAS");
        simulator.clear();
        simulator.run("kyou ");
        assert_ne!(simulator.text, "Kyo");
    }

    #[test]
    fn an_abbreviation_is_not_learned() {
        // Arrange
        let mut simulator = simulator_with_words("かね\tよろしくお願いします。\t短縮よみ\n");
        simulator.run("kane {enter}");
        simulator.clear();

        // Act
        simulator.run("kane{henkan}wotaberu ");

        // Assert
        assert!(!simulator.text.contains("よろしく"), "{}", simulator.text);
        simulator.clear();
        simulator.run("kanewo {sleft}");
        let candidates = simulator.engine.view().candidates;
        assert!(!candidates.iter().any(|candidate| candidate.contains("よろしく")), "{candidates:?}");
    }

    #[test]
    fn the_file_of_registered_words_is_read_again_when_typing_starts() {
        // Arrange
        let directory = std::env::temp_dir().join(format!("kayoiji-engine-{}-registered", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let path = directory.join("user_dictionary.tsv");
        let mut simulator = simulator();
        simulator.engine.watch_user_dictionary(path.clone());
        simulator.run("kayoizi ");
        assert!(!simulator.text.contains("Kayoiji"));

        // Act: 変換している間に登録して、次の入力を始める
        std::fs::create_dir_all(&directory).expect("directory");
        std::fs::write(&path, "かよいじ\tKayoiji\t固有名詞\n読めない行\n").expect("written");
        simulator.run("{esc}{esc}kayoizi ");

        // Assert
        assert_eq!(simulator.text, "Kayoiji");
        assert_eq!(simulator.engine.user_dictionary_problems()[0].line, 2);
        assert!(simulator.engine.take_error().is_none());
    }

    #[test]
    fn a_registered_word_is_not_replaced_by_the_model() {
        // Arrange
        let mut simulator = simulator_with_words("きょう\tKyo\t固有名詞\n");
        simulator.run("kyouhahare ");
        assert_eq!(simulator.text, "Kyoは晴れ");

        // Act
        let replaced = simulator.engine.prefer_conversion("きょうははれ", "今日は晴れ", 10);

        // Assert
        assert_eq!(replaced, None);
    }

    #[test]
    fn the_same_text_in_another_place_does_not_stand_for_a_registered_word() {
        // Arrange
        let mut simulator = simulator_with_words("きょう\t腫れ\t名詞\n");
        simulator.run("kyouhahare ");
        assert_eq!(simulator.text, "腫れは晴れ");

        // Act
        let replaced = simulator.engine.prefer_conversion("きょうははれ", "今日は腫れ", 20);

        // Assert
        assert_eq!(replaced, None);
    }

    #[test]
    fn a_forgotten_word_left_with_another_particle_is_not_learned_again() {
        // Arrange: 「はめ」を「歯目」と覚えてから、助詞の違う 2 つの文節に出す
        let mut learning = Learning::in_memory();
        learning.record_phrase(&words(&[("は", "歯"), ("め", "目")])).expect("recorded");
        let mut simulator = Simulator::new(Engine::new(sample_converter(), learning, EngineConfig::default()));
        simulator.run("hamega{henkan}hamewo ");
        assert_eq!(simulator.text, "歯目が歯目を");

        // Act
        simulator.run("{forget}{enter}");

        // Assert
        assert!(!simulator.engine.learning.remembers("はめを", "歯目を"));
        assert!(!simulator.engine.learning.remembers("はめ", "歯目"));
    }

    #[test]
    fn forgetting_everything_applies_to_the_running_engine() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyou 2{enter}hame {sleft}{enter}");
        simulator.clear();

        // Act
        simulator.engine.forget_learning().expect("in memory");

        // Assert
        simulator.run("kyou ");
        assert_eq!(simulator.text, "今日");
        simulator.clear();
        simulator.run("hame ");
        assert!(!simulator.engine.view().learned.contains(&true));
        assert_eq!(simulator.engine.view().segments.len(), 1);
    }

    #[test]
    fn the_reading_is_offered_while_typing_kana_and_right_after_converting() {
        // Arrange
        let mut simulator = simulator();

        // Act / Assert
        assert_eq!(simulator.engine.conversion_reading(), None);
        simulator.run("kyouhahare");
        assert_eq!(simulator.engine.conversion_reading(), Some(("きょうははれ".to_string(), false)));
        assert_eq!(simulator.engine.conversions("きょうははれ", 10)[0].surface, "今日は晴れ");
        simulator.run(" ");
        assert_eq!(simulator.engine.conversion_reading(), Some(("きょうははれ".to_string(), true)));
        simulator.run(" ");
        assert_eq!(simulator.engine.conversion_reading(), None);
    }

    #[test]
    fn any_key_ends_the_time_a_conversion_can_be_replaced() {
        // Arrange: 先頭の文節での左矢印は、変換を変えずに戻る。
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act
        simulator.run("{left}");

        // Assert
        assert_eq!(simulator.text, "今日は晴れ");
        assert_eq!(simulator.engine.conversion_reading(), None);
        assert_eq!(simulator.engine.prefer_conversion("きょうははれ", "京は腫れ", 10), None);
    }

    #[test]
    fn a_conversion_taken_out_of_the_engine_is_not_replaced_after_it_is_restored() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act
        let composition = simulator.engine.take_composition().expect("converting");
        assert!(simulator.engine.restore_composition(composition).is_ok());

        // Assert
        assert_eq!(simulator.engine.conversion_reading(), None);
        assert_eq!(simulator.engine.prefer_conversion("きょうははれ", "京は腫れ", 10), None);
    }

    #[test]
    fn a_preferred_conversion_replaces_an_untouched_one() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");
        assert_eq!(simulator.text, "今日は晴れ");

        // Act
        let output = simulator.engine.prefer_conversion("きょうははれ", "京は腫れ", 10).expect("replaced");

        // Assert
        assert_eq!(output.preedit, "京は腫れ");
        assert_eq!(output.focus, Some((0, 2)));
        assert_eq!(output.clauses, [2, 2]);
        simulator.run("{enter}");
        assert_eq!(simulator.committed, "京は腫れ");
    }

    #[test]
    fn a_preferred_conversion_is_ignored_after_a_key_or_for_another_reading() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act / Assert: 読みが違う、辞書の変換と同じ、変換の上位に無い。
        assert_eq!(simulator.engine.prefer_conversion("きょうは", "京は", 10), None);
        assert_eq!(simulator.engine.prefer_conversion("きょうははれ", "今日は晴れ", 10), None);
        assert_eq!(simulator.engine.prefer_conversion("きょうははれ", "強は晴れ", 10), None);
        // 利用者が文節を移った後は、見ている変換を変えない。
        simulator.run("{right}");
        assert_eq!(simulator.engine.prefer_conversion("きょうははれ", "京は腫れ", 10), None);
        assert_eq!(simulator.text, "今日は晴れ");
    }

    #[test]
    fn a_preferred_conversion_does_not_replace_a_katakana_conversion() {
        // Arrange
        let mut simulator = simulator();
        simulator.press(Key::Char('a'));
        simulator.press(Key::Char('m'));
        simulator.press(Key::Char('e'));
        simulator.press(Key::Katakana);
        assert_eq!(simulator.text, "アメ");

        // Act / Assert
        assert_eq!(simulator.engine.conversion_reading(), None);
        assert_eq!(simulator.engine.prefer_conversion("あめ", "飴", 10), None);
    }

    #[test]
    fn a_choice_the_user_made_before_stays_first_in_a_preferred_conversion() {
        // Arrange: 「はれ」で「腫れ」を選んで確定しておく。
        let mut simulator = simulator();
        simulator.run("hare  {enter}");
        assert_eq!(simulator.committed, "腫れ");
        simulator.run("kyouhahare ");
        assert_eq!(simulator.text, "腫れ今日は腫れ");

        // Act: 言語モデルが「京は晴れ」を選んだとする。
        let output = simulator.engine.prefer_conversion("きょうははれ", "京は晴れ", 10).expect("replaced");

        // Assert: 「きょうは」は置き換わり、「はれ」は利用者が選んだ表記のまま。
        assert_eq!(output.preedit, "京は腫れ");
    }

    #[test]
    fn a_surface_committed_as_it_was_shown_does_not_stop_a_preferred_conversion() {
        // Arrange: 「はれ」を、辞書の先頭の「晴れ」のまま確定しておく。利用者が選んだ表記ではない。
        let mut simulator = simulator();
        simulator.run("hare {enter}kyouhahare ");
        assert_eq!(simulator.text, "晴れ今日は晴れ");

        // Act
        let output = simulator.engine.prefer_conversion("きょうははれ", "京は腫れ", 10).expect("replaced");

        // Assert
        assert_eq!(output.preedit, "京は腫れ");
    }

    #[test]
    fn a_preferred_conversion_does_not_regroup_a_segment_the_user_chose() {
        // Arrange: 「あめ」で「飴」を選んでおく。「これあめ」は「これ」「あめ」に分かれて「これ飴」になる。
        let mut simulator = simulator();
        simulator.run("ame  {enter}koreame ");
        assert_eq!(simulator.text, "飴これ飴");

        // Act: 言語モデルが、1 語の「此雨」を選んだとする。「あめ」の文節が無くなる。
        let regrouped = simulator.engine.prefer_conversion("これあめ", "此雨", 10);

        // Assert
        assert_eq!(regrouped, None);
        assert_eq!(simulator.text, "飴これ飴");
    }

    #[test]
    fn a_preferred_conversion_may_regroup_segments_the_user_never_chose() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("koreame ");
        assert_eq!(simulator.text, "これ雨");

        // Act
        let output = simulator.engine.prefer_conversion("これあめ", "此雨", 10).expect("replaced");

        // Assert
        assert_eq!(output.preedit, "此雨");
        assert_eq!(output.clauses, [2]);
    }

    #[test]
    fn a_preferred_conversion_does_not_remove_a_learned_span() {
        // Arrange: 「はめ」を「は」「め」に区切り直して、「歯目」を覚えさせる。
        let mut simulator = simulator();
        simulator.run("hame {sleft}{enter}hamega ");
        assert_eq!(simulator.text, "歯目歯目が");

        // Act
        let replaced = simulator.engine.prefer_conversion("はめが", "羽目が", 10);

        // Assert
        assert_eq!(replaced, None);
        assert_eq!(simulator.text, "歯目歯目が");
    }

    #[test]
    fn while_advised_only_the_segments_the_user_picked_are_remembered() {
        // Arrange: 言語モデルが選んだ「京は腫れ」を、そのまま確定する。
        let mut simulator = simulator();
        simulator.engine.set_advised(true);
        let revision = simulator.engine.learning_revision();
        simulator.run("kyouhahare ");
        simulator.engine.prefer_conversion("きょうははれ", "京は腫れ", 10).expect("replaced");
        simulator.run("{enter}");
        assert_eq!(simulator.committed, "京は腫れ");
        assert_eq!(simulator.engine.learning_revision(), revision);

        // Act / Assert: 出たままの表記は覚えていないので、次は辞書の変換が出る。
        simulator.run("hare ");
        assert_eq!(simulator.text, "京は腫れ晴れ");
        // 候補を選び直した文節は覚える。
        simulator.run(" {enter}hare ");
        assert_eq!(simulator.text, "京は腫れ腫れ腫れ");
        assert_ne!(simulator.engine.learning_revision(), revision);
    }

    #[test]
    fn a_pick_of_the_dictionary_s_first_candidate_stops_a_preferred_conversion() {
        // Arrange: 言語モデルが「腫れ」を選んだのを、利用者が辞書の先頭の「晴れ」に選び直して確定する。
        let mut simulator = simulator();
        simulator.engine.set_advised(true);
        simulator.run("hare ");
        let output = simulator.engine.prefer_conversion("はれ", "腫れ", 10).expect("replaced");
        assert_eq!(output.preedit, "腫れ");
        simulator.run(" {enter}");
        assert_eq!(simulator.committed, "晴れ");

        // Act: 次も言語モデルが「腫れ」を選ぶ。
        simulator.run("hare ");
        let again = simulator.engine.prefer_conversion("はれ", "腫れ", 10);

        // Assert
        assert_eq!(again, None);
        assert_eq!(simulator.text, "晴れ晴れ");
    }

    #[test]
    fn a_preferred_conversion_committed_after_the_model_stopped_is_not_remembered() {
        // Arrange: 言語モデルが選んだ変換を出している間に、言語モデルを止める。
        let mut simulator = simulator();
        simulator.engine.set_advised(true);
        simulator.run("kyouhahare ");
        simulator.engine.prefer_conversion("きょうははれ", "京は腫れ", 10).expect("replaced");
        simulator.engine.set_advised(false);

        // Act
        simulator.run("{enter}hare ");

        // Assert
        assert_eq!(simulator.text, "京は腫れ晴れ");
    }

    #[test]
    fn a_key_that_is_not_given_to_the_engine_can_still_touch_the_conversion() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act
        simulator.engine.touch();

        // Assert
        assert_eq!(simulator.engine.conversion_reading(), None);
        assert_eq!(simulator.engine.prefer_conversion("きょうははれ", "京は腫れ", 10), None);
        assert_eq!(simulator.text, "今日は晴れ");
    }

    #[test]
    fn a_preferred_conversion_does_not_remove_one_of_two_learned_spans() {
        // Arrange: 「はめ」を「歯目」と覚えさせる。「はめがはめが」は「歯目が歯目が」になる。
        let mut simulator = simulator();
        simulator.run("hame {sleft}{enter}hamegahamega ");
        assert_eq!(simulator.text, "歯目歯目が歯目が");

        // Act: 片方だけを「羽目」にする変換。
        let replaced = simulator.engine.prefer_conversion("はめがはめが", "羽目が歯目が", 100);

        // Assert
        assert_eq!(replaced, None);
        assert_eq!(simulator.text, "歯目歯目が歯目が");
    }

    #[test]
    fn while_advised_a_regrouped_segment_is_remembered() {
        // Arrange
        let mut simulator = simulator();
        simulator.engine.set_advised(true);

        // Act: 「はめ」を「は」「め」に区切り直して、先頭の候補のまま確定する。
        simulator.run("hame {sleft}{enter}hame ");

        // Assert: 区切り直した範囲を覚えている。
        assert_eq!(simulator.text, "歯目歯目");
    }

    #[test]
    fn focus_stops_at_the_first_and_last_segment() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act / Assert
        simulator.run("{left}");
        assert_eq!(simulator.engine.view().reading, "きょうは");
        simulator.run("{right}{right}{right}");
        assert_eq!(simulator.engine.view().reading, "はれ");
    }

    #[test]
    fn shift_arrows_resize_the_focused_segment() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act: 「きょうは」を 1 文字縮める
        simulator.run("{sleft}");

        // Assert
        // 「きょう」「は」「はれ」に区切り直される。
        assert_eq!(simulator.engine.view().reading, "きょう");
        assert_eq!(simulator.text, "今日は晴れ");
        simulator.run(" ");
        assert_eq!(simulator.text, "京は晴れ");

        // Act: 伸ばして元に戻す
        simulator.run("{sright}");

        // Assert
        assert_eq!(simulator.engine.view().reading, "きょうは");
        assert_eq!(simulator.text, "今日は晴れ");
    }

    fn words(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(reading, surface)| (reading.to_string(), surface.to_string()))
            .collect()
    }

    #[test]
    fn a_resegmented_span_is_offered_first_next_time() {
        // Arrange: 「羽目」で確定したことがある「はめ」を、「は」「め」に区切り直して確定する
        let mut simulator = simulator();
        simulator.run("hame {enter}hame ");
        assert_eq!(simulator.text, "羽目羽目");
        simulator.run("{sleft}{enter}");
        assert_eq!(simulator.text, "羽目歯目");

        // Act
        simulator.run("hame ");

        // Assert
        assert_eq!(simulator.text, "羽目歯目歯目");
        // 区切り直した範囲が、1 つの文節になる。
        assert_eq!(simulator.engine.view().reading, "はめ");
    }

    #[test]
    fn narrowing_finds_a_kanji_by_another_reading_and_learns_the_span() {
        // Arrange: 「ぽめ」を「ぽ」「め」に区切り直す。「め」の候補に「指」は無い
        let mut simulator = simulator();
        simulator.run("pome {sleft}{right}");
        assert_eq!(simulator.text, "歩目");

        // Act: 「ゆび」で絞り込んで「指」を選ぶ
        simulator.run("/yubi");

        // Assert: 絞り込んだ候補で選んでいるものを、未確定文字列に出す。
        let view = simulator.engine.view();
        assert_eq!(view.narrowing.as_deref(), Some("ゆび"));
        assert_eq!(view.candidates[0], "指");
        assert_eq!(view.segments, ["歩", "指"]);
        assert_eq!(view.focus, Some(1));
        assert_eq!(simulator.text, "歩指");

        // Act: 選んだ候補を文節の候補にして、確定する
        simulator.run("{enter}");
        assert_eq!(simulator.engine.view().narrowing, None);
        simulator.run("{enter}");

        // Assert: 区切り直した範囲を 1 語として覚える。
        assert_eq!(simulator.text, "歩指");
        simulator.run("pome ");
        assert_eq!(simulator.text, "歩指歩指");
        assert_eq!(simulator.engine.view().reading, "ぽめ");
    }

    #[test]
    fn narrowing_keeps_the_candidates_with_the_kanji_of_the_reading() {
        let mut simulator = simulator();
        simulator.run("kyou /nihongo");

        let view = simulator.engine.view();

        assert_eq!(view.candidates, ["今日", "2026年11月25日", "11月25日", "日", "本", "語"]);
        assert_eq!(view.selected, Some(0));
    }

    #[test]
    fn escape_and_backspace_leave_narrowing_with_the_candidates_as_they_were() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyou  /nihongo");

        // Act
        simulator.run("{esc}");

        // Assert: 絞り込む前に選んでいた候補に戻る。
        let view = simulator.engine.view();
        assert_eq!(view.narrowing, None);
        assert_eq!(view.selected, Some(1));
        assert_eq!(simulator.text, "京");

        // 読みを消しきってからの Backspace でも、絞り込みをやめる。
        simulator.run("/n{bs}");
        assert_eq!(simulator.engine.view().narrowing.as_deref(), Some(""));
        simulator.run("{bs}");
        assert_eq!(simulator.engine.view().narrowing, None);
        assert_eq!(simulator.text, "京");
    }

    #[test]
    fn starting_narrowing_keeps_the_selected_candidate_until_a_reading_is_typed() {
        let mut simulator = simulator();

        simulator.run("kyou  /");
        assert_eq!(simulator.text, "京");
        assert_eq!(simulator.engine.view().selected, Some(1));
        // 子音だけでは絞らない。
        simulator.run("n");
        assert_eq!(simulator.text, "京");
        simulator.run("{bs}{enter}");

        assert_eq!(simulator.engine.view().narrowing, None);
        assert_eq!(simulator.text, "京");
    }

    #[test]
    fn committing_while_narrowing_commits_the_candidate_shown() {
        let mut simulator = simulator();
        simulator.run("pome {sleft}{right}/yubi");

        let text = simulator.engine.commit_composition();

        assert_eq!(text, "歩指");
    }

    #[test]
    fn tab_while_narrowing_commits_the_candidate_shown() {
        let mut simulator = simulator();
        simulator.run("pome {sleft}{right}/yubi");

        let output = simulator.engine.handle(Key::Tab, 10_000);

        assert_eq!(output.commit, "歩指");
        assert!(!output.consumed);
    }

    #[test]
    fn katakana_and_force_english_work_while_narrowing() {
        let mut simulator = simulator();
        simulator.run("kyou /nihongo{kata}");
        assert_eq!(simulator.text, "キョウ");
        assert_eq!(simulator.engine.view().narrowing, None);

        simulator.run("{esc}{esc}");
        simulator.clear();
        simulator.run("kyou /nihongo{en}");
        assert_eq!(simulator.text, "kyou");
    }

    #[test]
    fn a_digit_while_narrowing_selects_and_commits_the_last_segment() {
        let mut simulator = simulator();

        simulator.run("kyou /nihongo4");

        assert_eq!(simulator.text, "日");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn output_reports_the_length_of_each_segment() {
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        let output = simulator.engine.handle(Key::Right, 10_000);

        assert_eq!(output.clauses, [3, 2]);
    }

    #[test]
    fn a_learned_span_is_used_before_a_particle() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("hamega ");
        assert_eq!(simulator.text, "羽目が");
        simulator.run("{enter}hame {sleft}{enter}");

        // Act
        simulator.run("hamega ");

        // Assert
        // 語を覚える前に「羽目が」で確定したことより、覚えた語を優先する。
        assert_eq!(simulator.text, "羽目が歯目歯目が");
    }

    #[test]
    fn a_span_resegmented_with_its_particle_is_learned_without_the_particle() {
        // Arrange: 「はめが」を「は」「めが」に区切り直して確定する
        let mut simulator = simulator();
        simulator.run("hamega {sleft}{sleft}");
        assert_eq!(simulator.text, "歯目が");
        simulator.run("{enter}");

        // Act
        simulator.run("hame {enter}hamewo ");

        // Assert
        assert_eq!(simulator.text, "歯目が歯目歯目を");
        assert_eq!(simulator.engine.learning.phrase("はめが"), None);
    }

    #[test]
    fn a_suffix_chosen_in_kanji_stays_in_the_learned_span() {
        // Arrange: 「側」は辞書では付属語。「かねがわ」を「かね」「がわ」に区切り直して確定する
        let mut simulator = simulator();
        simulator.run("kanegawa ");
        assert_eq!(simulator.engine.view().reading, "かねがわ");

        // Act
        simulator.run("{sleft}{sleft}{enter}");

        // Assert
        assert_eq!(simulator.text, "鐘側");
        assert_eq!(simulator.engine.learning.phrase("かねがわ"), Some("鐘側"));
    }

    #[test]
    fn splitting_a_particle_off_a_word_learns_nothing() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouha ");

        // Act: 「きょうは」を「きょう」「は」に分けて、「京」と助詞の「は」を選んで確定する
        simulator.run("{sleft} {right} ");
        assert_eq!(simulator.text, "京は");
        simulator.run("{enter}");

        // Assert
        // 「京」は辞書の 1 語なので、語としては覚えない。覚えると、「きょう」を含む変換がどれも変わる。
        assert_eq!(simulator.engine.learning.phrases().count(), 0);
    }



    #[test]
    fn choosing_another_candidate_forgets_the_learned_span() {
        // Arrange: 語を覚えた後に、助詞を付けて確定したことがある
        let mut simulator = simulator();
        simulator.run("hame {sleft}{enter}hamega {enter}hame ");
        assert_eq!(simulator.text, "歯目歯目が歯目");

        // Act: 同じ読みで「羽目」を選び直す
        simulator.run(" ");
        assert_eq!(simulator.text, "歯目歯目が羽目");
        simulator.run("{enter}hamega ");

        // Assert
        assert_eq!(simulator.text, "歯目歯目が羽目羽目が");
    }

    #[test]
    fn segments_merged_into_one_are_learned_as_a_span() {
        // Arrange: 「これ」「あめ」を 1 つの文節に伸ばして、「これ飴」を選ぶ
        let mut simulator = simulator();
        simulator.run("koreame ");
        assert_eq!(simulator.text, "これ雨");
        assert_eq!(simulator.engine.view().reading, "これ");
        simulator.run("{sright}{sright}");
        assert_eq!(simulator.engine.view().reading, "これあめ");
        simulator.run(" ");
        assert_eq!(simulator.text, "これ飴");
        simulator.run("{enter}");

        // Act
        simulator.run("koreame ");

        // Assert
        assert_eq!(simulator.text, "これ飴これ飴");
        assert_eq!(simulator.engine.view().reading, "これあめ");
    }

    #[test]
    fn a_span_read_like_a_word_and_a_particle_leaves_the_particle_alone() {
        // Arrange: 「これは」を「これ」「は」に分けて、「歯」を選んで確定する
        let mut simulator = simulator();
        simulator.run("koreha {sleft}{enter}");
        assert_eq!(simulator.text, "これ歯");
        assert_eq!(simulator.engine.learning.phrase("これは"), Some("これ歯"));

        // Act
        simulator.run("korehaame ");

        // Assert
        // 文の中の「これは」は、助詞の「は」のまま。
        assert_eq!(simulator.text, "これ歯これは雨");
    }

    #[test]
    fn a_dictionary_word_chosen_by_merging_segments_is_learned() {
        // Arrange: 「此雨」は辞書の 1 語だが、変換器は「これ」「あめ」に分ける
        let mut simulator = simulator();
        simulator.run("koreame {sright}{sright}");
        for _ in 0..20 {
            if simulator.text == "此雨" {
                break;
            }
            simulator.run(" ");
        }
        assert_eq!(simulator.text, "此雨");
        simulator.run("{enter}");

        // Act
        simulator.run("koreame ");

        // Assert
        assert_eq!(simulator.text, "此雨此雨");
        assert_eq!(simulator.engine.view().reading, "これあめ");
    }

    #[test]
    fn spans_are_learned_separately_around_an_untouched_segment() {
        // Arrange: 「はめ」「これ」「はめ」の、最初と最後だけを区切り直す
        let mut simulator = simulator();
        simulator.run("hamekorehame ");
        assert_eq!(simulator.text, "羽目これ羽目");

        // Act
        simulator.run("{sleft}{right}{right}{right}{sleft}{enter}");

        // Assert
        assert_eq!(simulator.text, "歯目これ歯目");
        assert_eq!(simulator.engine.learning.phrases().count(), 1);
        assert_eq!(simulator.engine.learning.phrase("はめ"), Some("歯目"));
    }

    #[test]
    fn a_span_as_long_as_a_sentence_is_not_learned() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("watasinonamaehanihongonyuuryokudesu ");
        let converted = simulator.text.clone();

        // Act: 最初の文節を、文の終わりまで伸ばして確定する
        for _ in 0..16 {
            simulator.run("{sright}");
        }
        assert_eq!(simulator.engine.view().reading, "わたしのなまえはにほんごにゅうりょくです");
        simulator.run("{enter}");

        // Assert
        assert_eq!(simulator.text, converted);
        assert_eq!(simulator.engine.learning.phrases().count(), 0);
    }

    #[test]
    fn a_span_with_a_date_is_not_learned() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouha {sleft}");
        let today = simulator
            .engine
            .view()
            .candidates
            .iter()
            .position(|candidate| candidate.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .expect("a date is offered for きょう");

        // Act
        for _ in 0..today {
            simulator.run(" ");
        }
        simulator.run("{enter}");

        // Assert
        // 日付は辞書の語ではないので、前後のつながりを決められない。
        assert_eq!(simulator.engine.learning.phrases().count(), 0);
    }

    #[test]
    fn resegmenting_after_a_katakana_conversion_learns_nothing() {
        // Arrange: カタカナにする変換は、文節に区切らずに始まる
        let mut simulator = simulator();
        simulator.run("hamega{kata}");
        assert_eq!(simulator.text, "ハメガ");

        // Act
        simulator.run("{sleft}{sleft}{enter}");

        // Assert
        assert_eq!(simulator.text, "歯目が");
        assert_eq!(simulator.engine.learning.phrases().count(), 0);
    }


    #[test]
    fn learning_a_span_keeps_choices_for_readings_it_does_not_change() {
        // Arrange: 「あめ」「かね」を 1 つの文節にして「雨鐘」で確定してある
        let mut simulator = simulator();
        simulator.run("amekane {sright}{sright}{enter}");
        assert_eq!(simulator.text, "雨鐘");
        assert_eq!(simulator.engine.learning.conversions("あめかね"), ["雨鐘"]);

        // Act: 「め」「かね」を 1 つの文節にして、「めかね」を「目鐘」として覚える
        simulator.run("mekane {sright}{sright}{enter}");

        // Assert
        assert_eq!(simulator.engine.learning.phrase("めかね"), Some("目鐘"));
        // 「あめかね」は読みに「めかね」を含むが、変換に「目鐘」は使われない。選んだ表記は残す。
        assert_eq!(simulator.engine.learning.conversions("あめかね"), ["雨鐘"]);
    }

    #[test]
    fn a_segment_cannot_shrink_below_one_character_or_grow_past_the_end() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("me ");
        assert_eq!(simulator.engine.view().reading, "め");

        // Act
        simulator.run("{sleft}{sright}");

        // Assert
        assert_eq!(simulator.engine.view().reading, "め");
        assert_eq!(simulator.text, "目");
    }

    #[test]
    fn output_reports_the_focused_segment_inside_the_preedit() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act
        let output = simulator.engine.handle(Key::Right, 10_000);

        // Assert
        // 「今日は晴れ」のうち、「晴れ」は 3 文字目から 2 文字。
        assert_eq!(output.preedit, "今日は晴れ");
        assert_eq!(output.focus, Some((3, 2)));
    }

    #[test]
    fn a_digit_moves_to_the_next_segment_before_the_last_one() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act / Assert
        simulator.run("2");
        assert_eq!(simulator.text, "京は晴れ");
        assert_eq!(simulator.engine.view().mode, Mode::Converting);
        assert_eq!(simulator.engine.view().reading, "はれ");
        simulator.run("2");
        assert_eq!(simulator.text, "京は腫れ");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn dates_are_offered_but_not_remembered() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("kyou 4");

        // Assert
        assert_eq!(simulator.text, "2026-11-25");

        // 日付は日ごとに変わるので、次回の先頭にはしない。
        simulator.run(" kyou ");
        assert_eq!(simulator.text, "2026-11-25 今日");
    }

    #[test]
    fn the_time_is_offered_but_not_remembered() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("ima ");
        let candidates = simulator.engine.view().candidates;
        simulator.run("3");

        // Assert
        assert_eq!(candidates[..3], ["今", "09:05", "2026-11-25 09:05"], "{candidates:?}");
        assert_eq!(simulator.text, "2026-11-25 09:05");

        // 時刻は分ごとに変わるので、次回の先頭にはしない。
        simulator.run("ima ");
        assert_eq!(simulator.engine.view().candidates[0], "今");
    }

    #[test]
    fn symbols_are_offered_for_their_readings() {
        assert_eq!(typed("migi "), "右");
        assert_eq!(typed("migi  "), "→");
    }

    #[test]
    fn muhenkan_switches_to_direct_input() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("{muhenkan}tatoeba kore ");

        // Assert
        assert_eq!(simulator.text, "tatoeba kore ");
        assert_eq!(simulator.engine.view().input_mode, InputMode::Direct);
        assert_eq!(simulator.engine.handle(Key::Char('a'), 10_000), Output::default());
    }







    #[test]
    fn a_chosen_candidate_comes_first_the_next_time() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyou  {enter} ");
        assert_eq!(simulator.text, "京 ");

        // Act
        simulator.run("kyou ");

        // Assert
        assert_eq!(simulator.text, "京 京");
    }

    #[test]
    fn punctuation_right_after_a_commit_is_japanese() {
        assert_eq!(typed("kore {enter},"), "これ、");
        assert_eq!(typed("kore {enter}."), "これ。");
    }


    #[test]
    fn punctuation_after_a_japanese_word_joins_the_composition() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("kore,");

        // Assert
        assert_eq!(simulator.text, "これ、");
        assert_eq!(simulator.engine.view().mode, Mode::Composing);
    }

    #[test]
    fn symbols_typed_while_converting_stay_half_width() {
        assert_eq!(typed("kore ?"), "これ?");
        assert_eq!(typed("kore !"), "これ!");
    }

    #[test]
    fn backspace_removes_one_kana_at_a_time() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("tatoeb");
        assert_eq!(simulator.text, "たとえb");

        // Act / Assert
        simulator.run("{bs}");
        assert_eq!(simulator.text, "たとえ");
        simulator.run("{bs}");
        assert_eq!(simulator.text, "たと");
        simulator.run("{bs}{bs}");
        assert_eq!(simulator.text, "");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn backspace_after_a_doubled_consonant_keeps_the_small_tsu() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("{henkan}gakka");
        assert_eq!(simulator.text, "がっか");

        // Act
        simulator.run("{bs}");
        let after_backspace = simulator.text.clone();
        simulator.run("i");

        // Assert
        // 「っ」は次のかなと "k" を共有しているので、"k" は残る。
        assert_eq!(after_backspace, "がっk");
        assert_eq!(simulator.text, "がっき");
    }

    #[test]
    fn backspace_while_converting_returns_to_kana() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyou ");

        // Act
        simulator.run("{bs}");

        // Assert
        assert_eq!(simulator.text, "きょう");
        assert_eq!(simulator.engine.view().mode, Mode::Composing);
    }

    #[test]
    fn enter_commits_kana_and_resolves_a_trailing_n() {
        assert_eq!(typed("hon{enter}"), "ほん");
        assert_eq!(typed("tatoeba{enter}"), "たとえば");
    }

    #[test]
    fn prolonged_sound_mark_is_part_of_the_word() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("ko-hi-");

        // Assert
        assert_eq!(simulator.text, "こーひー");
    }

    const NEKO_EMOJI: [&str; 3] = ["🐱", "🐈", "😺"];

    #[test]
    fn hiragana_key_selects_the_hiragana_of_the_focused_segment() {
        assert_eq!(typed("tatoeba{hira}"), "たとえば");
        assert_eq!(typed("kyouhahare {right}{hira}"), "今日ははれ");
        assert_eq!(typed("kyouhahare {right}{kata}{hira}\n"), "今日ははれ");
        assert_eq!(typed("kyou /nihongo{hira}"), "きょう");
    }

    #[test]
    fn symbols_key_leaves_only_symbols_and_emoji() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("neko ");
        assert!(simulator.engine.view().candidates.iter().any(|candidate| candidate == "ねこ"));

        // Act
        simulator.run("{sym}");

        // Assert
        let view = simulator.engine.view();
        assert_eq!(view.candidates, NEKO_EMOJI);
        assert_eq!(simulator.text, NEKO_EMOJI[0]);

        // かなの入力中からも、同じ候補になる。
        simulator.run("{esc}{sym}");
        assert_eq!(simulator.engine.view().candidates, NEKO_EMOJI);
    }

    #[test]
    fn symbols_key_changes_nothing_without_symbols() {
        let mut simulator = simulator();
        simulator.run("tatoeba{sym}");
        assert_eq!(simulator.text, "たとえば");
        assert_eq!(simulator.engine.view().mode, Mode::Composing);

        simulator.run(" ");
        let before = simulator.engine.view();
        simulator.run("{sym}");
        assert_eq!(simulator.engine.view(), before);
    }

    #[test]
    fn a_symbol_chosen_with_the_symbols_key_does_not_lead_the_next_conversion() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("neko ");
        let usual = simulator.text.clone();
        simulator.run("{esc}{esc}");
        simulator.clear();

        // Act
        simulator.run("neko{sym}\n");
        assert_eq!(simulator.committed, NEKO_EMOJI[0]);
        simulator.clear();
        simulator.run("neko ");

        // Assert
        assert_eq!(simulator.text, usual);
    }

    #[test]
    fn symbols_key_without_symbols_keeps_narrowing_and_a_brought_back_input() {
        // Arrange
        let mut narrowing = simulator();
        narrowing.run("tatoeba /tato");
        let mut brought_back = simulator();
        brought_back.run("kyouhahare \n{henkan}{henkan}{enter}");

        // Act
        narrowing.run("{sym}");
        brought_back.run("{sym}{esc}{henkan}{henkan}");

        // Assert
        assert_eq!(narrowing.engine.view().narrowing.as_deref(), Some("たと"));
        // 戻しただけの入力は、記号のキーを押した後に取り消しても、言い直しにしない。
        assert_eq!(brought_back.engine.view().candidates, ["きょうははれ"]);
    }

    #[test]
    fn a_resegmented_span_with_a_symbol_is_not_learned_as_a_word() {
        // Arrange: 「め」「やじるし」の 2 文節を、変換を始めた時は 1 文節だったことにする (区切り直した範囲になる)。
        // 「→」は、テスト用の辞書では「やじるし」の語でもある。
        let mut simulator = simulator();
        simulator.run("meyajirushi {right}");
        let regrouped = |simulator: &mut Simulator| {
            let State::Converting(converting) = &mut simulator.engine.state else {
                panic!("not converting");
            };
            converting.converted_ends = vec![5];
            converting.regrouped()
        };
        assert_eq!(regrouped(&mut simulator).len(), 1, "the span is learned without the symbols key");

        // Act
        simulator.run("{sym}");

        // Assert
        assert_eq!(simulator.text, "目→");
        assert!(regrouped(&mut simulator).is_empty());
    }

    #[test]
    fn katakana_key_selects_the_katakana_candidate() {
        assert_eq!(typed("tatoeba{kata}"), "タトエバ");
        assert_eq!(typed("tatoeba{kata}{enter}"), "タトエバ");
    }



    #[test]
    fn an_opening_bracket_starts_a_new_word() {
        assert_eq!(typed("(tatoe"), "(たとえ");
    }

    #[test]
    fn moving_the_cursor_commits_the_composition_as_shown() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("tatoe");

        // Act
        simulator.run("{other}");
        let after_move = simulator.engine.view().mode;
        simulator.run("x");

        // Assert
        assert_eq!(after_move, Mode::Direct);
        assert_eq!(simulator.text, "たとえx");
    }

    #[test]
    fn detection_continues_after_deleting_into_the_previous_word() {
        // 日本語の文には単語の区切りが無い。消した位置から、新しい入力として判定する。
        assert_eq!(typed("xy {bs}{bs}tatoe"), "xたとえ");
    }




    #[test]
    fn retyping_a_word_from_its_start_is_evaluated_again() {
        assert_eq!(typed("kox{bs}{bs}{bs}tatoe"), "たとえ");
    }













    #[test]
    fn commit_composition_returns_what_is_shown() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouha");
        assert_eq!(simulator.engine.preedit(), "きょうは");

        // Act
        let text = simulator.engine.commit_composition();

        // Assert
        assert_eq!(text, "きょうは");
        assert_eq!(simulator.engine.preedit(), "");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
        assert_eq!(simulator.engine.commit_composition(), "");
    }


    #[test]
    fn kana_taken_out_can_still_be_converted_after_it_is_restored() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouha");

        // Act
        let composition = simulator.engine.take_composition().expect("kana is being typed");
        let text = composition.text().to_string();
        let shown = simulator.engine.restore_composition(composition).ok().expect("the engine is idle");
        simulator.run(" \n");

        // Assert
        assert_eq!(text, "きょうは");
        assert_eq!(shown.preedit, "きょうは");
        assert_eq!(simulator.text, "今日は");
    }


    #[test]
    fn a_composition_is_not_restored_over_new_input_or_another_mode() {
        // Arrange: 取り出した後に、別の文字を入力した。
        let mut typed = simulator();
        typed.run("kyou");
        let taken = typed.engine.take_composition().expect("kana is being typed");
        typed.run("a");

        // Act
        let refused = typed.engine.restore_composition(taken);

        // Assert: 戻さずに返す。後から入力した文字は、そのまま残る。
        assert_eq!(refused.err().map(|composition| composition.text().to_string()), Some("きょう".to_string()));
        assert_eq!(typed.engine.preedit(), "あ");

        // Arrange: 取り出した後に、直接入力に切り替えた。
        let mut switched = simulator();
        switched.run("kyou");
        let taken = switched.engine.take_composition().expect("kana is being typed");
        switched.engine.set_input_mode(InputMode::Direct);

        // Act / Assert
        assert!(switched.engine.restore_composition(taken).is_err());
        assert_eq!(switched.engine.preedit(), "");
    }

    fn typed_in_japanese_mode(script: &str) -> String {
        let mut simulator = simulator();
        simulator.run(script);
        simulator.text
    }


    #[test]
    fn japanese_mode_reads_an_english_word_as_kana() {
        assert_eq!(typed_in_japanese_mode("home{enter}"), "ほめ");
    }


    #[test]
    fn japanese_mode_converts_and_continues_with_the_next_word() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("kyou ha");

        // Assert
        assert_eq!(simulator.committed, "今日");
        assert_eq!(simulator.text, "今日は");
        assert_eq!(simulator.engine.view().mode, Mode::Composing);
    }

    #[test]
    fn japanese_mode_composes_symbols_and_digits() {
        assert_eq!(typed_in_japanese_mode("kyou{enter}."), "きょう。");
        assert_eq!(typed_in_japanese_mode("123"), "123");
        assert_eq!(typed_in_japanese_mode("-"), "ー");
    }

    #[test]
    fn japanese_conversion_corrects_extra_keys() {
        for (raw, expected) in [
            ("yapppari", "やっぱり"),
            ("やっっぱり", "やっぱり"),
            ("yappaaari", "やっぱり"),
            ("ukkkari", "うっかり"),
            ("ikkkai", "一回"),
            ("koooori", "氷"),
            ("kooooriwotaberu", "氷を食べる"),
            ("kooooriwotaberu,kooooriwotaberu", "氷を食べる、氷を食べる"),
            ("akaai", "赤い"),
            ("hiraqgana", "ひらがな"),
            ("hiraqgana,korehaqdesu", "ひらがな、これはqです"),
            ("hiraqgana,korehaqdesu,hiraqgana", "ひらがな、これはqです、ひらがな"),
            ("yapppari,korehaqdesu", "やっぱり、これはqです"),
        ] {
            assert_eq!(typed_in_japanese_mode(&format!("{raw} {{enter}}")), expected, "{raw}");
        }
    }

    #[test]
    fn japanese_conversion_keeps_known_readings_and_literal_text() {
        assert_eq!(typed_in_japanese_mode("kiite {enter}"), "聞いて");
        assert_eq!(typed_in_japanese_mode("toriiru {enter}"), "鳥いる");
        assert_eq!(typed_in_japanese_mode("korenee {enter}"), "これねえ");
        assert_eq!(typed_in_japanese_mode("korehaqdesu {enter}"), "これはqです");
        assert_eq!(typed_in_japanese_mode("kyouhaAaa {enter}"), "今日はAaa");
        assert_eq!(typed_in_japanese_mode("あっっ {enter}"), "あっっ");
        assert_eq!(typed_in_japanese_mode("あっっそうだ {enter}"), "あっっそうだ");
        assert_eq!(typed_in_japanese_mode("やあっっそうだ {enter}"), "やあっっそうだ");
        assert_eq!(typed_in_japanese_mode("uwaltultusugoi {enter}"), "うわっっすごい");
        assert_eq!(typed_in_japanese_mode("neee {enter}"), "ねええ");
        assert_eq!(typed_in_japanese_mode("neee! {enter}"), "ねええ!");
        assert_eq!(typed_in_japanese_mode("haaa {enter}"), "はああ");
    }

    #[test]
    fn a_picked_candidate_protects_its_reading_from_typos() {
        let mut simulator = simulator();
        simulator.engine.learning.record_pick("や", "矢").unwrap();

        simulator.run("yapppari {enter}");

        assert_eq!(simulator.committed, "矢っっぱり");
    }


    #[test]
    fn a_picked_candidate_can_stay_between_two_corrections() {
        let mut simulator = simulator();
        simulator.engine.learning.record_pick("きょう、", "京、").unwrap();

        simulator.run("hiraqgana,kyou,hiraqgana {enter}");

        assert_eq!(simulator.committed, "ひらがな、京、ひらがな");
    }

    #[test]
    fn backing_out_of_a_correction_restores_the_original_input() {
        let mut simulator = simulator();
        simulator.run("yapppari ");
        assert_eq!(simulator.text, "やっぱり");

        simulator.run("{esc}{enter}");
        assert_eq!(simulator.committed, "やっっぱり");
    }

    #[test]
    fn japanese_mode_offers_circled_numbers_before_other_symbols() {
        let mut simulator = simulator();
        simulator.run("1 ");
        assert_eq!(&simulator.engine.view().candidates[..3], ["1", "①", "⚀"]);

        simulator.run("2");
        assert_eq!(simulator.committed, "①");
    }

    #[test]
    fn japanese_mode_offers_circled_numbers_from_zero_to_fifty() {
        for (digits, circled) in [("0", "⓪"), ("20", "⑳"), ("21", "㉑"), ("35", "㉟"), ("36", "㊱"), ("50", "㊿")] {
            assert_eq!(typed_in_japanese_mode(&format!("{digits}  {{enter}}")), circled);
        }
        for digits in ["01", "51", "123"] {
            let mut simulator = simulator();
            simulator.run(&format!("{digits} "));
            assert_eq!(simulator.engine.view().candidates, [digits]);
        }
    }


    #[test]
    fn escape_in_japanese_mode_cancels_the_composition() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyou");

        // Act
        let output = simulator.engine.handle(Key::Escape, 1_000);

        // Assert
        assert_eq!(
            output,
            Output {
                consumed: true,
                ..Output::default()
            }
        );
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn escape_while_converting_in_japanese_mode_returns_to_kana() {
        assert_eq!(typed_in_japanese_mode("kyou {esc}"), "きょう");
    }



    #[test]
    fn muhenkan_in_japanese_mode_commits_what_is_shown() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("kyou{muhenkan}kyou ");

        // Assert
        assert_eq!(simulator.text, "きょうkyou ");
        assert_eq!(simulator.engine.input_mode(), InputMode::Direct);
    }


    fn leaving_simulator() -> Simulator {
        simulator_from(EngineConfig {
            leave_japanese_for_english: true,
            ..EngineConfig::default()
        })
    }


    #[test]
    fn an_uppercase_first_letter_leaves_japanese_input() {
        // Arrange: 何も入力していない
        let mut simulator = leaving_simulator();

        // Act: "I " と打つ
        let letter = simulator.engine.handle(Key::Char('I'), 10_000);
        let space = simulator.engine.handle(Key::Space, 10_050);

        // Assert
        // 1 文字目の大文字で抜ける。大文字も続く空白も、直接入力の打鍵として入力先に通る。
        assert_eq!(simulator.engine.input_mode(), InputMode::Direct);
        assert!(!letter.consumed && letter.commit.is_empty() && letter.preedit.is_empty());
        assert!(!space.consumed);
    }




    #[test]
    fn english_like_keys_while_typing_keep_japanese_input() {
        // 何文字か入力している途中の大文字、ローマ字として読めない並び、英語が続く記号は、打ち間違いとみなす。
        // JIS キーボードの ¥ キーは、2 バイトの文字として届く。
        for typed in ["kyouhaI", "kyouhapl", "korehast", "kyouha@", "3gatsu?korehast", "k,kanast", "¥st"] {
            // Arrange
            let mut simulator = leaving_simulator();

            // Act
            simulator.run(typed);

            // Assert: 日本語入力のまま、何も確定しない。
            assert_eq!(simulator.engine.input_mode(), InputMode::Japanese, "{typed}");
            assert_eq!(simulator.committed, "", "{typed}");
            assert!(!simulator.engine.preedit().is_empty(), "{typed}");
        }
    }

    #[test]
    fn an_uppercase_letter_while_converting_keeps_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();
        simulator.run("kyouha ");

        // Act
        simulator.run("T");

        // Assert: 変換を確定して、大文字から日本語の入力を続ける。
        assert_eq!(simulator.committed, "今日は");
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
    }

    #[test]
    fn an_uppercase_letter_after_committing_leaves_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();
        simulator.run("kyouha\n");

        // Act
        simulator.run("It");

        // Assert
        assert_eq!(simulator.text, "きょうはIt");
        assert_eq!(simulator.engine.input_mode(), InputMode::Direct);
    }

    #[test]
    fn romaji_does_not_leave_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();

        // Act: 促音、撥音、拗音、長音を含む入力
        simulator.run("kocchihasinkansennnonyu-su");

        // Assert
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
        assert_eq!(simulator.text, "こっちはしんかんせんのにゅーす");
    }

    #[test]
    fn rare_but_finished_romaji_does_not_leave_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();

        // Act: 英語の綴りに多い "th" "dh" "tw" "kw" で始まるかなと、"zh" (←)、"wi" (うぃ)
        simulator.run("thidhitwukwazhwi");

        // Assert
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
        assert_eq!(simulator.engine.preedit(), "てぃでぃとぅくぁ←うぃ");
    }



    #[test]
    fn a_symbol_with_nothing_typed_leaves_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();

        // Act
        simulator.run("#");

        // Assert
        assert_eq!(simulator.text, "#");
        assert_eq!(simulator.engine.input_mode(), InputMode::Direct);
    }

    #[test]
    fn japanese_symbols_do_not_leave_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();

        // Act
        simulator.run("[ra-menn~],.kan'i!?");

        // Assert
        assert_eq!(simulator.text, "「らーめん〜」、。かんい!?");
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
    }

    #[test]
    fn a_slash_with_nothing_typed_does_not_leave_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();

        // Act
        simulator.run("/");

        // Assert
        assert_eq!(simulator.engine.preedit(), "・");
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
    }

    #[test]
    fn a_slash_in_japanese_input_is_a_middle_dot() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("neko/inu\n");

        // Assert
        assert_eq!(simulator.text, "ねこ・いぬ");
    }

    #[test]
    fn a_symbol_in_a_romaji_rule_does_not_leave_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();

        // Act: "z/" は「・」
        simulator.run("z/");

        // Assert
        assert_eq!(simulator.text, "・");
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
    }



    #[test]
    fn a_space_with_nothing_typed_leaves_japanese_input() {
        // Arrange
        let mut simulator = leaving_simulator();
        simulator.run("kyouha\n");

        // Act
        simulator.run(" ");

        // Assert
        assert_eq!(simulator.text, "きょうは ");
        assert_eq!(simulator.engine.input_mode(), InputMode::Direct);
    }

    #[test]
    fn a_space_while_typing_converts_instead_of_leaving() {
        // Arrange
        let mut simulator = leaving_simulator();

        // Act
        simulator.run("kyouha ");

        // Assert
        assert_eq!(simulator.text, "今日は");
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
    }

    #[test]
    fn japanese_input_stays_when_leaving_is_off() {
        // Arrange: 既定では無効
        let mut simulator = simulator();

        // Act
        simulator.run("kyouhathI");

        // Assert
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
    }





    #[test]
    fn a_key_between_two_henkan_presses_is_not_a_double_press() {
        // Arrange
        let mut simulator = simulator();

        // Act: 400 ミリ秒の内に「かな」「a」「かな」
        simulator.run("{henkan}a{henkan}");

        // Assert
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
        assert_eq!(simulator.engine.preedit(), "あ");
    }

    #[test]
    fn muhenkan_twice_stays_in_direct_input() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("{muhenkan}{muhenkan}");

        // Assert
        assert_eq!(simulator.engine.input_mode(), InputMode::Direct);
    }










    #[test]
    fn muhenkan_in_direct_input_changes_nothing() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("{muhenkan}home");

        // Act
        let output = simulator.engine.handle(Key::Muhenkan, 10_000);

        // Assert
        // 入力先へ通すと、空白を入力する入力先がある。
        assert!(output.consumed);
        assert_eq!(output.commit, "");
        assert_eq!(output.preedit, "");
        assert_eq!(simulator.engine.input_mode(), InputMode::Direct);
    }

    #[test]
    fn henkan_returns_from_direct_input_to_japanese_mode() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("{muhenkan}home ");

        // Act
        simulator.run("{henkan}home");

        // Assert
        assert_eq!(simulator.text, "home ほめ");
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
    }





    /// 「えもじ」を変換し、2 番目の候補 (「絵文字を探す」) を選んで確定し、絵文字モードに入る。
    const OPEN_EMOJI_SEARCH: &str = "emoji  \n";

    fn emoji_view(simulator: &Simulator) -> EmojiView {
        simulator.engine.view().emoji.expect("in the emoji mode")
    }

    #[test]
    fn emoji_search_is_offered_after_the_word_emoji() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("emoji ");

        // Assert
        assert_eq!(&simulator.engine.view().candidates[..3], ["絵文字", "絵文字を探す", "えもじ"]);
    }

    #[test]
    fn the_word_emoji_is_still_committed_with_space_and_enter() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("emoji \n");

        // Assert
        assert_eq!(simulator.text, "絵文字");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn choosing_emoji_search_opens_the_first_group() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run(OPEN_EMOJI_SEARCH);

        // Assert
        let view = simulator.engine.view();
        assert_eq!(simulator.text, "");
        assert_eq!(view.mode, Mode::Emoji);
        assert_eq!(view.candidates, ["😺", "☺️"]);
        assert_eq!(view.selected, Some(0));
        let emoji = view.emoji.expect("in the emoji mode");
        assert_eq!(emoji.groups, ["スマイリー", "動物"]);
        assert_eq!(emoji.group, Some(0));
        assert_eq!(emoji.name, "笑う猫");
    }

    #[test]
    fn typing_in_the_emoji_mode_searches_by_kana_and_english() {
        // Arrange
        let mut kana = simulator();
        let mut english = simulator();

        // Act
        kana.run(&format!("{OPEN_EMOJI_SEARCH}neko"));
        english.run(&format!("{OPEN_EMOJI_SEARCH}cat"));

        // Assert
        assert_eq!(kana.engine.view().candidates, ["🐱", "🐈", "😺"]);
        assert_eq!(emoji_view(&kana).query, "ねこ");
        assert_eq!(emoji_view(&kana).group, None);
        assert_eq!(english.engine.view().candidates, ["🐈"]);
        // 検索語は入力先に出さない。
        assert_eq!(kana.text, "");
    }

    #[test]
    fn enter_commits_the_selected_emoji_and_leaves_the_emoji_mode() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run(&format!("{OPEN_EMOJI_SEARCH}neko{{right}}\n"));

        // Assert
        assert_eq!(simulator.text, "🐈");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn shift_arrows_switch_groups_and_arrows_move_in_the_grid() {
        // Arrange
        let mut wrapped = simulator();
        let mut simulator = simulator();

        // Act
        simulator.run(&format!("{OPEN_EMOJI_SEARCH}{{sright}}{{right}}{{right}}{{right}}{{left}}"));
        wrapped.run(&format!("{OPEN_EMOJI_SEARCH}{{sleft}}{{down}}"));

        // Assert
        assert_eq!(simulator.engine.view().candidates, ["🐱", "🐈", "🐶", "👍", "🤝"]);
        assert_eq!(simulator.engine.view().selected, Some(2));
        assert_eq!(emoji_view(&simulator).group, Some(1));
        // 前のグループは最後のグループに回る。下の行が無ければ最後の絵文字で止まる。
        assert_eq!(emoji_view(&wrapped).group, Some(1));
        assert_eq!(wrapped.engine.view().selected, Some(4));
    }

    #[test]
    fn switching_groups_clears_the_query() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run(&format!("{OPEN_EMOJI_SEARCH}neko{{sright}}"));

        // Assert: 検索の前に見ていたグループ (最初のグループ) の次の一覧になる。
        assert_eq!(emoji_view(&simulator).query, "");
        assert_eq!(emoji_view(&simulator).group, Some(1));
    }

    #[test]
    fn tab_shows_the_skin_tones_of_the_selected_emoji() {
        // Arrange
        let mut simulator = simulator();
        simulator.run(&format!("{OPEN_EMOJI_SEARCH}iine"));

        // Act
        simulator.run("{tab}");
        let shown = emoji_view(&simulator);
        simulator.run("{right}\n");

        // Assert
        assert_eq!(shown.variants, ["👍", "👍🏻", "👍🏿"]);
        assert_eq!(shown.variant, Some(0));
        assert_eq!(simulator.text, "👍🏻");
    }

    #[test]
    fn tab_does_nothing_for_an_emoji_without_skin_tones() {
        // Arrange
        let mut simulator = simulator();
        simulator.run(OPEN_EMOJI_SEARCH);

        // Act
        simulator.run("{tab}");

        // Assert
        assert_eq!(emoji_view(&simulator).variant, None);
    }

    #[test]
    fn escape_closes_the_skin_tones_and_then_the_emoji_mode() {
        // Arrange
        let mut simulator = simulator();
        simulator.run(&format!("{OPEN_EMOJI_SEARCH}iine{{tab}}"));

        // Act
        simulator.run("{esc}");
        let after_first = emoji_view(&simulator).variant;
        simulator.run("{esc}");

        // Assert
        assert_eq!(after_first, None);
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
        assert_eq!(simulator.text, "");
    }

    #[test]
    fn backspace_on_an_empty_query_leaves_the_emoji_mode() {
        // Arrange
        let mut simulator = simulator();
        simulator.run(&format!("{OPEN_EMOJI_SEARCH}n"));

        // Act
        simulator.run("{bs}");
        let after_first = simulator.engine.view().mode;
        simulator.run("{bs}");

        // Assert
        assert_eq!(after_first, Mode::Emoji);
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn typing_with_emoji_search_selected_starts_the_query() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("emoji  i");

        // Assert
        assert_eq!(simulator.engine.view().mode, Mode::Emoji);
        assert_eq!(emoji_view(&simulator).query, "い");
        assert_eq!(simulator.text, "");
    }

    #[test]
    fn eisu_leaves_the_emoji_mode_for_direct_input() {
        // Arrange
        let mut simulator = simulator();
        simulator.run(OPEN_EMOJI_SEARCH);

        // Act
        simulator.press(Key::Muhenkan);

        // Assert
        assert_eq!(simulator.engine.input_mode(), InputMode::Direct);
        assert_eq!(simulator.engine.view().emoji, None);
    }

    #[test]
    fn leaving_the_conversion_without_enter_commits_the_word_emoji() {
        // Arrange: 「絵文字を探す」を選んだ状態
        let mut focus_change = simulator();
        let mut eisu = simulator();
        let mut tab = simulator();
        for simulator in [&mut focus_change, &mut eisu, &mut tab] {
            simulator.run("emoji  ");
        }

        // Act
        let committed = focus_change.engine.commit_composition();
        eisu.press(Key::Muhenkan);
        tab.run("{tab}");

        // Assert: 操作の名前を入力先に出さず、読みも捨てない。
        assert_eq!(committed, "絵文字");
        assert_eq!(eisu.text, "絵文字");
        assert_eq!(tab.text, "絵文字\t");
        assert_eq!(tab.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn emoji_search_is_offered_only_when_emoji_is_the_whole_conversion() {
        // Arrange
        let mut sentence = simulator();
        let mut resized = simulator();

        // Act
        sentence.run("emojinyuuryoku ");
        resized.run("emoji {sleft}");
        let after_shrinking = resized.engine.view().candidates;
        resized.run("{sright}");

        // Assert
        assert!(!sentence.engine.view().candidates.contains(&"絵文字を探す".to_string()));
        assert!(!after_shrinking.contains(&"絵文字を探す".to_string()));
        assert_eq!(resized.engine.view().candidates[1], "絵文字を探す");
    }

    #[test]
    fn an_uppercase_letter_with_emoji_search_selected_starts_the_query() {
        // Arrange
        let mut simulator = leaving_simulator();

        // Act
        simulator.run("emoji  C");

        // Assert: 日本語入力から抜けずに、絵文字モードの検索語にする。
        assert_eq!(simulator.engine.view().mode, Mode::Emoji);
        assert_eq!(emoji_view(&simulator).query, "c");
        assert_eq!(simulator.text, "");
    }

    #[test]
    fn a_phrase_forgotten_by_another_process_is_forgotten_here_on_the_next_save() {
        // Arrange: 別のプロセスが覚えた語を、このプロセスも起動時に読み込んでいる
        let path = std::env::temp_dir().join(format!("kayoiji-engine-{}-shared", std::process::id())).join("learning.json");
        let _ = std::fs::remove_dir_all(path.parent().expect("has parent"));
        Learning::load(&path)
            .expect("empty")
            .record_phrase(&words(&[("は", "歯"), ("め", "目")]))
            .expect("saved");
        let mut simulator = Simulator::new(Engine::new(
            sample_converter(),
            Learning::load(&path).expect("loads"),
            EngineConfig::default(),
        ));
        simulator.run("hamega \n");
        assert_eq!(simulator.text, "歯目が");
        Learning::load(&path).expect("loads").forget_phrase("はめ").expect("saved");

        // Act: このプロセスで別の文を確定して、学習を保存する
        simulator.clear();
        simulator.run("ame \nhamega ");

        // Assert
        assert_eq!(simulator.text, "雨羽目が");
    }

    #[test]
    fn learned_spans_are_used_after_a_restart() {
        // Arrange
        let mut learning = Learning::in_memory();
        learning.record_phrase(&words(&[("は", "歯"), ("め", "目")])).expect("recorded");
        let config = EngineConfig::default();
        let mut simulator = Simulator::new(Engine::new(sample_converter(), learning, config));

        // Act
        simulator.run("hamega ");

        // Assert
        assert_eq!(simulator.text, "歯目が");
    }

    #[test]
    fn a_span_dropped_beyond_the_limit_is_no_longer_converted() {
        // Arrange: 覚えた語が上限に達していて、いちばん古い語が「はめ」
        let mut learning = Learning::in_memory();
        learning.record_phrase(&words(&[("は", "歯"), ("め", "目")])).expect("recorded");
        while learning.phrase_to_drop("これあめ").is_none() {
            let reading = format!("よみ{}", learning.phrases().count());
            learning.record_phrase(&words(&[(reading.as_str(), "語"), ("ご", "後")])).expect("recorded");
        }
        let config = EngineConfig::default();
        let mut simulator = Simulator::new(Engine::new(sample_converter(), learning, config));
        simulator.run("hame ");
        assert_eq!(simulator.text, "歯目");
        simulator.run("{enter}");

        // Act: 新しい語を覚える
        simulator.run("koreame {sright}{sright}{enter}");

        // Assert
        assert_eq!(simulator.engine.learning.phrase("はめ"), None);
        simulator.run("hamega ");
        assert!(simulator.text.ends_with("羽目が"), "{}", simulator.text);
    }

    #[test]
    fn a_composition_stays_until_it_is_committed() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("tatoeba");

        // Act: 放置しても、カーソル移動のキーを押しても確定しない
        simulator.wait(60_000);
        simulator.run("{left}{right}{up}{down}{tab}{sleft}");

        // Assert
        assert_eq!(simulator.committed, "");
        assert_eq!(simulator.engine.preedit(), "たとえば");
        assert_eq!(simulator.engine.view().mode, Mode::Composing);
    }

    #[test]
    fn committing_a_candidate_reports_the_text_and_clears_the_preedit() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyou ");
        assert_eq!(simulator.engine.preedit(), "今日");

        // Act
        let output = simulator.engine.handle(Key::Enter, 10_000);

        // Assert
        assert_eq!(
            output,
            Output {
                consumed: true,
                commit: "今日".to_string(),
                preedit: String::new(),
                focus: None,
                caret: None,
                clauses: Vec::new(),
            }
        );
    }

    #[test]
    fn a_conversion_taken_out_continues_after_it_is_restored() {
        // Arrange: 変換中に、2 つ目の文節へ移ってある。
        let mut simulator = simulator();
        simulator.run("kyouhahare ");
        simulator.engine.handle(Key::Right, 10_000);

        // Act
        let composition = simulator.engine.take_composition().expect("a conversion is in progress");

        // Assert: 取り出した後のエンジンは、何も入力していない。
        assert_eq!(composition.text(), "今日は晴れ");
        assert_eq!(simulator.engine.preedit(), "");
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
        assert_eq!(simulator.engine.commit_composition(), "");

        // Act
        let shown = simulator.engine.restore_composition(composition).ok().expect("the engine is idle");

        // Assert: 未確定文字列、選んでいる文節、文節の区切りが、取り出す前のとおりに出る。
        assert_eq!(
            shown,
            Output {
                consumed: true,
                commit: String::new(),
                preedit: "今日は晴れ".to_string(),
                focus: Some((3, 2)),
                caret: None,
                clauses: vec![3, 2],
            }
        );
        assert_eq!(simulator.engine.view().mode, Mode::Converting);
        assert_eq!(simulator.engine.view().reading, "はれ");
        assert_eq!(simulator.engine.commit_composition(), "今日は晴れ");
    }

    #[test]
    fn nothing_is_taken_out_unless_kana_or_a_conversion_is_in_progress() {
        // Arrange: 何も入力していないエンジンと、かよいじメニューを出しているエンジン。
        let mut idle = simulator();
        let mut menu = simulator();
        menu.run("{henkan}{henkan}");

        // Act / Assert
        assert!(idle.engine.take_composition().is_none());
        assert!(menu.engine.take_composition().is_none());
        // 取り出さなかった時は、状態を変えない。
        assert_eq!(menu.engine.view().mode, Mode::Menu);
    }

    #[test]
    fn a_correction_cannot_move_a_picked_candidate_to_another_position() {
        let mut simulator = simulator();
        let uncorrected = simulator.engine.converter().segments("ひらqがな、ひらあq");
        assert_eq!(uncorrected[0].reading, "ひらq");
        simulator.engine.learning.record_pick("ひらq", "ヒラq").unwrap();

        simulator.run("hiraqgana,hiraaq ");

        assert!(simulator.text.starts_with("ヒラq"), "{}", simulator.text);
    }

    #[test]
    fn japanese_mode_passes_keys_through_when_nothing_is_typed() {
        // Arrange
        let mut simulator = simulator();

        // Act
        let space = simulator.engine.handle(Key::Space, 0);
        let enter = simulator.engine.handle(Key::Enter, 50);
        let backspace = simulator.engine.handle(Key::Backspace, 100);

        // Assert
        assert_eq!(space, Output::default());
        assert_eq!(enter, Output::default());
        assert_eq!(backspace, Output::default());
    }

    #[test]
    fn kana_twice_opens_the_menu_only_when_nothing_is_typed() {
        // Arrange
        let mut idle = simulator();
        let mut composing = simulator();
        composing.run("kyou");

        // Act
        idle.run("{henkan}{henkan}");
        composing.run("{henkan}{henkan}");

        // Assert: 入力中の「かな」は文節の区切りで、続けて押してもメニューは出ない。
        assert_eq!(idle.engine.view().mode, Mode::Menu);
        assert_eq!(idle.text, "");
        assert_eq!(composing.engine.view().mode, Mode::Composing);
        assert_eq!(composing.text, "きょう");
    }

    #[test]
    fn a_slow_second_kana_does_not_open_the_menu() {
        // Arrange
        let mut simulator = simulator();
        simulator.engine.handle(Key::Henkan, 1_000);

        // Act
        simulator.engine.handle(Key::Henkan, 1_001 + DOUBLE_PRESS_MS);

        // Assert
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn a_kana_between_other_keys_is_not_a_double_press() {
        // Arrange
        let mut simulator = simulator();

        // Act: 間に確定を挟んだ
        simulator.run("{henkan}a{enter}{henkan}");

        // Assert
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
        assert_eq!(simulator.text, "あ");
    }

    #[test]
    fn a_kana_marked_outside_the_engine_counts_as_the_first_press() {
        // Arrange: OS が「かな」で入力メソッドを選び直した。その打鍵はエンジンに渡らない
        let mut simulator = simulator();
        simulator.engine.set_input_mode(InputMode::Direct);
        simulator.engine.set_input_mode(InputMode::Japanese);
        simulator.engine.mark_henkan(1_000);

        // Act
        simulator.engine.handle(Key::Henkan, 1_200);

        // Assert
        assert_eq!(simulator.engine.view().mode, Mode::Menu);
    }

    #[test]
    fn the_kana_that_returns_from_direct_input_counts_as_the_first_press() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("{muhenkan}");

        // Act
        simulator.run("{henkan}{henkan}");

        // Assert
        assert_eq!(simulator.engine.input_mode(), InputMode::Japanese);
        assert_eq!(simulator.engine.view().mode, Mode::Menu);
    }

    #[test]
    fn the_menu_offers_other_conversions_of_a_cancelled_input() {
        // Arrange: 変換を見てから、かなに戻して、入力を取り消した
        let mut simulator = simulator();
        simulator.run("kyouhahare ");
        assert_eq!(simulator.text, "今日は晴れ");
        simulator.run("{esc}{esc}");
        assert_eq!(simulator.text, "");

        // Act
        simulator.run("{henkan}{henkan}");
        let view = simulator.engine.view();
        simulator.run("{enter}");

        // Assert: 見て捨てた変換は出さない。メニューは未確定文字列を出さない。
        assert_eq!(view.mode, Mode::Menu);
        assert_eq!(view.selected, Some(0));
        assert!(!view.candidates.is_empty());
        assert!(!view.candidates.contains(&"今日は晴れ".to_string()), "{:?}", view.candidates);
        assert_eq!(simulator.text, view.candidates[0]);
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn the_menu_corrects_mistyped_keys_of_a_cancelled_input() {
        // Arrange: 母音を打ちすぎたまま、変換せずに取り消した
        let mut simulator = simulator();
        simulator.run("kyouhahareee{esc}");

        // Act
        simulator.run("{henkan}{henkan}");

        // Assert
        assert_eq!(simulator.engine.view().candidates[0], "今日は晴れ");

        // Act: 2 つ目を数字で選ぶ
        let second = simulator.engine.view().candidates[1].clone();
        simulator.run("2");

        // Assert: 言い直した入力は、次のメニューに言い直しとしては出ない。確定した入力として、かなに戻せる。
        assert_eq!(simulator.text, second);
        simulator.run("{henkan}{henkan}");
        let view = simulator.engine.view();
        assert_eq!(view.candidates.len(), 1);
        assert_eq!(view.recall, Some(0));
    }

    #[test]
    fn the_menu_without_items_closes_without_passing_the_key() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("{henkan}{henkan}");
        assert_eq!(simulator.engine.view().mode, Mode::Menu);
        assert_eq!(simulator.engine.view().selected, None);

        // Act
        let enter = simulator.engine.handle(Key::Enter, 10_000);

        // Assert
        assert!(enter.consumed);
        assert_eq!(simulator.engine.view().mode, Mode::Direct);
    }

    #[test]
    fn a_letter_typed_in_the_menu_closes_it_and_starts_an_input() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare{esc}{henkan}{henkan}");

        // Act
        simulator.run("a");

        // Assert
        assert_eq!(simulator.engine.view().mode, Mode::Composing);
        assert_eq!(simulator.text, "あ");
    }

    #[test]
    fn a_short_cancelled_input_is_not_remembered() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("me{esc}{henkan}{henkan}");

        // Assert
        assert!(simulator.engine.view().candidates.is_empty());
    }

    #[test]
    fn the_menu_brings_back_the_last_committed_input_as_kana() {
        // Arrange: 変換して確定した
        let mut simulator = simulator();
        simulator.run("kyouhahare \n");
        assert_eq!(simulator.text, "今日は晴れ");

        // Act
        simulator.run("{henkan}{henkan}");
        let view = simulator.engine.view();
        simulator.run("{enter}");

        // Assert: 確定した文字列は入力先に残り、かなが未確定文字列に戻る。
        assert_eq!(view.candidates, ["きょうははれ"]);
        assert_eq!(view.recall, Some(0));
        assert_eq!(simulator.engine.view().mode, Mode::Composing);
        assert_eq!(simulator.committed, "今日は晴れ");
        assert_eq!(simulator.text, "今日は晴れきょうははれ");

        // Act: Space で変換し直す
        simulator.run(" ");

        // Assert
        assert_eq!(simulator.engine.view().mode, Mode::Converting);
        assert_eq!(simulator.text, "今日は晴れ今日は晴れ");
    }

    #[test]
    fn an_input_committed_as_kana_is_brought_back_with_its_boundaries() {
        // Arrange: 区切りが無ければ「かに」になる打鍵を、「かん」「い」に分けて打って、かなのまま確定した
        let mut simulator = simulator();
        simulator.run("kan{henkan}i\n");
        assert_eq!(simulator.text, "かんい");

        // Act
        simulator.run("{henkan}{henkan}{enter}");

        // Assert
        assert_eq!(simulator.engine.view().reading, "かんい");
        assert_eq!(simulator.text, "かんいかんい");
    }

    #[test]
    fn short_and_english_commits_do_not_replace_the_remembered_input() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare \n");

        // Act: 読みが 2 文字の入力と、かなの入力中と変換中に英字のまま確定した入力
        simulator.run("ame \ngithub{en}nihongo {en}");
        simulator.run("{henkan}{henkan}");

        // Assert
        assert_eq!(simulator.committed, "今日は晴れ雨githubnihongo");
        assert_eq!(simulator.engine.view().candidates, ["きょうははれ"]);
    }

    #[test]
    fn a_converted_input_is_brought_back_with_its_boundaries() {
        // Arrange: 区切りが無ければ「今日羽目」になる読みを、「きょうは」「め」に分けて変換して確定した
        let mut simulator = simulator();
        simulator.run("kyouha{henkan}me \n");
        assert_eq!(simulator.text, "今日は目");

        // Act
        simulator.run("{henkan}{henkan}{enter}");
        let view = simulator.engine.view();
        simulator.run(" ");

        // Assert: 区切りがあるので、ここまでの読みを変換した結果も出る。
        assert_eq!(view.reading, "きょうはめ");
        assert!(!view.live.is_empty());
        assert_eq!(simulator.text, "今日は目今日は目");
    }

    #[test]
    fn an_input_committed_by_a_shortcut_or_by_leaving_japanese_input_is_remembered() {
        // Arrange
        let mut shortcut = simulator();
        let mut direct = simulator();

        // Act: かなの入力中に、ショートカットを押したものと、「英数」を押したもの
        shortcut.run("kyouhahare{other}{henkan}{henkan}");
        direct.run("kyouhahare{muhenkan}{henkan}{henkan}");

        // Assert
        assert_eq!(shortcut.committed, "きょうははれ");
        assert_eq!(shortcut.engine.view().candidates, ["きょうははれ"]);
        assert_eq!(direct.committed, "きょうははれ");
        assert_eq!(direct.engine.view().candidates, ["きょうははれ"]);
    }

    #[test]
    fn an_input_committed_by_leaving_the_input_target_is_remembered() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare ");

        // Act
        let committed = simulator.engine.commit_composition();
        simulator.run("{henkan}{henkan}");

        // Assert
        assert_eq!(committed, "今日は晴れ");
        assert_eq!(simulator.engine.view().candidates, ["きょうははれ"]);
    }

    #[test]
    fn an_input_committed_while_retyping_a_clause_is_remembered_by_its_reading() {
        // Arrange: 「晴れ」の文節を「あめ」に打ち直して、かなのまま確定した
        let mut simulator = simulator();
        simulator.run("kyouhahare {right}{henkan}ame\n");
        assert_eq!(simulator.text, "今日はあめ");

        // Act
        simulator.run("{henkan}{henkan}");

        // Assert
        assert_eq!(simulator.engine.view().candidates, ["きょうはあめ"]);
    }

    #[test]
    fn boundaries_typed_while_retyping_a_clause_come_back() {
        // Arrange: 「晴れ」の文節を、「は」「め」に分けて打ち直して、かなのまま確定した
        let mut simulator = simulator();
        simulator.run("kyouhahare {right}{henkan}ha{henkan}me\n");
        assert_eq!(simulator.text, "今日ははめ");

        // Act
        simulator.run("{henkan}{henkan}{enter} ");

        // Assert: 区切りが無ければ「羽目」になる。
        assert_eq!(simulator.engine.view().segments, ["今日は", "は", "目"]);
    }

    #[test]
    fn a_conversion_committed_while_retyping_nothing_is_remembered_whole() {
        // Arrange: 文節を打ち直し始めて、何も打たずに確定した
        let mut simulator = simulator();
        simulator.run("kyouhahare {henkan}\n");
        assert_eq!(simulator.text, "今日は晴れ");

        // Act
        simulator.run("{henkan}{henkan}");

        // Assert
        assert_eq!(simulator.engine.view().candidates, ["きょうははれ"]);
    }

    #[test]
    fn cancelling_a_brought_back_input_leaves_the_menu_as_it_was() {
        // Arrange: かなに戻してすぐ取り消したものと、1 文字打ってから取り消したもの
        let mut untouched = simulator();
        let mut edited = simulator();
        untouched.run("kyouhahare \n{henkan}{henkan}{enter}{esc}");
        edited.run("kyouhahare \n{henkan}{henkan}{enter}a{esc}");

        // Act
        untouched.run("{henkan}{henkan}");
        edited.run("{henkan}{henkan}");

        // Assert: 戻しただけの入力は、言い直しにしない。確定済みの表記が、もう 1 度確定されてしまう。
        assert_eq!(untouched.text, "今日は晴れ");
        assert_eq!(untouched.engine.view().candidates, ["きょうははれ"]);
        let view = edited.engine.view();
        assert!(view.candidates.len() > 1, "{:?}", view.candidates);
        assert_eq!(view.recall, Some(view.candidates.len() - 1));
    }

    #[test]
    fn a_chosen_correction_is_remembered_by_the_reading_it_was_converted_from() {
        // Arrange: 母音を打ちすぎた入力を取り消して、言い直しを確定した
        let mut simulator = simulator();
        simulator.run("kyouhahareee{esc}{henkan}{henkan}{enter}");
        assert_eq!(simulator.text, "今日は晴れ");

        // Act
        simulator.run("{henkan}{henkan}");

        // Assert: 打ったままの「きょうははれええ」ではない。
        let view = simulator.engine.view();
        assert_eq!(view.candidates, ["きょうははれ"]);
        assert_eq!(view.recall, Some(0));
    }

    #[test]
    fn the_menu_lists_the_newer_input_first() {
        // Arrange: 確定した後に別の入力を取り消したものと、取り消した後に別の入力を確定したもの
        let mut cancelled_later = simulator();
        cancelled_later.run("nihongo \nkyouhahare{esc}");
        let mut committed_later = simulator();
        committed_later.run("kyouhahare{esc}nihongo \n");

        // Act
        cancelled_later.run("{henkan}{henkan}");
        committed_later.run("{henkan}{henkan}");

        // Assert
        let view = cancelled_later.engine.view();
        assert_eq!(view.candidates[0], "今日は晴れ");
        assert_eq!(view.candidates.last().map(String::as_str), Some("にほんご"));
        assert_eq!(view.recall, Some(view.candidates.len() - 1));
        let view = committed_later.engine.view();
        assert_eq!(view.candidates[0], "にほんご");
        assert_eq!(view.candidates[1], "今日は晴れ");
        assert_eq!(view.recall, Some(0));

        // Act: 最後の項目を、↑ で選んで確定する
        cancelled_later.run("{up}{enter}");

        // Assert
        assert_eq!(cancelled_later.engine.view().mode, Mode::Composing);
        assert_eq!(cancelled_later.text, "日本語にほんご");
    }

    #[test]
    fn the_last_committed_input_stays_in_a_full_menu() {
        // Arrange: 項目は 2 つまで。取り消した入力の言い直しは、2 つ以上ある
        let mut simulator = simulator_from(EngineConfig {
            candidates_per_page: 2,
            ..EngineConfig::default()
        });
        simulator.run("nihongo \nkyouhahareee{esc}");

        // Act
        simulator.run("{henkan}{henkan}");

        // Assert
        let view = simulator.engine.view();
        assert_eq!(view.candidates, ["今日は晴れ", "にほんご"]);
        assert_eq!(view.recall, Some(1));
    }

    #[test]
    fn a_menu_of_one_item_shows_the_newest_input() {
        // Arrange: 項目は 1 つまで
        let config = EngineConfig {
            candidates_per_page: 1,
            ..EngineConfig::default()
        };
        let mut cancelled_later = simulator_from(config.clone());
        let mut committed_later = simulator_from(config);

        // Act
        cancelled_later.run("nihongo \nkyouhahareee{esc}{henkan}{henkan}");
        committed_later.run("kyouhahareee{esc}nihongo \n{henkan}{henkan}");

        // Assert
        assert_eq!(cancelled_later.engine.view().candidates, ["今日は晴れ"]);
        assert_eq!(cancelled_later.engine.view().recall, None);
        assert_eq!(committed_later.engine.view().candidates, ["にほんご"]);
        assert_eq!(committed_later.engine.view().recall, Some(0));
    }

    #[test]
    fn kana_while_typing_marks_a_boundary_that_words_cannot_cross() {
        // Arrange
        let mut unmarked = simulator();
        let mut marked = simulator();

        // Act
        unmarked.run("hame ");
        marked.run("ha{henkan}me ");

        // Assert
        assert_eq!(unmarked.text, "羽目");
        assert_eq!(marked.text, "は目");
        assert_eq!(marked.engine.view().segments, ["は", "目"]);
    }

    #[test]
    fn a_boundary_also_splits_the_romaji() {
        // 「かに」になる打鍵を、「かん」と「い」に分ける。
        assert_eq!(typed("kani{enter}"), "かに");
        assert_eq!(typed("kan{henkan}i{enter}"), "かんい");
        assert_eq!(typed("kan{henkan}i"), "かんい");
    }

    #[test]
    fn a_boundary_shows_the_conversion_so_far_and_the_clauses() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("ha");
        let before = simulator.engine.view().live.clone();

        // Act
        simulator.run("{henkan}");
        let output = simulator.engine.handle(Key::Char('m'), 10_000);
        let typing = simulator.engine.view().live.clone();
        let output_after = simulator.engine.handle(Key::Char('e'), 10_050);

        // Assert: 区切りが無い間は、変換の結果を出さない。
        assert!(before.is_empty());
        assert_eq!(typing, ["は", "m"]);
        assert_eq!(output.preedit, "はm");
        assert_eq!(simulator.engine.view().live, ["は", "目"]);
        assert_eq!(output_after.preedit, "はめ");
        assert_eq!(output_after.clauses, [1, 1]);
        assert_eq!(output_after.focus, None);
    }

    #[test]
    fn enter_commits_the_conversion_shown_after_a_boundary() {
        // 区切りが無ければ、かなのまま。
        assert_eq!(typed("hame{enter}"), "はめ");
        assert_eq!(typed("ha{henkan}me{enter}"), "は目");
        // 区切りが末尾にあっても、キャレットが途中にあっても、出している変換の結果が入る。
        assert_eq!(typed("ame{henkan}{enter}"), "雨");
        assert_eq!(typed("ha{henkan}me{left}{enter}"), "は目");
        // 変換から戻した時も、変換の結果を出しているので同じ。
        assert_eq!(typed("ha{henkan}me {esc}{enter}"), "は目");
        // 区切りを消したら、かなに戻る。
        assert_eq!(typed("ha{henkan}{bs}me{enter}"), "はめ");
    }

    #[test]
    fn leaving_the_input_commits_the_conversion_shown_after_a_boundary() {
        // Arrange
        let mut clicked = simulator();
        let mut shortcut = simulator();
        let mut switched = simulator();
        for simulator in [&mut clicked, &mut shortcut, &mut switched] {
            simulator.run("ha{henkan}me");
            assert!(simulator.engine.view().commits_live);
        }

        // Act: 入力先でほかの場所をクリックした、ショートカットを押した、「英数」を押した
        let committed = clicked.engine.commit_composition();
        shortcut.run("{other}");
        switched.run("{muhenkan}");

        // Assert
        assert_eq!(committed, "は目");
        assert_eq!(shortcut.committed, "は目");
        assert_eq!(switched.committed, "は目");
    }

    #[test]
    fn a_pause_alone_still_commits_the_kana() {
        // Arrange: 手が止まっただけで、「かな」は押していない
        let mut simulator = simulator();
        simulator.run("ha{wait}me");
        let view = simulator.engine.view();

        // Act
        simulator.run("{enter}");

        // Assert
        assert_eq!(view.live, ["羽目"]);
        assert!(!view.commits_live);
        assert_eq!(simulator.text, "はめ");
    }

    #[test]
    fn an_input_committed_as_shown_is_brought_back_as_kana() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouha{henkan}me{enter}");
        assert_eq!(simulator.text, "今日は目");

        // Act
        simulator.run("{henkan}{henkan}{enter}");

        // Assert
        assert_eq!(simulator.engine.view().reading, "きょうはめ");
        assert_eq!(simulator.engine.view().live, ["今日は", "目"]);
    }

    #[test]
    fn a_clicked_clause_is_typed_again_and_the_others_stay() {
        for finish in ["{enter}", "{tab}"] {
            // Arrange: 「今日は」「目」と出ている
            let mut simulator = simulator();
            simulator.run("kyouha{henkan}ame");
            assert_eq!(simulator.engine.view().live, ["今日は", "雨"]);

            // Act
            simulator.click(1);
            let started = simulator.engine.view();
            let empty = simulator.text.clone();
            simulator.run("me");
            let typing = simulator.engine.view();
            let kana = simulator.text.clone();
            simulator.run(finish);
            let finished = simulator.engine.view();

            // Assert: 打ち直しの間は、選んだ文節だけがかなになる。
            assert_eq!((started.segments, started.focus), (vec!["今日は".to_string(), String::new()], Some(1)));
            assert!(started.retyping && !started.commits_live && started.live.is_empty());
            assert_eq!(empty, "きょうは");
            assert_eq!(typing.segments, ["今日は", "め"]);
            assert_eq!(kana, "きょうはめ");
            // 決めると、確定せずにここまでの変換に戻る。もう 1 度 Enter を押すと確定する。
            assert_eq!(simulator.committed, "", "{finish}");
            assert_eq!(finished.live, ["今日は", "目"]);
            assert!(!finished.retyping);
            simulator.run("{enter}");
            assert_eq!(simulator.text, "今日は目");
        }
    }

    #[test]
    fn the_first_clause_can_be_typed_again_in_the_middle_of_the_preedit() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("ame{henkan}ha{henkan}me");
        let before = simulator.engine.view().live;

        // Act
        simulator.click(0);
        simulator.run("kyo");
        let output = simulator.engine.handle(Key::Char('u'), 100_000);
        simulator.run("{enter}");

        // Assert: キャレットは、打っている文節の末尾。
        assert_eq!(before, ["雨", "は", "目"]);
        assert_eq!(output.preedit, "きょうはめ");
        assert_eq!((output.focus, output.caret), (Some((0, 3)), Some(3)));
        assert_eq!(output.clauses, [3, 2]);
        assert_eq!(simulator.engine.view().live, ["今日", "は", "目"]);
    }

    #[test]
    fn the_only_clause_keeps_showing_its_conversion_after_it_is_typed_again() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("ame{henkan}");

        // Act
        simulator.click(0);
        simulator.run("kyou{enter}");

        // Assert
        assert_eq!(simulator.engine.view().live, ["今日"]);
        simulator.run("{enter}");
        assert_eq!(simulator.text, "今日");
    }

    #[test]
    fn leaving_a_clause_without_typing_restores_the_input() {
        for script in ["{esc}", "me{esc}", "{bs}", "m{bs}{bs}", " ", "{enter}", "{tab}"] {
            // Arrange
            let mut simulator = simulator();
            simulator.run("kyouha{henkan}ame");
            let before = simulator.engine.view();

            // Act
            simulator.click(1);
            simulator.run(script);

            // Assert
            assert_eq!(simulator.engine.view(), before, "{script}");
            assert_eq!(simulator.text, "きょうはあめ", "{script}");
        }
    }

    #[test]
    fn a_clause_can_be_split_and_edited_while_it_is_typed_again() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouha{henkan}ame");

        // Act: 区切りを付け、キャレットを戻して直す
        simulator.click(1);
        simulator.run("ha{henkan}m{left}{right}e{enter}");

        // Assert
        assert_eq!(simulator.engine.view().live, ["今日は", "は", "目"]);
    }

    #[test]
    fn space_and_leaving_the_input_use_the_clause_typed_so_far() {
        // Arrange
        let mut converted = simulator();
        let mut clicked = simulator();
        let mut shortcut = simulator();
        let mut empty = simulator();
        for simulator in [&mut converted, &mut clicked, &mut shortcut, &mut empty] {
            simulator.run("kyouha{henkan}ame");
            simulator.click(1);
        }
        for simulator in [&mut converted, &mut clicked, &mut shortcut] {
            simulator.run("me");
        }

        // Act
        converted.run(" ");
        let committed = clicked.engine.commit_composition();
        shortcut.run("{other}");
        let untouched = empty.engine.commit_composition();

        // Assert
        assert_eq!(converted.engine.view().segments, ["今日は", "目"]);
        assert_eq!(committed, "今日は目");
        assert_eq!(shortcut.committed, "今日は目");
        assert_eq!(untouched, "今日は雨");
        // かよいじメニューには、打ち直した後の全体が戻る。
        clicked.run("{henkan}{henkan}{enter}");
        assert_eq!(clicked.engine.view().reading, "きょうはめ");
    }

    #[test]
    fn a_click_on_an_outdated_or_missing_clause_does_nothing() {
        // Arrange
        let mut marked = simulator();
        let mut paused = simulator();
        marked.run("kyouha{henkan}ame");
        paused.run("ha{wait}me");
        let shown = marked.engine.view().live;
        let hint = paused.engine.view().live;

        // Act
        let composition = marked.engine.composition();
        let missing = marked.engine.retype_clause(2, (composition, &shown), 100_000);
        marked.run("ha");
        let outdated = marked.engine.retype_clause(1, (composition, &shown), 100_000);
        let only_paused = paused.engine.retype_clause(0, (paused.engine.composition(), &hint), 100_000);

        // Assert
        assert_eq!((missing, outdated, only_paused), (None, None, None));
        assert_eq!(marked.text, "きょうはあめは");
    }

    #[test]
    fn the_clauses_around_the_one_typed_again_keep_their_surfaces() {
        // Arrange: 続けて打つと、「は」は「歯」にならない
        let mut typed = simulator();
        let mut retyped = simulator();
        typed.run("ha{henkan}me");
        retyped.run("ha{henkan}wo");
        let before = retyped.engine.view().live;
        assert_ne!(before[0], typed.engine.view().live[0]);

        // Act
        retyped.click(1);
        retyped.run("me{enter}");

        // Assert
        assert_eq!(retyped.engine.view().live, [before[0].as_str(), "目"]);
    }

    #[test]
    fn a_click_from_before_the_input_was_entered_and_called_back_does_nothing() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouha{henkan}ame");
        let clicked = simulator.engine.view();
        simulator.run("{enter}{henkan}{henkan}{enter}");
        assert_eq!(simulator.engine.view().live, clicked.live);

        // Act
        let output = simulator.engine.retype_clause(1, (clicked.composition, &clicked.live), 100_000);

        // Assert
        assert_eq!(output, None);
    }

    #[test]
    fn a_click_that_arrives_after_the_input_has_moved_on_does_nothing() {
        // Arrange: 確定した後に、同じ内容がもう一度出ている
        let mut simulator = simulator();
        simulator.run("kyouha{henkan}ame");
        let clicked = simulator.engine.view();
        simulator.engine.commit_composition();
        simulator.run("kyouha{henkan}ame");
        assert_eq!(simulator.engine.view().live, clicked.live);

        // Act
        let output = simulator.engine.retype_clause(1, (clicked.composition, &clicked.live), 100_000);

        // Assert
        assert_eq!(output, None);
    }

    #[test]
    fn a_clause_is_not_typed_again_when_that_would_change_the_clauses_around_it() {
        // 大文字の後ろは英字のまま読まれている。途中を切り離すと、後ろがかなに変わる。
        let mut refused = 0;
        for index in 0.. {
            // Arrange
            let mut simulator = simulator();
            simulator.run("ha{henkan}Aあいkan");
            let State::Composing(composing) = &simulator.engine.state else {
                panic!("not composing");
            };
            let lengths: Vec<usize> = composing.live.iter().map(|clause| clause.chars).collect();
            let Some(length) = lengths.get(index) else {
                break;
            };
            let begin: usize = lengths[..index].iter().sum();
            let reading: Vec<char> = simulator.engine.view().reading.chars().collect();

            // Act
            simulator.click(index);
            let retyping = simulator.engine.view().retyping;
            if retyping {
                simulator.run("me{enter}");
            }

            // Assert
            let after: String = reading[begin + length..].iter().collect();
            let kept: String = reading[..begin].iter().collect();
            let expected = if retyping { format!("{kept}め{after}") } else { reading.iter().collect() };
            assert_eq!(simulator.engine.view().reading, expected, "{index}");
            refused += usize::from(!retyping);
        }
        assert!(refused > 0);
    }

    #[test]
    fn a_composition_is_not_restored_over_a_clause_with_nothing_typed_yet() {
        // Arrange: 文節が 1 つなので、クリックすると未確定文字列が空になる
        let mut simulator = simulator();
        simulator.run("ha");
        let taken = simulator.engine.take_composition().unwrap();
        simulator.run("ame{henkan}");
        simulator.click(0);
        assert_eq!(simulator.engine.preedit(), "");

        // Act
        let restored = simulator.engine.restore_composition(taken);

        // Assert
        assert!(restored.is_err());
        assert_eq!(simulator.engine.commit_composition(), "雨");
    }

    #[test]
    fn keystrokes_are_split_without_changing_how_they_are_read() {
        // 「きゃ」の途中、`tta` の「っ」の後ろ、「ん」の後ろで分ける。
        let cases = [
            ("kyaku", 1, 2, "き", "く"),
            ("katta", 2, 2, "かっ", "た"),
            ("kattta", 3, 4, "かっっ", ""),
            ("ttya", 2, 2, "っち", "ゃ"),
            ("kana", 0, 1, "", "な"),
            ("kan", 2, 2, "かん", ""),
        ];
        for (raw, begin, end, expected_before, expected_after) in cases {
            let (before, after) = split_keystrokes(raw, &[], &settled_units(raw), begin, end);
            assert_eq!(marked_reading(&before.raw, &before.marks), expected_before, "{raw}");
            assert_eq!(marked_reading(&after.raw, &after.marks), expected_after, "{raw}");
        }
    }

    #[test]
    fn boundaries_around_a_clause_stay_where_they_were() {
        // Arrange: 区切りが無ければ「かに」になる打鍵を分けてある
        let mut simulator = simulator();
        simulator.run("ame{henkan}ha{henkan}kan{henkan}i");

        // Act
        simulator.click(0);
        simulator.run("kyou{enter}");

        // Assert
        assert_eq!(simulator.engine.view().reading, "きょうはかんい");
        assert_eq!(simulator.engine.view().live[..2], ["今日", "は"]);
    }

    #[test]
    fn backspace_right_after_a_boundary_removes_it() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("ha{henkan}");
        assert!(!simulator.engine.view().live.is_empty());

        // Act
        simulator.run("{bs}me ");

        // Assert
        assert_eq!(simulator.text, "羽目");
    }

    #[test]
    fn a_boundary_survives_going_back_from_the_conversion() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("ha{henkan}me ");

        // Act: かなに戻して、変換し直す
        simulator.run("{esc}");
        let live = simulator.engine.view().live.clone();
        simulator.run(" ");

        // Assert
        assert_eq!(live, ["は", "目"]);
        assert_eq!(simulator.text, "は目");
    }

    #[test]
    fn deleting_the_text_before_a_boundary_drops_it() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("ha{henkan}me");

        // Act: 「め」と区切りと「は」を消して、打ち直す
        simulator.run("{bs}{bs}{bs}hame ");

        // Assert
        assert_eq!(simulator.text, "羽目");
    }

    #[test]
    fn a_pause_while_typing_is_only_a_hint() {
        // Arrange
        let mut simulator = simulator();

        // Act: 「は」の後で手が止まった
        simulator.run("ha{wait}me");
        let live = simulator.engine.view().live.clone();
        simulator.run(" ");

        // Assert: 語の途中で止まっただけなら、語はつながったまま。未確定文字列は文節に分けない。
        assert_eq!(live, ["羽目"]);
        assert_eq!(simulator.text, "羽目");
    }

    #[test]
    fn a_pause_in_the_middle_of_a_kana_is_not_a_hint() {
        // Arrange
        let mut simulator = simulator();

        // Act: 「め」の "m" の後で手が止まった
        simulator.run("ham{wait}e");

        // Assert
        assert!(simulator.engine.view().live.is_empty());
    }

    #[test]
    fn a_pause_is_not_a_hint_when_the_setting_is_off() {
        // Arrange
        let mut simulator = simulator_from(EngineConfig {
            pause_mark_ms: 0,
            ..EngineConfig::default()
        });

        // Act
        simulator.run("ha{wait}me");

        // Assert
        assert!(simulator.engine.view().live.is_empty());
    }

    #[test]
    fn kana_after_a_pause_turns_the_hint_into_a_boundary() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("ha{wait}me{bs}");

        // Act
        simulator.run("{henkan}me ");

        // Assert
        assert_eq!(simulator.text, "は目");
    }

    #[test]
    fn letters_that_are_not_romaji_are_read_as_an_english_word() {
        // Arrange
        let mut simulator = simulator();

        // Act: "google" は「ごおgぇ」になる
        simulator.run("korewogoogletotaberu");
        let kana = simulator.text.clone();
        simulator.run(" ");

        // Assert: 英単語は 1 つの文節になり、前後に空白が入る。
        assert_eq!(kana, "これをごおgぇとたべる");
        assert_eq!(simulator.text, "これを google と食べる");
        simulator.run("{right}");
        let view = simulator.engine.view();
        assert_eq!(view.candidates, [" google と", " Google と", " GOOGLE と", "ごおgぇと"]);
        simulator.run(" \n");
        assert_eq!(simulator.text, "これを Google と食べる");
    }

    #[test]
    fn an_english_word_at_either_end_has_no_space_outside() {
        assert_eq!(typed("googlewotaberu "), "google を食べる");
        assert_eq!(typed("korehagoogle "), "これは google");
        assert_eq!(typed("google "), "google");
    }

    #[test]
    fn an_english_word_inside_a_marked_clause_is_shown_while_typing() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("korewo{henkan}googleto{henkan}taberu");

        // Assert
        assert_eq!(simulator.engine.view().live, ["これを", " google と", "食べる"]);
        simulator.run(" ");
        assert_eq!(simulator.text, "これを google と食べる");
    }

    #[test]
    fn a_conversion_with_an_english_word_is_not_replaced_or_learned() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("korewogoogleto ");

        // Act
        let reading = simulator.engine.conversion_reading();
        simulator.run("\n");

        // Assert
        assert_eq!(reading, None);
        assert!(simulator.engine.learning.conversions("googleと").is_empty());
    }

    #[test]
    fn kana_while_converting_retypes_the_focused_segment() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare {right}");
        assert_eq!(simulator.engine.view().reading, "はれ");

        // Act: 「晴れ」を消して、打ち直す
        let emptied = simulator.engine.handle(Key::Henkan, 10_000);
        simulator.run("ame");
        let typing = simulator.engine.handle(Key::Tab, 20_000);
        simulator.run(" ");

        // Assert
        assert_eq!(emptied.preedit, "今日は");
        assert_eq!((emptied.focus, emptied.caret), (Some((3, 0)), Some(3)));
        assert_eq!(typing.preedit, "今日はあめ");
        assert_eq!((typing.focus, typing.caret), (Some((3, 2)), Some(5)));
        assert_eq!(typing.clauses, [3, 2]);
        assert_eq!(simulator.text, "今日は雨");
        let view = simulator.engine.view();
        assert_eq!(view.mode, Mode::Converting);
        assert_eq!(view.focus, Some(1));
        simulator.run("\n");
        assert_eq!(simulator.text, "今日は雨");
    }

    #[test]
    fn retyping_a_middle_segment_converts_it_with_the_segments_around_it() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhaamegahare {right}");
        assert_eq!(simulator.engine.view().segments, ["今日は", "雨が", "晴れ"]);

        // Act
        simulator.run("{henkan}sakega");
        let typing = simulator.engine.view();
        simulator.run(" ");

        // Assert: 打っている間も、前後の文節は表示したまま。
        assert_eq!(typing.mode, Mode::Composing);
        assert_eq!(typing.segments, ["今日は", "さけが", "晴れ"]);
        assert_eq!(typing.focus, Some(1));
        assert_eq!(simulator.engine.view().segments, ["今日は", "酒が", "晴れ"]);
        assert_eq!(simulator.engine.view().focus, Some(1));
    }

    #[test]
    fn retyping_keeps_the_candidates_chosen_before_the_segment() {
        // Arrange: 先頭の文節で「京は」を選んである
        let mut simulator = simulator();
        simulator.run("kyouhahare ");
        while simulator.engine.view().segments[0] != "京は" {
            simulator.run(" ");
        }
        simulator.run("{right}");

        // Act
        simulator.run("{henkan}ame \n");

        // Assert
        assert_eq!(simulator.text, "京は雨");
    }

    #[test]
    fn an_english_word_retyped_after_another_segment_has_a_space_before_it() {
        assert_eq!(typed("korewotaberu {right}{henkan}google \n"), "これを google");
    }

    #[test]
    fn a_long_run_of_letters_that_is_not_romaji_is_left_as_typed() {
        // Arrange: 英文をそのまま打った。英単語の切り方を調べると、打鍵を待たせる長さ
        let letters = "thequickbrownfoxjumpsoverthelazydog".repeat(3);
        let mut simulator = simulator();

        // Act
        simulator.run(&letters);
        simulator.run(" ");

        // Assert
        assert!(!simulator.text.contains(' '), "{}", simulator.text);
    }

    #[test]
    fn retyping_keeps_the_boundaries_and_english_words_after_the_segment() {
        // Arrange: 後ろに、区切りで分けた「は」「め」がある
        let mut marked = simulator();
        marked.run("kyouha{henkan}ha{henkan}me ");
        assert_eq!(marked.text, "今日はは目");
        let mut english = simulator();
        english.run("korewogoogletotaberu ");

        // Act: 先頭の文節を打ち直す
        marked.run("{henkan}kyouha ");
        english.run("{henkan}korewo ");

        // Assert
        assert_eq!(marked.text, "今日はは目");
        assert_eq!(english.text, "これを google と食べる");
        // かなに戻して変換し直しても、区切りと英単語は残る。
        marked.run("{esc} ");
        english.run("{esc} ");
        assert_eq!(marked.text, "今日はは目");
        assert_eq!(english.text, "これを google と食べる");
        english.run("\n");
        assert!(english.engine.learning.conversions("googleと").is_empty());
    }

    #[test]
    fn retyping_next_to_an_english_word_keeps_one_space_between_them() {
        // 英単語の後ろを英単語に打ち直す。空白は 1 つ。
        assert_eq!(typed("google{henkan}kore {right}{henkan}string \n"), "google string");
        // 英単語の後ろを日本語に打ち直す。英単語の後ろに空白が入る。
        assert_eq!(typed("google{henkan}string {right}{henkan}kore \n"), "google これ");
    }

    #[test]
    fn katakana_while_retyping_does_not_read_an_english_word() {
        assert_eq!(typed("korewotaberu {right}{henkan}google{kata}\n"), "これをゴオgェ");
    }

    #[test]
    fn a_pause_hint_after_a_retyped_segment_survives_going_back() {
        // Arrange: 「は」の後で手が止まった「はめ」の前を打ち直して、かなに戻る
        let mut simulator = simulator();
        simulator.run("kore{henkan}ha{wait}me {henkan}sore {esc}");

        // Act
        let State::Composing(composing) = &simulator.engine.state else {
            panic!("back to kana");
        };

        // Assert: 「それ」の後ろの区切りと、「は」の後ろの手がかり。位置は、読みを打鍵列の代わりにしたもののバイト数。
        assert_eq!(composing.raw, "それはめ");
        assert_eq!(composing.marks, [Mark { at: 6, hard: true }, Mark { at: 9, hard: false }]);
    }

    #[test]
    fn resizing_a_segment_keeps_an_english_word_spaced_and_unlearned() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("korewogoogletotaberu ");

        // Act: 先頭の文節を縮めると、後ろの文節は変換し直される
        simulator.run("{sleft}");
        let shown = simulator.text.clone();
        simulator.run("\n");

        // Assert
        assert!(shown.contains(" google と"), "{shown}");
        assert!(simulator.engine.learning.conversions("googleと").is_empty());
    }

    #[test]
    fn a_segment_resized_into_an_english_word_is_not_learned() {
        // Arrange: 「これを」を伸ばして、英単語の途中までを文節にする
        let mut simulator = simulator();
        simulator.run("korewogoogleto ");

        // Act
        simulator.run("{sright}\n");

        // Assert
        assert!(simulator.engine.learning.conversions("これをg").is_empty());
    }

    #[test]
    fn a_candidate_added_to_an_english_segment_is_not_learned() {
        // Arrange: 英単語の文節で、カタカナの候補を足して選ぶ
        let mut simulator = simulator();
        simulator.run("korewogoogleto {right}{kata}");
        assert!(simulator.text.ends_with("googleト"), "{}", simulator.text);

        // Act
        simulator.run("\n");

        // Assert
        assert!(simulator.engine.learning.conversions("googleと").is_empty());
    }

    /// 候補を選んでいる文節の、末尾に足した英単語の候補。無ければ空。
    fn offered_words(simulator: &Simulator) -> Vec<String> {
        let State::Converting(converting) = &simulator.engine.state else {
            panic!("not converting");
        };
        let surfaces = converting.segments[converting.focus].candidates.iter().map(|candidate| candidate.surface.clone());
        surfaces.skip_while(|surface| !surface.starts_with(|c: char| c.is_ascii_alphabetic())).collect()
    }

    fn offered_for(script: &str) -> Vec<String> {
        let mut simulator = simulator();
        simulator.run(script);
        offered_words(&simulator)
    }

    #[test]
    fn a_word_that_reads_as_romaji_is_offered_after_the_other_candidates() {
        // Arrange
        let mut simulator = simulator();

        // Act
        simulator.run("api ");

        // Assert
        assert_eq!(simulator.text, "アピ");
        assert_eq!(offered_words(&simulator), ["api", "Api", "API"]);
        simulator.run("{up}{enter}");
        assert_eq!(simulator.text, "API");
    }

    #[test]
    fn a_particle_after_the_word_stays_in_kana() {
        assert_eq!(offered_for("apiwo "), ["apiを", "Apiを", "APIを"]);
        assert_eq!(offered_for("apiwo{kata}"), ["apiを", "Apiを", "APIを"]);
        // かなの切れ目で分ける。「apisお」にはしない。
        assert_eq!(offered_for("apiso{kata}"), ["apiそ", "Apiそ", "APIそ"]);
        // 「おぺんい」と読まれていても、open と「に」に分ける。
        assert_eq!(offered_for("openni{kata}"), ["openに", "Openに", "OPENに"]);
    }

    #[test]
    fn the_first_candidate_does_not_change_for_words_shared_with_japanese() {
        for word in ["made", "sore", "kane", "are"] {
            let mut without = Simulator::new(Engine::new(sample_converter(), Learning::in_memory(), EngineConfig::default()));
            let mut simulator = simulator();
            for simulator in [&mut without, &mut simulator] {
                simulator.run(word);
                simulator.run(" ");
            }
            assert_eq!(simulator.text, without.text);
            assert_eq!(offered_words(&without), [""; 0]);
            assert_eq!(offered_for(&format!("{word}{{kata}}"))[0], word);
        }
    }

    #[test]
    fn a_word_that_is_not_in_the_vocabulary_is_not_offered() {
        // `me` は語彙にあるが、短すぎる。
        for script in ["neko ", "me ", "kyouhahare ", "aPI "] {
            assert_eq!(offered_for(script), [""; 0], "{script}");
        }
    }

    #[test]
    fn a_word_in_the_middle_of_a_sentence_is_offered_in_its_own_segment() {
        // Arrange: 「今日は」「あぴを」「食べる」
        let mut simulator = simulator();
        simulator.run("kyouhaapiwotaberu ");
        assert_eq!(offered_words(&simulator), [""; 0]);

        // Act / Assert
        simulator.run("{right}");
        assert_eq!(simulator.engine.view().reading, "あぴを");
        assert_eq!(offered_words(&simulator), ["apiを", "Apiを", "APIを"]);

        // 縮めると「を」は後ろの文節に移り、伸ばすと次の文節のかなも入る。英単語のほかはかなのまま。
        simulator.run("{sleft}");
        assert_eq!(offered_words(&simulator), ["api", "Api", "API"]);
        simulator.run("{sright}{sright}");
        assert_eq!(offered_words(&simulator), ["apiをた", "Apiをた", "APIをた"]);
        simulator.run("{sleft}{sleft}{sleft}");
        assert_eq!(simulator.engine.view().reading, "あ");
        assert_eq!(offered_words(&simulator), [""; 0]);
        simulator.run("{sright}{up}{enter}");
        assert_eq!(simulator.text, "今日はAPIを食べる");
    }

    #[test]
    fn a_word_after_another_english_word_or_a_mark_is_offered() {
        let mut simulator = simulator();
        simulator.run("kore{henkan}apiwo {right}");
        assert_eq!(offered_words(&simulator), ["apiを", "Apiを", "APIを"]);
        simulator.engine.reset();
        simulator.run("google{henkan}apiwo {right}");
        assert_eq!(offered_words(&simulator), ["apiを", "Apiを", "APIを"]);
    }

    #[test]
    fn a_word_is_offered_when_a_segment_is_retyped_and_in_the_segments_around_it() {
        // Arrange: 「今日は」を打ち直す
        let mut simulator = simulator();
        simulator.run("kyouhaapiwotaberu {henkan}madeha ");

        // Act / Assert
        assert_eq!(offered_words(&simulator), ["madeは", "Madeは", "MADEは"]);
        simulator.run("{right}");
        assert_eq!(offered_words(&simulator), ["apiを", "Apiを", "APIを"]);
        simulator.run("{sleft}");
        assert_eq!(offered_words(&simulator), ["api", "Api", "API"]);
    }

    #[test]
    fn a_key_sequence_cut_by_a_segment_is_replaced_by_its_kana() {
        // Arrange
        let typed = settled_units("kyaapikya");
        let raw = |begin, end| joined_raw(&units_between(&typed, begin, end));

        // Act / Assert: 「きゃあぴきゃ」。途中で切れた `kya` だけが、かなになる
        assert_eq!(raw(0, 7), "kyaapikya");
        assert_eq!(raw(2, 4), "api");
        assert_eq!(raw(1, 5), "ゃapiき");
        assert_eq!(raw(0, 1), "き");
    }

    #[test]
    fn a_word_does_not_go_across_a_mark() {
        // 区切りの後ろは、区切りごとに読んだかなのまま。「かに」にしない
        assert_eq!(offered_for("api{henkan}kan{henkan}i{kata}"), ["apiかんい", "Apiかんい", "APIかんい"]);
        assert_eq!(offered_for("a{henkan}pi{kata}"), [""; 0]);
        // 区切りの手前で英単語が終わっているので、「ん」が続いてもよい
        assert_eq!(offered_for("api{henkan}n{kata}"), ["apiん", "Apiん", "APIん"]);
        assert_eq!(offered_for("openn{henkan}i{kata}"), [""; 0]);
    }

    #[test]
    fn keys_that_do_not_read_as_kana_are_not_offered_as_a_word() {
        let mut simulator = simulator();
        simulator.run("google{kata}");
        let State::Converting(converting) = &simulator.engine.state else {
            panic!("converting");
        };
        assert!(!converting.segments[0].candidates.iter().any(|candidate| candidate.surface == "GOOGLE"));
    }

    #[test]
    fn a_word_after_the_retyped_segment_stays_offered() {
        // `kya` の途中で切れた文節を打ち直した時と、記号だけの候補で打ち直した時
        for script in ["kya{henkan}apiwo {sleft}{henkan}kore ", "kore{henkan}apiwo {henkan}migi{sym}"] {
            let mut simulator = simulator();
            simulator.run(script);
            while simulator.engine.view().reading != "あぴを" {
                let focus = simulator.engine.view().focus;
                simulator.run("{right}");
                assert_ne!(simulator.engine.view().focus, focus, "{script}");
            }
            assert_eq!(offered_words(&simulator), ["apiを", "Apiを", "APIを"], "{script}");
        }
    }

    #[test]
    fn a_chosen_word_stays_when_an_abbreviation_has_the_same_surface() {
        // Arrange
        let mut simulator = simulator();
        simulator.engine.register(crate::user_dictionary::parse("あぴ\tAPI\t短縮よみ\n").words);

        // Act: 選んだ後に、後ろの文節を区切り直す
        simulator.run("api{henkan}neko {up}{right}{sleft}");

        // Assert
        assert!(simulator.text.starts_with("API"), "{}", simulator.text);
    }

    #[test]
    fn a_chosen_word_is_not_learned() {
        // Arrange
        let mut simulator = simulator();
        let revision = simulator.engine.learning_revision();

        // Act
        simulator.run("apiwo {up}{enter}apiwo {sleft}{up}{enter}");

        // Assert: 「を」だけの文節は覚える
        assert!(simulator.engine.learning_revision() > revision);
        assert!(simulator.engine.learning.conversions("あぴを").is_empty());
        assert!(simulator.engine.learning.conversions("あぴ").is_empty());
        assert_eq!(simulator.engine.learning.phrase("あぴ"), None);
        simulator.clear();
        simulator.run("apiwo ");
        assert_eq!(simulator.text, "アピを");
    }

    #[test]
    fn a_word_is_offered_after_the_conversion_is_replaced_or_forgotten() {
        // Arrange: 言語モデルの答えで変換を置き換える
        let mut simulator = simulator();
        simulator.run("kyouhaapi ");
        assert!(simulator.engine.prefer_conversion("きょうはあぴ", "京はアピ", 10).is_some());

        // Act / Assert
        simulator.run("{right}");
        assert_eq!(offered_words(&simulator), ["api", "Api", "API"]);

        // 覚えた候補を忘れると、候補を作り直す
        simulator.run("{esc}{esc}{esc}");
        simulator.engine.reset();
        simulator.run("made {down}{enter}made ");
        assert!(simulator.engine.view().learned[0]);
        simulator.run("{forget}");
        assert_eq!(offered_words(&simulator), ["made", "Made", "MADE"]);
    }

    #[test]
    fn a_fragment_of_an_english_word_left_by_retyping_is_not_learned() {
        // Arrange: 先頭の文節を英単語の途中まで伸ばしてから、その文節を打ち直す
        let mut simulator = simulator();
        simulator.run("korewogoogleto {sright}{henkan}korewo ");
        let fragment = simulator.engine.view().segments.last().cloned().expect("segments");

        // Act
        simulator.run("\n");

        // Assert: 「oogleと」のような断片が、読みとして記録されない。
        assert!(fragment.contains("oogle"), "{fragment}");
        assert!(simulator.engine.learning.conversions("oogleと").is_empty());
    }

    #[test]
    fn escape_or_an_empty_retype_returns_to_the_conversion() {
        for keys in ["{esc}", "{bs}", " ", "a{esc}", "a{bs}{bs}"] {
            // Arrange
            let mut simulator = simulator();
            simulator.run("kyouhahare {right}{henkan}");

            // Act
            simulator.run(keys);

            // Assert
            let view = simulator.engine.view();
            assert_eq!(view.mode, Mode::Converting, "{keys}");
            assert_eq!(simulator.text, "今日は晴れ", "{keys}");
            assert_eq!(view.focus, Some(1), "{keys}");
        }
    }

    #[test]
    fn an_empty_retype_committed_from_outside_keeps_the_segment() {
        for keys in ["{muhenkan}", "{other}", "\n"] {
            // Arrange: 「晴れ」を打ち直し始めて、何も打っていない
            let mut simulator = simulator();
            simulator.run("kyouhahare {right}{henkan}");

            // Act
            simulator.run(keys);

            // Assert
            assert!(simulator.committed.starts_with("今日は晴れ"), "{keys}: {}", simulator.committed);
        }
        // 入力先が切り替わった時も同じ。
        let mut simulator = simulator();
        simulator.run("kyouha {henkan}");
        assert_eq!(simulator.engine.commit_composition(), "今日は");
    }

    #[test]
    fn backspace_after_a_pause_deletes_a_character_each_time() {
        // Arrange: 「か」の後で手が止まった
        let mut simulator = simulator();
        simulator.run("ka{wait}ki");

        // Act
        simulator.run("{bs}{bs}");

        // Assert
        assert_eq!(simulator.text, "");
    }

    #[test]
    fn the_menu_reads_a_cancelled_input_with_its_boundaries() {
        // Arrange: 区切りが無ければ「かに」になる打鍵を、「かん」「い」に分けて打って、取り消した
        let mut simulator = simulator();
        simulator.run("kan{henkan}i{esc}");

        // Act
        simulator.run("{henkan}{henkan}");

        // Assert
        assert_eq!(simulator.engine.view().candidates[0], "かんい");
    }

    #[test]
    fn enter_while_retyping_commits_what_is_shown() {
        assert_eq!(typed("kyouhahare {right}{henkan}ame\n"), "今日はあめ");
    }

    #[test]
    fn a_composition_taken_out_while_retyping_is_committed_as_shown() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare {right}{henkan}ame");

        // Act
        let text = simulator.engine.commit_composition();

        // Assert
        assert_eq!(text, "今日はあめ");
    }

    #[test]
    fn going_back_from_a_retyped_conversion_keeps_the_whole_reading() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouhahare {right}{henkan}ame ");

        // Act
        simulator.run("{esc}");

        // Assert
        assert_eq!(simulator.text, "きょうはあめ");
        simulator.run(" ");
        assert_eq!(simulator.text, "今日は雨");
    }

    /// 打鍵の列を打った後の、未確定文字列とキャレットの位置。
    fn caret_after(script: &str) -> (String, Option<usize>) {
        let mut simulator = simulator();
        simulator.run(script);
        let output = simulator.engine.output(Step::consume());
        (output.preedit, output.caret)
    }

    #[test]
    fn the_caret_moves_by_one_romaji_unit_and_stops_at_both_ends() {
        let cases = [
            ("kyouwa", "きょうわ", None),
            ("kyouwa{left}", "きょうわ", Some(3)),
            ("kyouwa{left}{left}{left}", "きょうわ", Some(0)),
            ("kyouwa{left}{left}{left}{left}", "きょうわ", Some(0)),
            ("kyouwa{home}{right}", "きょうわ", Some(2)),
            ("kyouwa{home}{right}{right}{right}{right}", "きょうわ", None),
            ("kyouwa{home}{end}", "きょうわ", None),
            ("katta{left}", "かった", Some(2)),
            ("kaigik{left}", "かいぎk", Some(3)),
            ("kyou{henkan}ha{left}", "きょうは", Some(3)),
            ("kyou{henkan}ha{left}{left}", "きょうは", Some(2)),
        ];
        for (script, shown, caret) in cases {
            assert_eq!(caret_after(script), (shown.to_string(), caret), "{script}");
        }
    }

    #[test]
    fn typing_and_deleting_in_the_middle_keep_the_kana_around_the_caret() {
        let cases = [
            // 途中に入れる。打っている途中の子音も、後ろの母音とつながらない。後ろにかなが続く n は「ん」と出て、
            // 続けて母音を打つと「な」になる。
            ("kai{left}n", "かんい", Some(2)),
            ("kai{left}na", "かない", Some(2)),
            ("kai{left}s", "かsい", Some(2)),
            ("kata{left}t", "かtた", Some(2)),
            ("kata{left}te", "かてた", Some(2)),
            ("kai{home}tta", "ったかい", Some(2)),
            // 手前の「ん」「っ」は、次に打つ字で変わらない。
            ("kanka{left}a", "かんあか", Some(3)),
            ("katta{left}ka", "かっかた", Some(3)),
            // 打っている途中の n は、まだ「ん」と決まっていない。
            ("kaka{left}na", "かなか", Some(2)),
            // 消す。
            ("kyouwakaigi{left}{left}{left}{bs}ha", "きょうはかいぎ", Some(4)),
            ("ansai{left}{bs}", "あんい", Some(2)),
            ("gakkai{left}{bs}", "がっい", Some(2)),
            ("kaki{left}n{bs}", "かき", Some(1)),
            ("kakky{left}{left}{bs}", "かky", Some(1)),
            ("kaki{home}{bs}", "かき", Some(0)),
            ("kaki{left}{bs}{bs}", "き", Some(0)),
            // 大文字より後ろは打ったままになるが、もう読んだかなは変わらない。
            ("kakiku{home}A", "Aかきく", Some(1)),
        ];
        for (script, shown, caret) in cases {
            assert_eq!(caret_after(script), (shown.to_string(), caret), "{script}");
        }
    }

    #[test]
    fn typing_in_the_middle_never_changes_the_kana_after_the_caret() {
        // どの位置で何を打っても、後ろの読みは変わらず、打った字を消せば元に戻る。
        for raw in ["kannaika", "kattanda", "konnnitiha", "kyannya", "onnanoko", "sinnyou"] {
            let count = units(raw).len();
            for left in 1..=count {
                let place = format!("{raw}{}", "{left}".repeat(left));
                let (before, caret) = caret_after(&place);
                let caret = caret.expect("the caret is in the middle");
                let tail: String = before.chars().skip(caret).collect();
                let head: String = before.chars().take(caret).collect();
                for typed in ["a", "k", "n", "ny", "nya", "tt", "-", "i", "x"] {
                    let (shown, caret) = caret_after(&format!("{place}{typed}"));
                    assert!(shown.ends_with(&tail) && shown.starts_with(&head), "{place}{typed}: {shown}");
                    let after: String = shown.chars().skip(caret.expect("still in the middle")).collect();
                    assert_eq!(after, tail, "{place}{typed}: {shown}");
                }
                assert_eq!(caret_after(&format!("{place}a{{bs}}")).0, before, "{place}");
                assert_eq!(caret_after(&format!("{place}{{henkan}}")).0, before, "{place}");
                assert_eq!(caret_after(&format!("{place}{{henkan}}{{bs}}")).0, before, "{place}");
            }
        }
    }

    #[test]
    fn a_boundary_can_be_put_in_the_middle_and_the_others_move_with_the_text() {
        // Arrange
        let mut simulator = simulator();
        simulator.run("kyouwahare{henkan}taberu{home}{right}{right}{right}{bs}");

        // Act
        simulator.run("ha{henkan}");

        // Assert
        assert_eq!(simulator.engine.view().live, ["今日は", "晴れ", "食べる"]);
        simulator.run("{bs}");
        assert_eq!(simulator.engine.view().live, ["今日は", "晴れ", "食べる"]);
        simulator.run(" ");
        assert_eq!(simulator.text, "今日は晴れ食べる");
    }

    #[test]
    fn unreadable_letters_and_pauses_around_the_caret_are_kept() {
        let cases = [
            ("qkaki{home}A", "Aqかき", Some(1)),
            ("kan{left}n", "かんん", Some(2)),
            ("kan{left}i", "かいn", Some(2)),
        ];
        for (script, shown, caret) in cases {
            assert_eq!(caret_after(script), (shown.to_string(), caret), "{script}");
        }
        // 大文字より後ろは、区切った所から読み直す。
        assert_eq!(caret_after("APIwo{left}{left}{henkan}").0, "APIを");

        // 打鍵が止まった手がかり。打鍵列の位置で比べる。
        let soft = |script: &str| {
            let mut simulator = simulator();
            simulator.run(script);
            let State::Composing(composing) = &simulator.engine.state else {
                panic!("typing kana");
            };
            let marks = composing.marks.iter().map(|mark| composing.raw[..mark.at].to_string()).collect::<Vec<_>>();
            (composing.raw.clone(), marks)
        };
        let cases = [
            ("ki{home}ha{wait}me", "hameki", vec!["ha"]),
            ("ki{home}{wait}ha", "haki", vec![]),
            ("ha{wait}{right}me", "hame", vec!["ha"]),
            ("ha{wait}meaki{left}{left}{bs}", "haaki", vec!["ha"]),
            ("ha{wait}me{home}ki", "kihame", vec!["kiha"]),
        ];
        for (script, raw, marks) in cases {
            assert_eq!(soft(script), (raw.to_string(), marks.into_iter().map(String::from).collect()), "{script}");
        }
    }

    #[test]
    fn keys_that_change_nothing_at_the_start_do_not_make_a_restored_input_a_cancelled_one() {
        // Arrange: 確定した入力をかなに戻す
        let mut simulator = simulator();
        simulator.run("kyouhahare {enter}{henkan}{henkan}{enter}");
        assert_eq!(simulator.engine.view().mode, Mode::Composing);

        // Act
        simulator.run("{home}{bs}{henkan}{esc}");

        // Assert
        assert!(simulator.engine.cancelled.is_empty());
    }

    #[test]
    fn space_and_enter_use_the_whole_input_wherever_the_caret_is() {
        for keys in ["", "{left}", "{home}"] {
            assert_eq!(typed(&format!("kyouhahare{keys} ")), "今日は晴れ");
            let mut simulator = simulator();
            simulator.run(&format!("kyouhahare{keys}{{enter}}"));
            assert_eq!((simulator.text.as_str(), simulator.engine.view().mode), ("きょうははれ", Mode::Direct));
        }
    }

    #[test]
    fn moving_the_caret_and_coming_back_changes_nothing() {
        // 打ち間違いの補正と英単語は、打鍵のままの列から読む。
        for script in ["kyouhahaer", "korehagoogle", "kan"] {
            let mut moved = simulator();
            moved.run(&format!("{script}{{home}}{{right}}{{end}}"));
            let mut still = simulator();
            still.run(script);
            for rest in ["a", " "] {
                moved.run(rest);
                still.run(rest);
                assert_eq!(moved.text, still.text, "{script}");
            }
        }
    }

    #[test]
    fn an_english_word_can_be_corrected_and_stays_readable_when_typing_before_it() {
        assert_eq!(typed("korewogoglewotaberu{home}{right}{right}{right}{right}o "), "これを google を食べる");
        assert_eq!(typed("korewogooglwotaberu{home}{right}{right}{right}{right}{right}{right}{right}e "), "これを google を食べる");
        assert_eq!(typed("koregoogle{home}{right}{right}wo "), "これを google");
        assert_eq!(typed("korewogookgle{left}{left}{bs} "), "これを google");
    }

    #[test]
    fn the_caret_works_while_a_segment_is_retyped() {
        // Arrange: 「晴れ」を打ち直す
        let mut simulator = simulator();
        simulator.run("kyouhahare {right}{henkan}hre{left}");
        let caret = |simulator: &Simulator| simulator.engine.output(Step::consume()).caret;
        assert_eq!((simulator.text.as_str(), caret(&simulator)), ("今日はhれ", Some(4)));

        // Act
        simulator.run("a");

        // Assert
        assert_eq!((simulator.text.as_str(), caret(&simulator)), ("今日ははれ", Some(4)));
        simulator.run("{bs}ha ");
        assert_eq!(simulator.text, "今日は晴れ");
    }

    #[test]
    fn home_and_end_belong_to_the_application_unless_kana_is_being_typed() {
        let mut simulator = simulator();
        assert!(!simulator.engine.handle(Key::Home, 0).consumed);
        simulator.run("kyou ");
        let output = simulator.engine.handle(Key::End, 1000);
        assert_eq!((output.consumed, output.commit.as_str()), (false, "今日"));
    }
}
