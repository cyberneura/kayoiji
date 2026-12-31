//! かな漢字変換。
//!
//! 読みの各位置から辞書を引いてラティスを作り、単語コストと連接コストの合計が最小の経路を
//! Viterbi で求める。2 位以降の候補は、文末から後ろ向きに A* 探索して取り出す。
//! 変換結果は文節に区切り、文節ごとに候補を持つ。

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use chrono::{Local, NaiveDateTime};

use crate::dates::date_candidates;
use crate::dict::Dictionary;
use crate::emoji::Emoji;
use crate::english::EnglishLexicon;
use crate::kana::{is_kana, to_katakana};
use crate::romaji::{kana_reading, RomajiTable};
use crate::typo;
use crate::learning::is_made_of;
use crate::user_dictionary::{PartOfSpeech, UserWord};

/// 文頭・文末の文脈 ID (Mozc の `BOS/EOS`)。
const BOUNDARY_ID: u16 = 0;
/// 辞書に無いかな 1 文字をそのまま通すコスト。辞書の単語が必ず優先される大きさにする。
const UNKNOWN_KANA_COST: i32 = 12000;
/// かな以外 (英数字・記号) の連続をそのまま通すコスト。
const LITERAL_RUN_COST: i32 = 3000;
/// 母音の打ちすぎを直すために、辞書で引けた語の一部を変える時の追加コスト。
const PARTIAL_WORD_EDIT_COST: i32 = 3000;
const TECHNICAL_TERMS_TSV: &str = include_str!("../data/technical-terms.tsv");
/// 技術的な文章で優先する語 (`technical-terms.tsv`) から引くコスト。同じ読みで、よく使われる順が近い語
/// (「再起」と「再帰」、「制度」と「精度」) の順を入れ替える大きさにする。大きくすると、技術の話題でない文まで変わる。
const TECHNICAL_TERM_BONUS: i32 = 1200;
/// 利用者が打鍵を止めた位置 (`Hints::soft`) をまたぐ語に足すコスト。語の途中で手が止まることもあるので、
/// 禁止はしない。
const SOFT_BOUNDARY_COST: i32 = 2500;
/// 打鍵の中の英単語として読む語の、長さの下限と上限 (文字数)。
pub(crate) const ENGLISH_WORD_CHARS: std::ops::RangeInclusive<usize> = 3..=20;
/// 英単語として読む語の、出現確率の常用対数の下限。これより珍しい綴りは、語の断片や誤りが多い。
const ENGLISH_WORD_MIN_LOG_PROBABILITY: f64 = -7.5;
/// 英単語を探す打鍵列の長さの上限 (バイト数)。英文をそのまま打ったような長い打鍵列では、分け方を調べる時間が
/// 打鍵を待たせる。
const ENGLISH_RAW_MAX: usize = 80;
/// 打鍵の 1 つの位置について試す英単語の数。
const ENGLISH_WORD_TRIES: usize = 8;
/// 取り消した入力の補正の候補として、1 つの読みから取る変換の数。
const CORRECTION_CONVERSIONS: usize = 2;
/// 最良経路からこのコスト以上離れた経路は候補にしない。
const NBEST_COST_WINDOW: i32 = 9000;
/// N-best 探索で取り出す経路の上限。長い読みで探索が終わらなくなるのを防ぐ。
const NBEST_MAX_POPS: usize = 4000;

/// 文節の候補のうち、読み全体を変換した結果から取る数。
const CONVERSION_CANDIDATES: usize = 8;
/// そのうち、記号や日付の候補より前に置く数。
const LEADING_CONVERSIONS: usize = 3;
/// 記号や日付の候補のうち、上位に置く数。残りは一覧の末尾に置く。
const LEADING_SUPPLEMENTS: usize = 6;
const WORD_CANDIDATES: usize = 60;
/// 絵文字を引くのに使う、候補の先頭からの数。読みに加えて、これらの表記 (「猫」など) でも引く。
const EMOJI_KEYWORD_CANDIDATES: usize = 5;
/// 利用者が覚えさせた語 (`Converter::learn_phrase`) のコストの上限。辞書のよく使われる語と同じ程度。
/// 語のコストは、同じ読みの辞書だけの変換に勝つ値にする (`PHRASE_MARGIN`)。その値が大きい時は、
/// 文の途中でも語が使われるように、この上限まで下げる。
///
/// ただし、辞書だけの変換が「雪が」のようにかなの付属語で終わる読みでは、上限まで下げない。
/// その読みは多くの文に現れるので、下げると「雪賀」を覚えた後の「雪が積もる」まで語に置き換わる。
const PHRASE_COST: i32 = 3000;
/// 覚えた語を、同じ読みの辞書だけの変換よりどれだけ優先するか。
const PHRASE_MARGIN: i32 = 500;
/// 同じ読みに登録した語を、登録した順に並べるためのコストの差。
const REGISTERED_STEP: i32 = 50;
/// 表記から辞書の語の並びを求める時に調べる経路の数。
const WORD_PATHS: usize = 32;
/// 絞り込みの読みで漢字を集める時に使う、読みに一致する単語の数と、読み全体を変換した結果の数。
const NARROW_WORDS: usize = 30;
const NARROW_CONVERSIONS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub surface: String,
    /// 選ばれた時に、次回も先頭に出すよう覚えてよいかどうか。日付は日ごとに変わるので覚えない。
    pub learnable: bool,
}

/// 文節。`candidates` の先頭が、文全体として最も確からしい変換。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub reading: String,
    pub candidates: Vec<Candidate>,
}

/// 変換の経路を作っている、辞書の語。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub reading: String,
    pub surface: String,
    /// 助詞や助動詞のように、前の語と同じ文節に入る語かどうか。
    pub function: bool,
}

/// 利用者が覚えさせた語。左右の文脈 ID は、語を作っている最初と最後の辞書の語から取る。
struct Phrase {
    surface: String,
    lid: u16,
    rid: u16,
    cost: i32,
}

/// 利用者が登録した語 (`user_dictionary`)。
struct Registered {
    surface: String,
    pos: PartOfSpeech,
    id: u16,
    /// 同じ読みに登録した語の中での順番。
    order: usize,
    /// 辞書だけの変換と比べて決めるので、初めて使う時に求める。数千語を取り込んだ時に、起動を待たせない。
    cost: OnceLock<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversion {
    pub surface: String,
    pub cost: i32,
}

/// 取り消された入力の、言い直しの候補 (`Converter::corrections`)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Corrected {
    pub surface: String,
    /// この表記に変換した読み。打鍵の補正を反映している。
    pub reading: String,
    pub cost: i32,
}

/// 変換の前提。利用者が付けた区切りと、読みの直前にある語。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hints {
    /// 語がまたげない位置 (読みの先頭からの文字数)。ここで文節も区切る。
    pub hard: Vec<usize>,
    /// またぐ語にコストを足す位置。語がここで切れた時は、文節も区切る。
    pub soft: Vec<usize>,
    /// 読みの直前にある語の右文脈 ID (`Converter::right_id`)。無ければ、読みは文頭から始まる。
    pub left: Option<u16>,
}

impl Hints {
    fn crosses(positions: &[usize], begin: usize, end: usize) -> usize {
        positions.iter().filter(|&&position| begin < position && position < end).count()
    }

    fn breaks_at(&self, position: usize) -> bool {
        self.hard.contains(&position) || self.soft.contains(&position)
    }

    /// `from` 文字目より後ろの読みに対する前提。直前の語は引き継がない。
    pub fn tail(&self, from: usize) -> Hints {
        let shift = |positions: &[usize]| -> Vec<usize> {
            positions.iter().filter(|&&position| position > from).map(|position| position - from).collect()
        };
        Hints {
            hard: shift(&self.hard),
            soft: shift(&self.soft),
            left: None,
        }
    }
}

/// 打鍵の中の英単語を、英字のまま読みに残したもの (`Converter::anglicize`)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anglicized {
    /// 英単語を英字のまま残した読み。
    pub reading: String,
    /// 英単語と、読みの中での始まりの位置 (文字数)。
    pub words: Vec<(usize, String)>,
    /// `words` のそれぞれの、打鍵の中での始まりの位置 (バイト数)。
    pub starts: Vec<usize>,
}

#[derive(Clone, Copy)]
enum Surface {
    Entry(u32),
    /// 読みの該当範囲をそのまま表記にする。
    Literal,
    /// 利用者が覚えさせた語。表記は読みから引く。
    Phrase,
    /// 利用者が登録した語。同じ読みの中での順番。
    Registered(usize),
}

struct Node {
    begin: usize,
    end: usize,
    lid: u16,
    rid: u16,
    cost: i32,
    surface: Surface,
    /// 文頭からこのノードまでの最小コスト (このノードのコストを含む)。
    best: i32,
}

struct Lattice<'a> {
    dictionary: &'a Dictionary,
    /// 利用者が覚えさせた語と登録した語。変換に使わない時は `None`。
    phrases: Option<&'a Phrases>,
    reading: &'a str,
    /// 各文字のバイト位置。末尾に読み全体の長さを持つ。
    offsets: Vec<usize>,
    nodes: Vec<Node>,
    ends_at: Vec<Vec<usize>>,
    hints: Hints,
}

/// 技術的な文章で優先する語の、辞書の中での番号。
fn technical_terms(dictionary: &Dictionary) -> HashSet<u32> {
    let mut terms = HashSet::new();
    for line in TECHNICAL_TERMS_TSV.lines().filter(|line| !line.starts_with('#')) {
        let Some((reading, surface)) = line.split_once('\t') else {
            continue;
        };
        if let Some(range) = dictionary.lookup(reading) {
            terms.extend(range.indices().filter(|&index| dictionary.entry(index).surface == surface));
        }
    }
    terms
}

impl<'a> Lattice<'a> {
    /// `mid_sentence` が true なら、読みが文頭だけでなく名詞の直後にも置かれうるものとして評価する。
    fn build(
        dictionary: &'a Dictionary,
        technical: &HashSet<u32>,
        phrases: Option<&'a Phrases>,
        reading: &'a str,
        mid_sentence: bool,
    ) -> Self {
        Self::build_with(dictionary, technical, phrases, reading, mid_sentence, &Hints::default())
    }

    fn build_with(
        dictionary: &'a Dictionary,
        technical: &HashSet<u32>,
        phrases: Option<&'a Phrases>,
        reading: &'a str,
        mid_sentence: bool,
        hints: &Hints,
    ) -> Self {
        let chars: Vec<char> = reading.chars().collect();
        let mut offsets: Vec<usize> = reading.char_indices().map(|(offset, _)| offset).collect();
        offsets.push(reading.len());
        let length = chars.len();
        let byte_to_char: HashMap<usize, usize> = offsets
            .iter()
            .enumerate()
            .map(|(index, &offset)| (offset, index))
            .collect();

        let mut begins_at: Vec<Vec<Node>> = (0..length).map(|_| Vec::new()).collect();
        let unknown_id = dictionary.unknown_id();
        let mut position = 0;
        while position < length {
            if !is_kana(chars[position]) {
                let run_end = (position + 1..length)
                    .find(|&index| is_kana(chars[index]) || hints.hard.contains(&index))
                    .unwrap_or(length);
                begins_at[position].push(Node {
                    begin: position,
                    end: run_end,
                    lid: unknown_id,
                    rid: unknown_id,
                    cost: LITERAL_RUN_COST + Hints::crosses(&hints.soft, position, run_end) as i32 * SOFT_BOUNDARY_COST,
                    surface: Surface::Literal,
                    best: i32::MAX,
                });
                position = run_end;
                continue;
            }
            let start_offset = offsets[position];
            dictionary.common_prefix_search(&reading[start_offset..], |matched, range| {
                let end = byte_to_char[&(start_offset + matched)];
                if Hints::crosses(&hints.hard, position, end) > 0 {
                    return;
                }
                let crossing = Hints::crosses(&hints.soft, position, end) as i32 * SOFT_BOUNDARY_COST;
                for index in range.indices() {
                    let entry = dictionary.entry(index);
                    begins_at[position].push(Node {
                        begin: position,
                        end,
                        lid: entry.lid,
                        rid: entry.rid,
                        cost: entry.cost as i32 + crossing - if technical.contains(&index) { TECHNICAL_TERM_BONUS } else { 0 },
                        surface: Surface::Entry(index),
                        best: i32::MAX,
                    });
                }
            });
            begins_at[position].push(Node {
                begin: position,
                end: position + 1,
                lid: unknown_id,
                rid: unknown_id,
                cost: UNKNOWN_KANA_COST,
                surface: Surface::Literal,
                best: i32::MAX,
            });
            if let Some(phrases) = phrases {
                // 覚えた語の読みより長い範囲は引かない。語を覚えていなければ、何も調べない。
                let limit = (position + phrases.longest).min(length);
                let kana_end = (position..limit)
                    .find(|&index| !is_kana(chars[index]))
                    .unwrap_or(limit);
                for end in position + 1..=kana_end {
                    let Some(phrase) = phrases.words.get(&reading[start_offset..offsets[end]]) else {
                        continue;
                    };
                    if Hints::crosses(&hints.hard, position, end) > 0 {
                        continue;
                    }
                    begins_at[position].push(Node {
                        begin: position,
                        end,
                        lid: phrase.lid,
                        rid: phrase.rid,
                        cost: phrase.cost + Hints::crosses(&hints.soft, position, end) as i32 * SOFT_BOUNDARY_COST,
                        surface: Surface::Phrase,
                        best: i32::MAX,
                    });
                }
                let limit = (position + phrases.registered.longest).min(length);
                let kana_end = (position..limit).find(|&index| !is_kana(chars[index])).unwrap_or(limit);
                for end in position + 1..=kana_end {
                    let matched = &reading[start_offset..offsets[end]];
                    let Some(words) = phrases.registered.words.get(matched) else {
                        continue;
                    };
                    if Hints::crosses(&hints.hard, position, end) > 0 {
                        continue;
                    }
                    let crossing = Hints::crosses(&hints.soft, position, end) as i32 * SOFT_BOUNDARY_COST;
                    for (order, word) in words.iter().enumerate() {
                        if word.pos == PartOfSpeech::Abbreviation && (position > 0 || end < length) {
                            continue;
                        }
                        begins_at[position].push(Node {
                            begin: position,
                            end,
                            lid: word.id,
                            rid: word.id,
                            cost: word.cost(dictionary, technical, matched) + crossing,
                            surface: Surface::Registered(order),
                            best: i32::MAX,
                        });
                    }
                }
            }
            position += 1;
        }

        let mut lattice = Self {
            dictionary,
            phrases,
            reading,
            offsets,
            nodes: Vec::new(),
            ends_at: (0..=length).map(|_| Vec::new()).collect(),
            hints: hints.clone(),
        };
        lattice.forward(begins_at, mid_sentence);
        lattice
    }

    /// 前向きに最小コストを求める。ある位置で終わるノードは右文脈 ID ごとに最良のものだけを、
    /// 始まるノードは左文脈 ID ごとに 1 回だけ評価する。同音異義語が多い位置でも、
    /// 連接コストを引く回数を ID の種類数の積に抑えられる。
    fn forward(&mut self, begins_at: Vec<Vec<Node>>, mid_sentence: bool) {
        for (position, starting) in begins_at.into_iter().enumerate() {
            let mut best_by_rid: HashMap<u16, i32> = HashMap::new();
            if position == 0 {
                best_by_rid.insert(self.hints.left.unwrap_or(BOUNDARY_ID), 0);
                if mid_sentence {
                    // 助詞や助動詞は文頭への連接コストが大きい。直前に名詞がある場合も候補に入れる。
                    best_by_rid.insert(self.dictionary.unknown_id(), 0);
                }
            }
            for &index in &self.ends_at[position] {
                let node = &self.nodes[index];
                let best = best_by_rid.entry(node.rid).or_insert(i32::MAX);
                *best = (*best).min(node.best);
            }
            if best_by_rid.is_empty() {
                continue;
            }
            let mut best_by_lid: HashMap<u16, i32> = HashMap::new();
            for mut node in starting {
                let reach = *best_by_lid.entry(node.lid).or_insert_with(|| {
                    best_by_rid
                        .iter()
                        .map(|(&rid, &cost)| cost + self.dictionary.connection_cost(rid, node.lid))
                        .min()
                        .expect("at least one node ends here")
                });
                node.best = reach + node.cost;
                self.ends_at[node.end].push(self.nodes.len());
                self.nodes.push(node);
            }
        }
    }

    fn length(&self) -> usize {
        self.offsets.len() - 1
    }

    fn node_reading(&self, node: &Node) -> &str {
        &self.reading[self.offsets[node.begin]..self.offsets[node.end]]
    }

    fn surface(&self, node: &Node) -> &str {
        match node.surface {
            Surface::Entry(index) => self.dictionary.entry(index).surface,
            Surface::Literal => self.node_reading(node),
            Surface::Phrase => {
                let phrases = self.phrases.expect("a phrase node exists only with phrases");
                &phrases.words[self.node_reading(node)].surface
            }
            Surface::Registered(order) => {
                let phrases = self.phrases.expect("a registered node exists only with phrases");
                &phrases.registered.words[self.node_reading(node)][order].surface
            }
        }
    }

    /// 直前の語と同じ文節に入るノードかどうか。
    fn is_function(&self, node: &Node) -> bool {
        match node.surface {
            Surface::Entry(_) => self.dictionary.is_function(node.lid),
            // 記号や英数字は、前の文節に付ける。辞書に無いかなは、独立した文節にする。
            Surface::Literal => !self.node_reading(node).chars().all(is_kana),
            Surface::Phrase | Surface::Registered(_) => false,
        }
    }

    /// 文末への連接を含めない最小コスト。文の途中までしか入力されていない場合の評価に使う。
    fn open_cost(&self) -> Option<i32> {
        self.ends_at[self.length()]
            .iter()
            .map(|&index| self.nodes[index].best)
            .min()
    }

    /// コストの小さい順に、表記が異なる経路を最大 `limit` 件返す。経路は文頭からのノードの並び。
    fn nbest(&self, limit: usize) -> Vec<(i32, Vec<usize>)> {
        struct Step {
            node: usize,
            /// このノードより後ろ (文末側) のコスト。
            tail_cost: i32,
            next: Option<usize>,
        }

        let mut steps: Vec<Step> = Vec::new();
        let mut queue: BinaryHeap<Reverse<(i32, usize)>> = BinaryHeap::new();
        for &index in &self.ends_at[self.length()] {
            let node = &self.nodes[index];
            let tail_cost = self.dictionary.connection_cost(node.rid, BOUNDARY_ID);
            queue.push(Reverse((node.best + tail_cost, steps.len())));
            steps.push(Step {
                node: index,
                tail_cost,
                next: None,
            });
        }

        let mut results: Vec<(i32, Vec<usize>)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut best_total = None;
        let mut pops = 0;
        while let Some(Reverse((total, step_index))) = queue.pop() {
            pops += 1;
            let limit_total = *best_total.get_or_insert(total) + NBEST_COST_WINDOW;
            if results.len() >= limit || pops > NBEST_MAX_POPS || total > limit_total {
                break;
            }
            let node = &self.nodes[steps[step_index].node];
            if node.begin == 0 {
                let mut path = Vec::new();
                let mut cursor = Some(step_index);
                while let Some(index) = cursor {
                    path.push(steps[index].node);
                    cursor = steps[index].next;
                }
                if seen.insert(self.path_surface(&path)) {
                    results.push((total, path));
                }
                continue;
            }
            let tail_base = steps[step_index].tail_cost + node.cost;
            for &previous_index in &self.ends_at[node.begin] {
                let previous = &self.nodes[previous_index];
                let tail_cost = tail_base + self.dictionary.connection_cost(previous.rid, node.lid);
                let estimate = previous.best + tail_cost;
                if estimate > limit_total {
                    continue;
                }
                queue.push(Reverse((estimate, steps.len())));
                steps.push(Step {
                    node: previous_index,
                    tail_cost,
                    next: Some(step_index),
                });
            }
        }
        results
    }

    fn path_surface(&self, path: &[usize]) -> String {
        path.iter().map(|&index| self.surface(&self.nodes[index])).collect()
    }

    fn unknown_kana(&self, path: &[usize]) -> usize {
        path.iter().filter(|&&index| self.nodes[index].is_unknown_kana()).count()
    }

    /// 経路を文節に区切り、文節ごとの読みと表記を返す。
    fn bunsetsu(&self, path: &[usize]) -> Vec<(String, String)> {
        let mut segments: Vec<(String, String)> = Vec::new();
        for &index in path {
            let node = &self.nodes[index];
            match segments.last_mut() {
                Some((reading, surface)) if self.is_function(node) && !self.hints.breaks_at(node.begin) => {
                    reading.push_str(self.node_reading(node));
                    surface.push_str(self.surface(node));
                }
                _ => segments.push((self.node_reading(node).to_string(), self.surface(node).to_string())),
            }
        }
        segments
    }

    fn readings_with_positions(&self, path: &[usize]) -> impl Iterator<Item = (usize, String)> {
        self.bunsetsu(path).into_iter().scan(0, |position, (reading, _)| {
            let start = *position;
            *position += reading.chars().count();
            Some((start, reading))
        })
    }
}

impl Node {
    fn is_unknown_kana(&self) -> bool {
        matches!(self.surface, Surface::Literal) && self.cost == UNKNOWN_KANA_COST
    }

    fn overlaps(&self, range: &Range<usize>) -> bool {
        self.begin < range.end && range.start < self.end
    }
}

/// 辞書だけで変換した時の最良の経路に、文頭・文末への連接を含めて勝つ、語のコスト。
fn winning_cost(dictionary: &Dictionary, technical: &HashSet<u32>, reading: &str, lid: u16, rid: u16) -> i32 {
    let lattice = Lattice::build(dictionary, technical, None, reading, false);
    let rival = lattice.nbest(1).into_iter().next();
    let ends_with_particle = rival.as_ref().is_some_and(|(_, path)| {
        path.last().is_some_and(|&index| {
            let node = &lattice.nodes[index];
            lattice.is_function(node) && lattice.surface(node) == lattice.node_reading(node)
        })
    });
    let connections = dictionary.connection_cost(BOUNDARY_ID, lid) + dictionary.connection_cost(rid, BOUNDARY_ID);
    let winning = rival
        .map_or(i32::MAX, |(cost, _)| cost)
        .saturating_sub(connections)
        .saturating_sub(PHRASE_MARGIN);
    // かな 1 文字の読みは、助詞でなくても、ほかの語の一部として多くの文に現れる。
    if ends_with_particle || reading.chars().count() == 1 {
        winning
    } else {
        winning.min(PHRASE_COST)
    }
}

impl Registered {
    fn cost(&self, dictionary: &Dictionary, technical: &HashSet<u32>, reading: &str) -> i32 {
        *self.cost.get_or_init(|| {
            winning_cost(dictionary, technical, reading, self.id, self.id) + self.order as i32 * REGISTERED_STEP
        })
    }
}

/// 利用者が覚えさせた語と登録した語。読みから引く。
#[derive(Default)]
struct Phrases {
    words: HashMap<String, Phrase>,
    /// 覚えた語の読みの長さの上限 (文字数)。ラティスの各位置で、この長さまでの読みを引く。
    /// 語を忘れても縮めない。
    longest: usize,
    registered: Arc<RegisteredWords>,
}

/// 利用者が登録した語。読みから引く。
#[derive(Default)]
struct RegisteredWords {
    words: HashMap<String, Vec<Registered>>,
    /// 読みの長さの上限 (文字数)。
    longest: usize,
}

impl Phrases {
    fn contains(&self, reading: &str) -> bool {
        self.words.contains_key(reading) || self.registered.words.contains_key(reading)
    }
}

pub struct Converter {
    dictionary: Arc<Dictionary>,
    /// 読みから記号や顔文字を引く辞書。
    symbols: Option<Arc<Dictionary>>,
    emoji: Option<Arc<Emoji>>,
    english: Option<Arc<EnglishLexicon>>,
    /// 技術的な文章で優先する語の、辞書の中での番号。
    technical: HashSet<u32>,
    phrases: Phrases,
    now: Box<dyn Fn() -> NaiveDateTime + Send + Sync>,
}

impl Converter {
    pub fn new(dictionary: Arc<Dictionary>) -> Self {
        Self {
            technical: technical_terms(&dictionary),
            dictionary,
            symbols: None,
            emoji: None,
            english: None,
            phrases: Phrases::default(),
            now: Box::new(|| Local::now().naive_local()),
        }
    }

    /// 辞書の語の並びを、1 語として変換するように覚える。文の途中に現れた時にも使う。
    /// 並びの最初か最後の語が辞書に無ければ、覚えずに `false` を返す。
    pub fn learn_phrase(&mut self, words: &[(String, String)]) -> bool {
        let (Some((first_reading, first_surface)), Some((last_reading, last_surface))) = (words.first(), words.last())
        else {
            return false;
        };
        let (Some(first), Some(last)) = (
            self.word_entry(first_reading, first_surface),
            self.word_entry(last_reading, last_surface),
        ) else {
            return false;
        };
        let (lid, rid) = (first.lid, last.rid);
        let reading: String = words.iter().map(|(reading, _)| reading.as_str()).collect();
        let surface: String = words.iter().map(|(_, surface)| surface.as_str()).collect();
        let cost = winning_cost(&self.dictionary, &self.technical, &reading, lid, rid);
        self.phrases.longest = self.phrases.longest.max(reading.chars().count());
        self.phrases.words.insert(
            reading,
            Phrase {
                surface,
                lid,
                rid,
                cost,
            },
        );
        true
    }

    /// 利用者が登録した語を差し替える。短い読みの語も、同じ読みの辞書の語と並ぶ。
    pub fn register(&mut self, words: &[UserWord]) {
        let mut registered = RegisteredWords::default();
        for word in words {
            let same = registered.words.entry(word.reading.clone()).or_default();
            same.push(Registered {
                surface: word.surface.clone(),
                pos: word.pos,
                id: self.dictionary.registered_id(word.pos),
                order: same.len(),
                cost: OnceLock::new(),
            });
            registered.longest = registered.longest.max(word.reading.chars().count());
        }
        self.phrases.registered = Arc::new(registered);
    }

    /// `is_registered` と同じ判定。変換器を変えている間も使える。
    pub fn registered_checker(&self) -> impl Fn(&str, &str) -> bool + use<> {
        let registered = Arc::clone(&self.phrases.registered);
        move |reading, surface| {
            registered.words.get(reading).is_some_and(|words| words.iter().any(|word| word.surface == surface))
        }
    }

    pub fn is_registered(&self, reading: &str, surface: &str) -> bool {
        self.registered(reading, surface).is_some()
    }

    fn registered(&self, reading: &str, surface: &str) -> Option<&Registered> {
        self.phrases.registered.words.get(reading)?.iter().find(|word| word.surface == surface)
    }

    /// 語の並びのうち、登録した語。辞書にもある語は含めない。登録を消しても、その表記は辞書から作れる。
    pub fn registered_among(&self, words: Vec<(String, String)>) -> Vec<(String, String)> {
        words
            .into_iter()
            .filter(|(reading, surface)| self.is_registered(reading, surface) && self.entry(reading, surface).is_none())
            .collect()
    }

    /// `reading` を `surface` にした表記に使った、登録した語。
    pub fn registered_words(&self, reading: &str, surface: &str) -> Vec<(String, String)> {
        if self.registered_in(reading).is_empty() {
            return Vec::new();
        }
        let words = match self.words(reading, surface) {
            Some(words) => words.into_iter().map(|word| (word.reading, word.surface)).collect(),
            // 同じ読みに多くの語を登録すると、並びを探す数 (`WORD_PATHS`) に入らないことがある。
            None => {
                let registered = self.registered_in(reading).into_iter();
                let used = registered.filter(|&(at, word, written)| at == 0 && is_made_of((word, written), reading, surface));
                used.map(|(_, word, written)| (word.to_string(), written.to_string())).collect()
            }
        };
        self.registered_among(words)
    }

    /// 登録した短縮よみで、辞書には無い表記かどうか。
    pub fn is_abbreviation(&self, reading: &str, surface: &str) -> bool {
        self.registered(reading, surface).is_some_and(|word| word.pos == PartOfSpeech::Abbreviation)
            && self.entry(reading, surface).is_none()
    }

    /// 登録した語のうち、`reading` のどこかに読みが現れるものの、現れる位置 (文字数) と読みと表記。
    pub fn registered_in<'a>(&'a self, reading: &'a str) -> Vec<(usize, &'a str, &'a str)> {
        let offsets: Vec<usize> = reading.char_indices().map(|(offset, _)| offset).chain([reading.len()]).collect();
        let mut found = Vec::new();
        for begin in 0..offsets.len() {
            let limit = (begin + self.phrases.registered.longest).min(offsets.len() - 1);
            for end in begin + 1..=limit {
                let matched = &reading[offsets[begin]..offsets[end]];
                if let Some(words) = self.phrases.registered.words.get(matched) {
                    found.extend(words.iter().map(|word| (begin, matched, word.surface.as_str())));
                }
            }
        }
        found
    }

    pub fn forget_phrase(&mut self, reading: &str) {
        self.phrases.words.remove(reading);
    }

    #[cfg(test)]
    pub fn phrase_surface_for_test(&self, reading: &str) -> Option<&str> {
        self.phrases.words.get(reading).map(|phrase| phrase.surface.as_str())
    }

    /// 覚えた語をすべて忘れる。学習の記録から覚えさせ直す前に呼ぶ。
    pub fn forget_phrases(&mut self) {
        self.phrases.words.clear();
    }

    /// `reading` を `surface` に変換する経路を、辞書の語の並びで返す。
    /// 辞書の語だけで作れない表記 (ひらがなのまま、カタカナ、記号、日付) には `None` を返す。
    /// 辞書に無い読みの漢字だけの表記は、同じ読みの漢字の語の文脈 ID を借りた 1 語にする (`borrowed_entry`)。
    pub fn words(&self, reading: &str, surface: &str) -> Option<Vec<Word>> {
        if let Some(entry) = self.entry(reading, surface) {
            return Some(vec![Word {
                reading: reading.to_string(),
                surface: surface.to_string(),
                function: self.dictionary.is_function(entry.lid),
            }]);
        }
        // 登録した語を使わない並びを先に探す。使う並びは、登録した語を含む表記のためだけに調べる。
        // 覚えた語は使わない。覚えた語は辞書の語に分けられないので、同じ表記の並びを隠す。
        let registered = Phrases {
            registered: Arc::clone(&self.phrases.registered),
            ..Phrases::default()
        };
        let search = |phrases| {
            let lattice = Lattice::build(&self.dictionary, &self.technical, phrases, reading, false);
            let path = lattice
                .nbest(WORD_PATHS)
                .into_iter()
                .find(|(_, path)| lattice.path_surface(path) == surface)?
                .1;
            Some((lattice, path))
        };
        let uses_registered = !self.registered_in(reading).is_empty();
        let Some((lattice, path)) =
            search(None).or_else(|| uses_registered.then(|| search(Some(&registered))).flatten())
        else {
            let entry = self.borrowed_entry(reading, surface)?;
            return Some(vec![Word {
                reading: reading.to_string(),
                surface: surface.to_string(),
                function: self.dictionary.is_function(entry.lid),
            }]);
        };
        path.iter()
            .map(|&index| {
                let node = &lattice.nodes[index];
                matches!(node.surface, Surface::Entry(_) | Surface::Registered(_)).then(|| Word {
                    reading: lattice.node_reading(node).to_string(),
                    surface: lattice.surface(node).to_string(),
                    function: lattice.is_function(node),
                })
            })
            .collect()
    }

    /// 読みと表記が一致する辞書の語のうち、コストが最小のもの。
    fn entry(&self, reading: &str, surface: &str) -> Option<crate::dict::Entry<'_>> {
        let range = self.dictionary.lookup(reading)?;
        self.dictionary
            .entries(range)
            .filter(|entry| entry.surface == surface)
            .min_by_key(|entry| entry.cost)
    }

    /// 登録した語を、辞書の語の形で返す。
    fn registered_entry(&self, reading: &str, surface: &str) -> Option<crate::dict::Entry<'_>> {
        let word = self.registered(reading, surface)?;
        Some(crate::dict::Entry {
            lid: word.id,
            rid: word.id,
            cost: 0,
            surface: &word.surface,
        })
    }

    fn word_entry(&self, reading: &str, surface: &str) -> Option<crate::dict::Entry<'_>> {
        self.entry(reading, surface)
            .or_else(|| self.registered_entry(reading, surface))
            .or_else(|| self.borrowed_entry(reading, surface))
    }

    /// 辞書に無い読みで選ばれた漢字の表記 (絞り込みで「し」に選んだ「指」) に、同じ読みの漢字の語のうち
    /// コストが最小のものを、文脈 ID の代わりとして返す。この表記を含む範囲も、語として覚えられるようにする。
    fn borrowed_entry(&self, reading: &str, surface: &str) -> Option<crate::dict::Entry<'_>> {
        if !surface.chars().all(is_kanji) {
            return None;
        }
        let range = self.dictionary.lookup(reading)?;
        self.dictionary
            .entries(range)
            .filter(|entry| entry.surface.chars().all(is_kanji) && !self.dictionary.is_function(entry.lid))
            .min_by_key(|entry| entry.cost)
    }

    /// 候補を、絞り込みの読み `query` に使われる漢字を含むものに絞る。並びは元のまま。
    /// 漢字は、`query` に一致する単語と、`query` 全体を変換した結果から集める。集めた漢字のうち、
    /// 候補の表記に無いものは、1 文字の候補として後ろに足す。辞書に無い読みの漢字も選べるようにするため。
    pub fn narrow(&self, candidates: &[Candidate], query: &str) -> Vec<Candidate> {
        if query.is_empty() {
            return candidates.to_vec();
        }
        let mut words: Vec<(i16, String)> = self
            .dictionary
            .lookup(query)
            .map(|range| {
                self.dictionary
                    .entries(range)
                    .map(|entry| (entry.cost, entry.surface.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        words.sort_by_key(|(cost, _)| *cost);
        let surfaces = words
            .into_iter()
            .take(NARROW_WORDS)
            .map(|(_, surface)| surface)
            .chain(
                self.convert(query, NARROW_CONVERSIONS)
                    .into_iter()
                    .map(|conversion| conversion.surface),
            );
        let mut kanji: Vec<char> = Vec::new();
        for c in surfaces.flat_map(|surface| surface.chars().collect::<Vec<_>>()) {
            if is_kanji(c) && !kanji.contains(&c) {
                kanji.push(c);
            }
        }
        let mut narrowed: Vec<Candidate> = candidates
            .iter()
            .filter(|candidate| candidate.surface.chars().any(|c| kanji.contains(&c)))
            .cloned()
            .collect();
        for c in kanji {
            let surface = c.to_string();
            if !candidates.iter().any(|candidate| candidate.surface == surface) {
                narrowed.push(Candidate {
                    surface,
                    learnable: true,
                });
            }
        }
        narrowed
    }

    pub fn with_symbols(mut self, symbols: Arc<Dictionary>) -> Self {
        self.symbols = Some(symbols);
        self
    }

    pub fn with_emoji(mut self, emoji: Arc<Emoji>) -> Self {
        self.emoji = Some(emoji);
        self
    }

    /// 打鍵の中の英単語を見分けるための語彙を渡す。
    pub fn with_english(mut self, english: Arc<EnglishLexicon>) -> Self {
        self.english = Some(english);
        self
    }

    pub fn emoji(&self) -> Option<&Arc<Emoji>> {
        self.emoji.as_ref()
    }

    /// 日付と時刻の候補の基準になる日時を差し替える。
    pub fn with_now(mut self, now: impl Fn() -> NaiveDateTime + Send + Sync + 'static) -> Self {
        self.now = Box::new(now);
        self
    }

    /// 読み全体を変換した結果を、コストの小さい順に返す。
    pub fn convert(&self, reading: &str, limit: usize) -> Vec<Conversion> {
        self.convert_with(reading, limit, &Hints::default())
    }

    /// 区切りと直前の語を前提にした `convert`。
    pub fn convert_with(&self, reading: &str, limit: usize, hints: &Hints) -> Vec<Conversion> {
        if reading.is_empty() {
            return Vec::new();
        }
        let lattice = Lattice::build_with(&self.dictionary, &self.technical, Some(&self.phrases), reading, false, hints);
        lattice
            .nbest(limit)
            .into_iter()
            .map(|(cost, path)| Conversion {
                surface: lattice.path_surface(&path),
                cost,
            })
            .collect()
    }

    /// 読みを日本語として解釈した時の最小コスト。値が小さいほど日本語らしい。
    /// 文末への連接は含めない。
    pub fn open_cost(&self, reading: &str) -> Option<i32> {
        if reading.is_empty() {
            return None;
        }
        Lattice::build(&self.dictionary, &self.technical, None, reading, false).open_cost()
    }

    /// 読みが文の途中 (名詞の直後) にも置かれうるものとして求めた `open_cost`。
    /// 文頭に来にくい助詞も、文の途中であれば普通に現れる。
    pub fn flow_cost(&self, reading: &str) -> Option<i32> {
        if reading.is_empty() {
            return None;
        }
        Lattice::build(&self.dictionary, &self.technical, None, reading, true).open_cost()
    }

    /// 元の読みより、打鍵を直すコストを足しても辞書で自然に読める時だけ補正する。
    pub(crate) fn correct_reading(&self, raw: &str, original: String, is_chosen: impl Fn(&str) -> bool) -> String {
        let alternatives = typo::alternatives(raw, &original);
        if alternatives.is_empty() || is_chosen(&original) {
            return original;
        }
        let known = self.dictionary.lookup(&original).is_some() || self.phrases.contains(&original);
        if known && alternatives.iter().all(|alternative| !alternative.vowel_edits.is_empty()) {
            return original;
        }
        let original_lattice = Lattice::build(&self.dictionary, &self.technical, Some(&self.phrases), &original, false);
        let Some((mut best_cost, path)) = original_lattice.nbest(1).pop() else {
            return original;
        };
        let protected: Vec<_> = original_lattice.readings_with_positions(&path)
            .filter(|(_, reading)| is_chosen(reading)).collect();
        let original_unknown = original_lattice.unknown_kana(&path);
        let mut best = None;
        'alternatives: for alternative in &alternatives {
            let mut correction_cost = alternative.cost;
            for edit in &alternative.vowel_edits {
                if known {
                    continue 'alternatives;
                }
                let nodes = || path.iter().map(|&index| &original_lattice.nodes[index]);
                // 「ない」の `ai` など、違う母音が 2 つ続くのは普通。読みが辞書に無い所だけを直す。
                if edit.mixed_pair && !edit.ranges.iter().any(|range| {
                    nodes().any(|node| node.is_unknown_kana() && node.overlaps(range))
                }) {
                    continue 'alternatives;
                }
                let cuts_word = edit.ranges.iter().all(|range| nodes().any(|node| {
                    !matches!(node.surface, Surface::Literal) && node.overlaps(range)
                        && (node.begin < range.start || range.end < node.end)
                }));
                if cuts_word {
                    // 「鳥いる」の「い」のように、普通の母音 2 つなら、辞書で引けた語を分断しない。
                    if edit.run_length == 2 {
                        continue 'alternatives;
                    }
                    if self.dictionary.lookup(&alternative.reading).is_none() {
                        correction_cost += PARTIAL_WORD_EDIT_COST;
                    }
                }
            }
            let lattice = Lattice::build(&self.dictionary, &self.technical, Some(&self.phrases), &alternative.reading, false);
            let Some((cost, path)) = lattice.nbest(1).pop() else {
                continue;
            };
            let cost = cost + correction_cost;
            if cost >= best_cost || lattice.unknown_kana(&path) > original_unknown {
                continue;
            }
            if !alternative.joins.iter().all(|&join| path.iter().any(|&index| {
                let node = &lattice.nodes[index];
                !matches!(node.surface, Surface::Literal) && node.begin < join && join < node.end
            })) {
                continue;
            }
            if !protected.is_empty() {
                let positions: Vec<_> = lattice.readings_with_positions(&path).collect();
                let shift = alternative.reading.chars().count() as isize - original.chars().count() as isize;
                // 同じ読みが他の位置にあっても、選ばれた文節を残したことにはならない。
                let keeps_choices = typo::changed_ranges(&original, &alternative.reading).iter().any(|edited| {
                    protected.iter().all(|(start, reading)| {
                        let position = if start + reading.chars().count() <= edited.start {
                            Some(*start)
                        } else if *start >= edited.end {
                            start.checked_add_signed(shift)
                        } else {
                            None
                        };
                        positions.iter().any(|(start, candidate)| Some(*start) == position && candidate == reading)
                    })
                });
                let keeps_choices = keeps_choices || typo::deletion_alignments(&original, &alternative.reading)
                    .any(|alignment| protected.iter().all(|(start, reading)| {
                        let length = reading.chars().count();
                        positions.iter().any(|(position, candidate)| {
                            candidate == reading && alignment[*position..position + length].iter().copied()
                                .eq(*start..start + length)
                        })
                    }));
                if !keeps_choices {
                    continue;
                }
            }
            best_cost = cost;
            best = Some(&alternative.reading);
        }
        best.cloned().unwrap_or(original)
    }

    /// `reading` を `surface` と変換した時の、最後の語の右文脈 ID。その後ろに続く読みを変換する時の
    /// 前提 (`Hints::left`) にする。辞書の語で作れない表記には `None`。
    pub fn right_id(&self, reading: &str, surface: &str) -> Option<u16> {
        let last = self.words(reading, surface)?.pop()?;
        self.word_entry(&last.reading, &last.surface).map(|entry| entry.rid)
    }

    /// 打鍵 `raw` の中の、ローマ字として読めない所を英単語として読む。「ごおgぇで」になる `googlede` を
    /// 「google」と「で」に分ける。英単語が無いか、英単語にしても変換が良くならなければ `None`。
    ///
    /// 英単語の候補は、読めない英字を含む語彙の語。前後がかなとして読める分け方のうち、変換のコストが
    /// 最小のものを選ぶ。`googled` と「え」に分けるより、`google` と「で」の方が日本語として自然になる。
    pub fn anglicize(&self, raw: &str) -> Option<Anglicized> {
        if raw.len() > ENGLISH_RAW_MAX {
            return None;
        }
        self.anglicize_rest(raw, &mut HashMap::new())
    }

    /// `raw` の中で、`at` (バイト数) をまたぐ英単語があるかどうか。
    pub fn has_english_across(&self, raw: &str, at: usize) -> bool {
        let Some(anglicized) = self.anglicize(raw) else {
            return false;
        };
        anglicized.words.iter().any(|(_, word)| {
            raw.match_indices(word.as_str()).any(|(start, word)| start < at && at < start + word.len())
        })
    }

    /// 打鍵の中の英単語として読む語なら、その出現確率の常用対数。短すぎる語と、珍しい綴りは読まない。
    fn english_word(&self, word: &str) -> Option<f64> {
        if !ENGLISH_WORD_CHARS.contains(&word.len()) {
            return None;
        }
        let probability = self.english.as_ref()?.word_log_probability(word)?;
        (probability >= ENGLISH_WORD_MIN_LOG_PROBABILITY).then_some(probability)
    }

    pub fn is_english_word(&self, word: &str) -> bool {
        self.english_word(word).is_some()
    }

    /// `raw` が英単語で始まるかどうか。
    pub fn starts_with_english(&self, raw: &str) -> bool {
        self.anglicize(raw).is_some_and(|anglicized| anglicized.words.iter().any(|&(position, _)| position == 0))
    }

    /// `anglicize` の本体。`raw` は元の打鍵列の後ろの部分で、`known` は、後ろの部分の長さごとの結果。
    /// 英単語の切り方を変えても、同じ後ろの部分が何度も現れるので、1 度だけ調べる。
    fn anglicize_rest(&self, raw: &str, known: &mut HashMap<usize, Option<Anglicized>>) -> Option<Anglicized> {
        if let Some(found) = known.get(&raw.len()) {
            return found.clone();
        }
        let found = self.anglicize_uncached(raw, known);
        known.insert(raw.len(), found.clone());
        found
    }

    fn anglicize_uncached(&self, raw: &str, known: &mut HashMap<usize, Option<Anglicized>>) -> Option<Anglicized> {
        self.english.as_ref()?;
        let segments = RomajiTable::global().parse(raw).finalize();
        let mut offset = 0;
        let mut starts = Vec::new();
        let mut stray = None;
        for segment in &segments {
            if !segment.converted && segment.raw.bytes().all(|b| b.is_ascii_lowercase()) {
                stray = Some(offset);
                break;
            }
            // 大文字や記号より後ろは、打ったままの文字として扱われている。かなは、もう読みになっている
            // (文節を打ち直した変換から戻った打鍵列)。
            if !segment.converted && !segment.raw.chars().all(is_kana) {
                return None;
            }
            starts.push(offset);
            offset += segment.raw.len();
        }
        let stray = stray?;
        starts.push(stray);
        let cost = |reading: &str, hard: Vec<usize>| -> Option<i32> {
            let hints = Hints { hard, ..Hints::default() };
            let lattice = Lattice::build_with(&self.dictionary, &self.technical, Some(&self.phrases), reading, false, &hints);
            lattice.nbest(1).pop().map(|(cost, _)| cost)
        };
        let mut words: Vec<(f64, usize, usize)> = Vec::new();
        for &start in &starts {
            for end in stray + 1..=raw.len().min(start + ENGLISH_WORD_CHARS.end()) {
                if !raw.is_char_boundary(end) {
                    continue;
                }
                if let Some(probability) = self.english_word(&raw[start..end]) {
                    words.push((probability, start, end));
                }
            }
        }
        words.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut best: Option<(i32, Anglicized)> = None;
        for &(_, start, end) in words.iter().take(ENGLISH_WORD_TRIES) {
            let head = kana_reading(&raw[..start]);
            let word = &raw[start..end];
            let at = head.chars().count();
            // 残りにも英単語があれば、同じように読む。
            let rest = self.anglicize_rest(&raw[end..], known);
            let (tail, tail_words, tail_starts) = match rest {
                Some(rest) => (rest.reading, rest.words, rest.starts),
                None => (kana_reading(&raw[end..]), Vec::new(), Vec::new()),
            };
            let shift = at + word.len();
            let mut words = vec![(at, word.to_string())];
            words.extend(tail_words.into_iter().map(|(position, word)| (position + shift, word)));
            let starts = std::iter::once(start).chain(tail_starts.into_iter().map(|start| start + end)).collect();
            // 残りに読めない英字が残る分け方は使わない。
            let known: usize = words.iter().map(|(_, word)| word.len()).sum();
            let reading = format!("{head}{word}{tail}");
            if reading.chars().filter(char::is_ascii_alphabetic).count() != known {
                continue;
            }
            let hard = words.iter().map(|(position, _)| *position).filter(|&position| position > 0).collect();
            let Some(cost) = cost(&reading, hard) else {
                continue;
            };
            if best.as_ref().is_none_or(|(best, _)| cost < *best) {
                best = Some((cost, Anglicized { reading, words, starts }));
            }
        }
        let (anglicized_cost, anglicized) = best?;
        let original = cost(&kana_reading(raw), Vec::new()).unwrap_or(i32::MAX);
        (anglicized_cost < original).then_some(anglicized)
    }

    /// 取り消された入力の、言い直しの候補。打鍵の補正 (母音の打ちすぎ、余分な促音や英字) を、変換の時よりも
    /// 広く試す。変換の時は元の読みより確かに良い時しか補正しないが、ここでは利用者が元の変換を捨てている。
    /// コストの小さい順。`rejected` (利用者が見て捨てた変換) は返さない。
    pub fn corrections(&self, raw: &str, rejected: &[String], limit: usize) -> Vec<Corrected> {
        let original = kana_reading(raw);
        let mut found: Vec<Corrected> = Vec::new();
        let mut readings = vec![(original.clone(), 0)];
        readings.extend(typo::alternatives(raw, &original).into_iter().map(|alternative| (alternative.reading, alternative.cost)));
        for (reading, correction_cost) in readings {
            for conversion in self.convert(&reading, CORRECTION_CONVERSIONS) {
                let cost = conversion.cost + correction_cost;
                if rejected.contains(&conversion.surface) {
                    continue;
                }
                match found.iter_mut().find(|known| known.surface == conversion.surface) {
                    Some(known) if cost < known.cost => {
                        known.cost = cost;
                        known.reading.clone_from(&reading);
                    }
                    Some(_) => {}
                    None => found.push(Corrected {
                        surface: conversion.surface,
                        reading: reading.clone(),
                        cost,
                    }),
                }
            }
        }
        found.sort_by_key(|conversion| conversion.cost);
        found.truncate(limit);
        found
    }

    /// 読みを変換して、文節に区切る。
    pub fn segments(&self, reading: &str) -> Vec<Segment> {
        self.segments_with(reading, &Hints::default())
    }

    /// 読みを変換した結果の、文節ごとの読みと表記。候補は作らない。入力中の表示に使う。
    pub fn clauses_with(&self, reading: &str, hints: &Hints) -> Vec<(String, String)> {
        if reading.is_empty() {
            return Vec::new();
        }
        let lattice = Lattice::build_with(&self.dictionary, &self.technical, Some(&self.phrases), reading, false, hints);
        match lattice.nbest(1).into_iter().next() {
            Some((_, path)) => lattice.bunsetsu(&path),
            None => vec![(reading.to_string(), reading.to_string())],
        }
    }

    /// 区切りと直前の語を前提にした `segments`。
    pub fn segments_with(&self, reading: &str, hints: &Hints) -> Vec<Segment> {
        if reading.is_empty() {
            return Vec::new();
        }
        let lattice = Lattice::build_with(&self.dictionary, &self.technical, Some(&self.phrases), reading, false, hints);
        let Some((_, path)) = lattice.nbest(1).into_iter().next() else {
            return vec![self.segment(reading, None)];
        };
        lattice
            .bunsetsu(&path)
            .into_iter()
            .map(|(reading, surface)| self.segment(&reading, Some(&surface)))
            .collect()
    }

    /// 読み全体の変換を `surface` にした時の文節。`surface` は `convert` が返した表記で、
    /// 変換の上位 `limit` 件に無ければ `None`。
    pub fn segments_of(&self, reading: &str, surface: &str, limit: usize, hints: &Hints) -> Option<Vec<Segment>> {
        if reading.is_empty() {
            return None;
        }
        let lattice = Lattice::build_with(&self.dictionary, &self.technical, Some(&self.phrases), reading, false, hints);
        let (_, path) = lattice
            .nbest(limit)
            .into_iter()
            .find(|(_, path)| lattice.path_surface(path) == surface)?;
        Some(
            lattice
                .bunsetsu(&path)
                .into_iter()
                .map(|(reading, surface)| self.segment(&reading, Some(&surface)))
                .collect(),
        )
    }

    /// 1 つの文節の候補を作る。`preferred` は、文全体の変換でこの文節に当たった表記。
    ///
    /// 並びは、`preferred`、読みを変換した上位の結果、記号や日付の上位、変換の残り、
    /// 読みに一致する単語、ひらがな、カタカナ、絵文字、記号の残りの順。
    pub fn segment(&self, reading: &str, preferred: Option<&str>) -> Segment {
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut push = |candidates: &mut Vec<Candidate>, surface: String, learnable: bool| {
            // 短縮よみは、読み全体の時だけ先頭に出す。覚えると、文の途中の文節でも先頭に出る。
            let registered = self.registered(reading, &surface);
            let abbreviation = registered.is_some_and(|word| word.pos == PartOfSpeech::Abbreviation);
            let learnable = learnable && !abbreviation;
            if seen.insert(surface.clone()) {
                candidates.push(Candidate { surface, learnable });
            }
        };

        if let Some(surface) = preferred {
            push(&mut candidates, surface.to_string(), true);
        }
        let conversions = self.convert(reading, CONVERSION_CANDIDATES);
        let supplements = self.supplements(reading);
        let leading_supplements = supplements.len().min(LEADING_SUPPLEMENTS);

        for conversion in conversions.iter().take(LEADING_CONVERSIONS) {
            push(&mut candidates, conversion.surface.clone(), true);
        }
        for candidate in &supplements[..leading_supplements] {
            push(&mut candidates, candidate.surface.clone(), candidate.learnable);
        }
        for conversion in conversions.iter().skip(LEADING_CONVERSIONS) {
            push(&mut candidates, conversion.surface.clone(), true);
        }
        // 読みを変換した上位に入らなかった、登録した語。
        for word in self.phrases.registered.words.get(reading).into_iter().flatten() {
            push(&mut candidates, word.surface.clone(), true);
        }
        if let Some(range) = self.dictionary.lookup(reading) {
            for entry in self.dictionary.entries(range).take(WORD_CANDIDATES) {
                push(&mut candidates, entry.surface.to_string(), true);
            }
        }
        push(&mut candidates, reading.to_string(), true);
        push(&mut candidates, to_katakana(reading), true);
        for text in self.emoji_for(reading, &candidates) {
            push(&mut candidates, text, true);
        }
        for candidate in &supplements[leading_supplements..] {
            push(&mut candidates, candidate.surface.clone(), candidate.learnable);
        }
        Segment {
            reading: reading.to_string(),
            candidates,
        }
    }

    /// 読みと、候補の上位の表記をキーワードにした絵文字。
    fn emoji_for(&self, reading: &str, candidates: &[Candidate]) -> Vec<String> {
        let Some(emoji) = &self.emoji else {
            return Vec::new();
        };
        std::iter::once(reading)
            .chain(candidates.iter().take(EMOJI_KEYWORD_CANDIDATES).map(|candidate| candidate.surface.as_str()))
            .flat_map(|keyword| emoji.lookup(keyword))
            .map(|text| text.to_string())
            .collect()
    }

    /// 1 つの文節の候補のうち、記号・絵文字・顔文字だけ。並びは `segment` と同じ。
    ///
    /// 覚えない候補にする。覚えると、記号を 1 度選んだだけで、その読みのふだんの変換の先頭が記号になる。
    pub fn symbols(&self, reading: &str) -> Vec<Candidate> {
        let candidates = self.segment(reading, None).candidates;
        // 顔文字や丸付き数字は文字や数字を含むので、表記だけでは見分けられない。
        let mut known: HashSet<String> = self.emoji_for(reading, &candidates).into_iter().collect();
        known.extend(circled_number(reading).map(String::from));
        if let Some(symbols) = &self.symbols {
            if let Some(range) = symbols.lookup(reading) {
                known.extend(symbols.entries(range).map(|entry| entry.surface.to_string()));
            }
        }
        // 記号の辞書の表記は、漢字を含んでも残す (顔文字の「艸」、「々」)。
        let symbolic = |surface: &str| !surface.chars().any(|c| is_kanji(c) || c.is_alphanumeric());
        candidates
            .into_iter()
            .filter(|candidate| known.contains(&candidate.surface) || symbolic(&candidate.surface))
            .map(|candidate| Candidate {
                learnable: false,
                ..candidate
            })
            .collect()
    }

    /// かな漢字変換では出ない候補。日付・時刻、丸付き数字と、読みに一致する記号・顔文字。
    fn supplements(&self, reading: &str) -> Vec<Candidate> {
        let mut candidates: Vec<Candidate> = date_candidates(reading, (self.now)())
            .into_iter()
            .map(|surface| Candidate {
                surface,
                learnable: false,
            })
            .collect();
        if let Some(number) = circled_number(reading) {
            candidates.push(Candidate {
                surface: number.to_string(),
                learnable: true,
            });
        }
        if let Some(symbols) = &self.symbols {
            if let Some(range) = symbols.lookup(reading) {
                candidates.extend(symbols.entries(range).map(|entry| Candidate {
                    surface: entry.surface.to_string(),
                    learnable: true,
                }));
            }
        }
        candidates
    }
}

fn circled_number(reading: &str) -> Option<char> {
    const CIRCLED_NUMBERS: &str = "⓪①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳㉑㉒㉓㉔㉕㉖㉗㉘㉙㉚㉛㉜㉝㉞㉟㊱㊲㊳㊴㊵㊶㊷㊸㊹㊺㊻㊼㊽㊾㊿";
    let number = match reading.as_bytes() {
        [digit @ b'0'..=b'9'] => digit - b'0',
        [tens @ b'1'..=b'5', ones @ b'0'..=b'9'] => (tens - b'0') * 10 + (ones - b'0'),
        _ => return None,
    };
    CIRCLED_NUMBERS.chars().nth(usize::from(number))
}

pub fn is_kanji(c: char) -> bool {
    matches!(c, '々' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::dict::DictionaryBuilder;

    /// テスト用の小さな辞書。文脈 ID は 0: 文頭・文末、1: 名詞、2: 助詞、3: 動詞、4: 助動詞。
    pub(crate) fn sample_dictionary() -> Arc<Dictionary> {
        const IDS: usize = 5;
        let mut connections = vec![0i16; IDS * IDS];
        let mut set = |rid: usize, lid: usize, cost: i16| connections[rid * IDS + lid] = cost;
        // 助詞は文頭に来にくく、名詞の後に来やすい。
        set(0, 2, 4000);
        set(1, 2, -500);
        set(1, 1, 1500);
        set(2, 2, 3000);
        set(2, 3, -300);
        set(0, 4, 4000);
        let mut builder = DictionaryBuilder::new(IDS, connections, 1);
        builder.mark_function(2);
        builder.mark_function(4);
        for (reading, lid, rid, cost, surface) in [
            ("きょう", 1, 1, 3000, "今日"),
            ("きょう", 1, 1, 5200, "京"),
            ("きょう", 1, 1, 5500, "教"),
            ("は", 2, 2, 1000, "は"),
            ("は", 1, 1, 4500, "歯"),
            ("はれ", 1, 1, 4000, "晴れ"),
            ("はれ", 1, 1, 6000, "腫れ"),
            ("あめ", 1, 1, 3800, "雨"),
            ("あめ", 1, 1, 5000, "飴"),
            ("たとえ", 1, 1, 3500, "例え"),
            ("たとえば", 1, 1, 3200, "例えば"),
            ("これ", 1, 1, 2500, "これ"),
            ("それ", 1, 1, 2600, "それ"),
            ("を", 2, 2, 900, "を"),
            ("の", 2, 2, 800, "の"),
            ("が", 2, 2, 950, "が"),
            ("たべる", 3, 3, 3600, "食べる"),
            ("わたし", 1, 1, 2800, "私"),
            ("なまえ", 1, 1, 3900, "名前"),
            ("こーひー", 1, 1, 4200, "コーヒー"),
            ("にほんご", 1, 1, 3300, "日本語"),
            ("にゅうりょく", 1, 1, 3700, "入力"),
            ("です", 4, 4, 1200, "です"),
            ("ます", 4, 4, 1300, "ます"),
            ("また", 1, 1, 2700, "また"),
            ("さけ", 1, 1, 4300, "酒"),
            ("まで", 2, 2, 1800, "まで"),
            ("と", 2, 2, 850, "と"),
            ("め", 1, 1, 4000, "目"),
            ("やじるし", 1, 1, 5000, "→"),
            ("かね", 1, 1, 5300, "鐘"),
            ("みぎ", 1, 1, 3400, "右"),
            ("はめ", 1, 1, 3000, "羽目"),
            ("がわ", 2, 2, 3000, "側"),
            ("これあめ", 1, 1, 9500, "此雨"),
            ("ねこ", 1, 1, 4100, "猫"),
            ("えがお", 1, 1, 4400, "笑顔"),
            ("えもじ", 1, 1, 4600, "絵文字"),
            ("ぽ", 1, 1, 4700, "歩"),
            ("ぽめ", 1, 1, 4000, "穂芽"),
            ("ゆび", 1, 1, 4200, "指"),
            ("いま", 1, 1, 3500, "今"),
            ("やっぱり", 1, 1, 3000, "やっぱり"),
            ("ひらがな", 1, 1, 3500, "ひらがな"),
            ("ひら", 1, 1, 3500, "平"),
            ("がな", 1, 1, 5000, "がな"),
            ("こおり", 1, 1, 3600, "氷"),
            ("こり", 1, 1, 3600, "凝り"),
            ("きいて", 3, 3, 6500, "聞いて"),
            ("きて", 3, 3, 3500, "来て"),
            ("あかい", 1, 1, 3500, "赤い"),
            ("とり", 1, 1, 3200, "鳥"),
            ("いる", 3, 3, 3500, "いる"),
            ("とりる", 1, 1, 3400, "トリル"),
            ("ねえ", 2, 2, 5000, "ねえ"),
            ("ね", 2, 2, 1000, "ね"),
            ("うっかり", 1, 1, 3200, "うっかり"),
            ("いっかい", 1, 1, 3500, "一回"),
            ("すごい", 1, 1, 3500, "すごい"),
            ("あぴ", 1, 1, 6000, "アピ"),
        ] {
            builder.add(reading, lid, rid, cost, surface);
        }
        Arc::new(Dictionary::from_bytes(builder.build()).expect("valid dictionary"))
    }

    pub(crate) fn sample_symbols() -> Arc<Dictionary> {
        let mut builder = DictionaryBuilder::lookup_only();
        for (order, (reading, surface)) in [
            ("みぎ", "→"),
            ("みぎ", "⇒"),
            ("。", "。"),
            ("。", "…"),
            ("。", "．"),
            ("かお", "(^o^)"),
            ("かお", "(^^)"),
            ("1", "⚀"),
            ("てれ", "(*´艸｀*)"),
        ]
        .into_iter()
        .enumerate()
        {
            builder.add(reading, 0, 0, order as i16, surface);
        }
        Arc::new(Dictionary::from_bytes(builder.build()).expect("valid dictionary"))
    }

    pub(crate) fn sample_converter() -> Converter {
        Converter::new(sample_dictionary())
            .with_symbols(sample_symbols())
            .with_emoji(Arc::new(crate::emoji::tests::sample_emoji()))
            .with_now(|| {
                chrono::NaiveDate::from_ymd_opt(2026, 11, 25)
                    .and_then(|date| date.and_hms_opt(9, 5, 0))
                    .expect("valid date and time")
            })
    }

    fn surfaces(segment: &Segment) -> Vec<&str> {
        segment.candidates.iter().map(|c| c.surface.as_str()).collect()
    }

    fn words(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(reading, surface)| (reading.to_string(), surface.to_string()))
            .collect()
    }

    #[test]
    fn a_learned_phrase_is_converted_as_one_word() {
        // Arrange
        let mut converter = sample_converter();
        assert_eq!(converter.convert("はめ", 1)[0].surface, "羽目");

        // Act
        let learned = converter.learn_phrase(&words(&[("は", "歯"), ("め", "目")]));

        // Assert
        assert!(learned);
        assert_eq!(converter.convert("はめ", 1)[0].surface, "歯目");
        // 文の途中でも使い、後ろの助詞と同じ文節になる。
        let segments = converter.segments("きょうははめが");
        let readings: Vec<&str> = segments.iter().map(|segment| segment.reading.as_str()).collect();
        assert_eq!(readings, ["きょうは", "はめが"]);
        assert_eq!(segments[1].candidates[0].surface, "歯目が");
    }

    #[test]
    fn a_learned_phrase_costs_no_more_than_a_common_word() {
        // Arrange: 「これあめ」の辞書だけの変換は「これ雨」で、コストが大きい
        let mut converter = sample_converter();

        // Act
        converter.learn_phrase(&words(&[("これ", "これ"), ("あめ", "飴")]));

        // Assert
        // 文の途中でも使われるように、上限まで下げる。
        let conversions = converter.convert("これあめ", 1);
        assert_eq!(conversions[0].surface, "これ飴");
        assert_eq!(conversions[0].cost, PHRASE_COST);
    }

    #[test]
    fn a_phrase_read_like_a_word_and_a_particle_only_just_wins() {
        // Arrange: 「にほんごは」の辞書だけの変換は「日本語は」
        let mut converter = sample_converter();
        let rival = converter.convert("にほんごは", 1)[0].clone();
        assert_eq!(rival.surface, "日本語は");

        // Act
        converter.learn_phrase(&words(&[("にほんご", "日本語"), ("は", "歯")]));

        // Assert
        // 上限まで下げると、「日本語は」で始まる文がどれも「日本語歯」になる。
        let conversions = converter.convert("にほんごは", 1);
        assert_eq!(conversions[0].surface, "日本語歯");
        assert_eq!(conversions[0].cost, rival.cost - PHRASE_MARGIN);
    }

    #[test]
    fn a_learned_phrase_does_not_change_the_cost_used_for_judging() {
        // Arrange
        let mut converter = sample_converter();
        let open_cost = converter.open_cost("はめ");
        let flow_cost = converter.flow_cost("はめ");

        // Act
        converter.learn_phrase(&words(&[("は", "歯"), ("め", "目")]));

        // Assert
        // 表記の学習で、英語か日本語かの判定が変わらないようにする。
        assert_eq!(converter.open_cost("はめ"), open_cost);
        assert_eq!(converter.flow_cost("はめ"), flow_cost);
    }

    #[test]
    fn a_phrase_of_words_missing_from_the_dictionary_is_not_learned() {
        // Arrange
        let mut converter = sample_converter();

        // Act
        let learned = converter.learn_phrase(&words(&[("は", "ハ"), ("め", "目")]));

        // Assert
        assert!(!learned);
        assert_eq!(converter.convert("はめ", 1)[0].surface, "羽目");
    }

    #[test]
    fn a_phrase_with_kanji_missing_from_the_dictionary_is_learned() {
        // Arrange: 「指」は辞書に「め」の読みで無い
        let mut converter = sample_converter();
        assert!(converter.words("め", "指").is_some());

        // Act
        let learned = converter.learn_phrase(&words(&[("ぽ", "歩"), ("め", "指")]));

        // Assert
        assert!(learned);
        assert_eq!(converter.convert("ぽめ", 1)[0].surface, "歩指");
    }

    #[test]
    fn narrowing_keeps_candidates_with_the_kanji_of_the_query() {
        // Arrange
        let converter = sample_converter();
        let candidates = converter.segment("きょう", None).candidates;

        // Act
        let narrowed = converter.narrow(&candidates, "にほんご");

        // Assert: 「日本語」の漢字を含む候補を残し、候補に無い漢字を後ろに足す。
        let surfaces: Vec<&str> = narrowed.iter().map(|c| c.surface.as_str()).collect();
        assert_eq!(surfaces, ["今日", "2026年11月25日", "11月25日", "日", "本", "語"]);
    }

    #[test]
    fn symbols_keep_the_symbol_dictionary_even_with_kanji_and_drop_words() {
        // Arrange
        let converter = sample_converter();

        // Act
        let face = converter.symbols("てれ");
        let rain = converter.symbols("あめ");

        // Assert
        assert_eq!(surfaces(&Segment { reading: String::new(), candidates: face }), ["(*´艸｀*)"]);
        assert!(rain.is_empty());
    }

    #[test]
    fn narrowing_offers_kanji_missing_from_the_candidates() {
        let converter = sample_converter();
        let candidates = converter.segment("め", None).candidates;
        assert!(!candidates.iter().any(|c| c.surface == "指"));

        let narrowed = converter.narrow(&candidates, "ゆび");

        assert_eq!(narrowed[0].surface, "指");
        assert_eq!(converter.narrow(&candidates, ""), candidates);
    }

    #[test]
    fn a_forgotten_phrase_is_not_used() {
        // Arrange
        let mut converter = sample_converter();
        converter.learn_phrase(&words(&[("は", "歯"), ("め", "目")]));

        // Act
        converter.forget_phrase("はめ");

        // Assert
        assert_eq!(converter.convert("はめ", 1)[0].surface, "羽目");
    }

    #[test]
    fn a_surface_is_split_into_dictionary_words() {
        // Arrange
        let converter = sample_converter();

        // Act
        let found = converter.words("はめが", "歯目が").expect("made of dictionary words");

        // Assert
        let pairs: Vec<(&str, &str, bool)> = found
            .iter()
            .map(|word| (word.reading.as_str(), word.surface.as_str(), word.function))
            .collect();
        assert_eq!(pairs, [("は", "歯", false), ("め", "目", false), ("が", "が", true)]);
        // 辞書に無いかなをそのまま通した表記は、語の並びにならない。
        assert_eq!(converter.words("はれれ", "晴れれ"), None);
    }

    #[test]
    fn best_conversion_uses_connection_costs() {
        // Arrange
        let converter = sample_converter();

        // Act
        let conversions = converter.convert("きょうははれ", 5);

        // Assert
        // 「は」は名詞の「歯」より助詞の方が、名詞の後に来るコストが小さい。
        assert_eq!(conversions[0].surface, "今日は晴れ");
    }

    #[test]
    fn nbest_is_ordered_by_cost_and_has_distinct_surfaces() {
        // Arrange
        let converter = sample_converter();

        // Act
        let conversions = converter.convert("きょうははれ", 10);

        // Assert
        let surfaces: Vec<&str> = conversions.iter().map(|c| c.surface.as_str()).collect();
        assert!(surfaces.contains(&"今日は腫れ"));
        assert!(surfaces.contains(&"京は晴れ"));
        let unique: HashSet<&str> = surfaces.iter().copied().collect();
        assert_eq!(unique.len(), surfaces.len());
        assert!(conversions.windows(2).all(|pair| pair[0].cost <= pair[1].cost));
    }

    #[test]
    fn best_cost_matches_a_hand_computed_path() {
        // Arrange
        let converter = sample_converter();

        // Act
        let conversions = converter.convert("これを", 1);

        // Assert
        // 文頭→これ (0) + これ (2500) + 名詞→助詞 (-500) + を (900) + 助詞→文末 (0)
        assert_eq!(conversions[0].surface, "これを");
        assert_eq!(conversions[0].cost, 2900);
        assert_eq!(converter.open_cost("これを"), Some(2900));
    }

    #[test]
    fn flow_cost_allows_a_noun_before_the_reading() {
        // Arrange
        let converter = sample_converter();

        // Act
        let at_start = converter.open_cost("を");
        let in_flow = converter.flow_cost("を");

        // Assert
        // 文頭→助詞の連接コストは 4000、名詞→助詞は -500。
        assert_eq!(at_start, Some(4900));
        assert_eq!(in_flow, Some(400));
        assert_eq!(converter.flow_cost(""), None);
    }

    #[test]
    fn unknown_kana_and_literal_runs_pass_through() {
        // Arrange
        let converter = sample_converter();

        // Act
        let unknown = converter.convert("ぬ", 3);
        let mixed = converter.convert("きょう3じ", 3);

        // Assert
        assert_eq!(unknown[0].surface, "ぬ");
        assert_eq!(mixed[0].surface, "今日3じ");
    }

    #[test]
    fn unknown_text_costs_more_than_dictionary_words() {
        let converter = sample_converter();
        let known = converter.open_cost("これ").expect("cost");
        let unknown = converter.open_cost("ぬぬ").expect("cost");
        assert!(unknown > known + 10000);
        assert_eq!(converter.open_cost(""), None);
    }

    #[test]
    fn sentence_is_split_where_an_independent_word_starts() {
        // Arrange
        let converter = sample_converter();

        // Act
        let segments = converter.segments("きょうははれです");

        // Assert
        // 助詞と助動詞は、前の語と同じ文節に入る。
        let readings: Vec<&str> = segments.iter().map(|s| s.reading.as_str()).collect();
        assert_eq!(readings, ["きょうは", "はれです"]);
        assert_eq!(segments[0].candidates[0].surface, "今日は");
        assert_eq!(segments[1].candidates[0].surface, "晴れです");
    }

    #[test]
    fn segments_follow_the_conversion_that_was_asked_for() {
        // Arrange
        let converter = sample_converter();

        // Act
        let segments = converter.segments_of("きょうははれ", "京は腫れ", 10, &Hints::default()).expect("listed");
        let unlisted = converter.segments_of("きょうははれ", "今日歯晴れ", 1, &Hints::default());

        // Assert
        let first: Vec<(&str, &str)> = segments
            .iter()
            .map(|segment| (segment.reading.as_str(), segment.candidates[0].surface.as_str()))
            .collect();
        assert_eq!(first, [("きょうは", "京は"), ("はれ", "腫れ")]);
        assert!(unlisted.is_none());
    }

    #[test]
    fn punctuation_and_letters_stay_with_the_previous_segment() {
        let converter = sample_converter();
        let readings: Vec<String> = converter
            .segments("それ、これ")
            .into_iter()
            .map(|segment| segment.reading)
            .collect();
        assert_eq!(readings, ["それ、", "これ"]);
    }

    #[test]
    fn segment_candidates_offer_other_conversions_and_kana() {
        // Arrange
        let converter = sample_converter();

        // Act
        let segment = converter.segment("きょうは", Some("今日は"));

        // Assert
        let surfaces = surfaces(&segment);
        assert_eq!(surfaces[0], "今日は");
        assert!(surfaces.contains(&"京は"));
        assert!(surfaces.contains(&"きょうは"));
        assert!(surfaces.contains(&"キョウハ"));
        let unique: HashSet<&&str> = surfaces.iter().collect();
        assert_eq!(unique.len(), surfaces.len());
    }

    #[test]
    fn dates_follow_the_first_conversions_and_are_not_learnable() {
        // Arrange
        let converter = sample_converter();

        // Act
        let segment = converter.segment("きょう", None);

        // Assert
        assert_eq!(
            &surfaces(&segment)[..6],
            ["今日", "京", "教", "2026-11-25", "20261125", "2026/11/25"]
        );
        let date = segment.candidates.iter().find(|c| c.surface == "2026-11-25").expect("date");
        assert!(!date.learnable);
        assert!(segment.candidates[0].learnable);
    }

    #[test]
    fn the_time_and_the_date_with_the_time_are_offered() {
        // Arrange
        let converter = sample_converter();

        // Act
        let (now, clock, datetime) =
            (converter.segment("いま", None), converter.segment("じこく", None), converter.segment("にちじ", None));

        // Assert
        let (now, clock, datetime) = (surfaces(&now), surfaces(&clock), surfaces(&datetime));
        assert!(now.contains(&"09:05"), "{now:?}");
        assert!(clock.contains(&"09:05"), "{clock:?}");
        assert!(datetime.contains(&"2026-11-25 09:05"), "{datetime:?}");
    }

    #[test]
    fn symbols_are_offered_for_their_readings() {
        let converter = sample_converter();
        assert_eq!(&surfaces(&converter.segment("みぎ", None))[..3], ["右", "→", "⇒"]);
        // かなではない読みも、記号の読みとして引ける。
        assert_eq!(&surfaces(&converter.segment("。", None))[..3], ["。", "…", "．"]);
        assert!(surfaces(&converter.segment("かお", None)).contains(&"(^o^)"));
    }

    #[test]
    fn emoji_follow_the_words_and_kana() {
        // Arrange
        let converter = sample_converter();

        // Act
        let neko = converter.segment("ねこ", None);
        let egao = converter.segment("えがお", None);

        // Assert: 読みで引いた絵文字の後に、表記 (「猫」「笑顔」) で引いた絵文字が続く。
        assert_eq!(surfaces(&neko), ["猫", "ねこ", "ネコ", "🐱", "🐈", "😺"]);
        assert_eq!(surfaces(&egao), ["笑顔", "えがお", "エガオ", "☺️"]);
    }

    #[test]
    fn converter_without_symbols_still_converts() {
        let converter = Converter::new(sample_dictionary());
        assert_eq!(surfaces(&converter.segment("みぎ", None))[0], "右");
        assert!(converter.segments("").is_empty());
    }
}
