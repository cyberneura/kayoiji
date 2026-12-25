//! 利用者が登録した語 (単語登録)。`user_dictionary.tsv` に、読み・表記・品詞・コメントをタブ区切りで 1 行に 1 語書く。
//! Google 日本語入力と Mozc の辞書ツールが書き出す形と同じなので、書き出したファイルもそのまま読める。

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::dict::write_replacing;
use crate::kana::{is_kana, to_hiragana};

/// 利用者のデータのフォルダーに置くファイルの名前。
pub const USER_DICTIONARY_FILE: &str = "user_dictionary.tsv";
/// 読みの長さの上限 (文字数)。変換のたびに、読みの各位置からこの長さまでを引く。
pub const READING_MAX_CHARS: usize = 60;
pub const SURFACE_MAX_CHARS: usize = 300;
/// ファイルの大きさの上限。打鍵の処理の中で読むので、辞書ではない大きなファイルで打鍵を止めない。
pub const FILE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// 登録した語の品詞。前後の語とのつながりを決める。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PartOfSpeech {
    #[default]
    #[serde(rename = "名詞")]
    Noun,
    #[serde(rename = "固有名詞")]
    ProperNoun,
    #[serde(rename = "人名")]
    Person,
    #[serde(rename = "地名")]
    Place,
    #[serde(rename = "名詞サ変")]
    VerbalNoun,
    /// 読み全体がこの語の読みと同じ時だけ変換に使う。
    #[serde(rename = "短縮よみ")]
    Abbreviation,
}

impl PartOfSpeech {
    pub const ALL: [PartOfSpeech; 6] = [
        PartOfSpeech::Noun,
        PartOfSpeech::ProperNoun,
        PartOfSpeech::Person,
        PartOfSpeech::Place,
        PartOfSpeech::VerbalNoun,
        PartOfSpeech::Abbreviation,
    ];

    /// ファイルに書く名前。Google 日本語入力の辞書ツールの品詞の名前と同じ。
    pub fn name(self) -> &'static str {
        match self {
            PartOfSpeech::Noun => "名詞",
            PartOfSpeech::ProperNoun => "固有名詞",
            PartOfSpeech::Person => "人名",
            PartOfSpeech::Place => "地名",
            PartOfSpeech::VerbalNoun => "名詞サ変",
            PartOfSpeech::Abbreviation => "短縮よみ",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "姓" | "名" => Some(PartOfSpeech::Person),
            "組織" => Some(PartOfSpeech::ProperNoun),
            "サ変名詞" => Some(PartOfSpeech::VerbalNoun),
            _ => Self::ALL.into_iter().find(|pos| pos.name() == name),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserWord {
    pub reading: String,
    pub surface: String,
    pub pos: PartOfSpeech,
    #[serde(default)]
    pub comment: String,
}

impl UserWord {
    /// 読みと表記を整える。カタカナの読みはひらがなにする。登録できない語なら、理由を返す。
    pub fn normalized(self) -> Result<Self, String> {
        let reading = to_hiragana(self.reading.trim());
        // タブと改行は、ファイルの区切りになる。
        let clean = |text: &str| text.trim().replace(['\t', '\n', '\r'], " ");
        let surface = clean(&self.surface);
        if reading.is_empty() {
            return Err("読みが無い".to_string());
        }
        if !reading.chars().all(is_kana) {
            return Err(format!("読みに、かなでない文字がある: {reading}"));
        }
        if reading.chars().count() > READING_MAX_CHARS {
            return Err(format!("読みが長すぎる ({READING_MAX_CHARS} 文字まで)"));
        }
        if surface.is_empty() {
            return Err("表記が無い".to_string());
        }
        if surface.chars().any(char::is_control) {
            return Err("表記に制御文字がある".to_string());
        }
        if surface.chars().count() > SURFACE_MAX_CHARS {
            return Err(format!("表記が長すぎる ({SURFACE_MAX_CHARS} 文字まで)"));
        }
        Ok(Self {
            reading,
            surface,
            pos: self.pos,
            comment: clean(&self.comment),
        })
    }
}

/// 読めずに飛ばした行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// 1 から数えた行番号。
    pub line: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// ファイルに並んでいる順。読みと表記が同じ語は、初めの 1 つだけ。
    pub words: Vec<UserWord>,
    pub problems: Vec<Problem>,
    /// 知らない品詞だったので、名詞にした語の数。
    pub treated_as_noun: usize,
}

pub fn parse(text: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        // "!" で始まる行は、Microsoft IME の書き出しの見出し。
        if line.trim().is_empty() || line.starts_with(['#', '!']) {
            continue;
        }
        let mut problem = |reason: String| parsed.problems.push(Problem { line: index + 1, reason });
        let mut fields = line.splitn(4, '\t');
        let (Some(reading), Some(surface)) = (fields.next(), fields.next()) else {
            problem("読みと表記がタブで区切られていない".to_string());
            continue;
        };
        let name = fields.next().unwrap_or("").trim();
        // 変換に出したくない語として登録したもの。名詞にすると、逆に出るようになる。
        if name == "抑制単語" {
            problem("抑制単語には対応していない".to_string());
            continue;
        }
        let pos = PartOfSpeech::from_name(name);
        let word = UserWord {
            reading: reading.to_string(),
            surface: surface.to_string(),
            pos: pos.unwrap_or_default(),
            comment: fields.next().unwrap_or("").to_string(),
        };
        match word.normalized() {
            Ok(word) => {
                if seen.insert((word.reading.clone(), word.surface.clone())) {
                    parsed.treated_as_noun += usize::from(pos.is_none() && !name.is_empty());
                    parsed.words.push(word);
                }
            }
            Err(reason) => problem(reason),
        }
    }
    parsed
}

fn to_line(word: &UserWord) -> String {
    format!("{}\t{}\t{}\t{}", word.reading, word.surface, word.pos.name(), word.comment)
}

pub fn to_tsv(words: &[UserWord]) -> String {
    words.iter().map(|word| to_line(word) + "\n").collect()
}

/// 書き換えるために読んだファイル。変えない行は、読めない行やコメントの行も含めて、元の文字のまま書き戻す。
#[derive(Debug, Clone, Default)]
pub struct Document {
    lines: Vec<(String, Option<UserWord>)>,
}

impl Document {
    pub fn parse(text: &str) -> Self {
        let lines = text.trim_start_matches('\u{feff}').lines();
        Self {
            lines: lines.map(|line| (line.to_string(), parse(line).words.pop())).collect(),
        }
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(Self::parse(&decode(&bytes)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = self.text();
        // 読めない大きさのファイルを残すと、登録した語が全部使えなくなる。
        if text.len() > FILE_MAX_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "登録した語が多すぎる"));
        }
        write_replacing(path, text.as_bytes())
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(|(line, _)| format!("{line}\n")).collect()
    }

    /// 読みと表記が同じ語は 1 つしか登録できない。
    pub fn add(&mut self, word: UserWord) -> Result<(), String> {
        let word = word.normalized()?;
        if self.contains(&word) {
            return Err(format!("もう登録してある: {} → {}", word.reading, word.surface));
        }
        self.lines.push((to_line(&word), Some(word)));
        Ok(())
    }

    /// `original` と読みと表記が同じ語を、`word` に変える。
    pub fn replace(&mut self, original: &UserWord, word: UserWord) -> Result<(), String> {
        let word = word.normalized()?;
        if !same(original, &word) && self.contains(&word) {
            return Err(format!("もう登録してある: {} → {}", word.reading, word.surface));
        }
        let Some(index) = self.position(original) else {
            return Err("ほかの所で消されている".to_string());
        };
        self.lines[index] = (to_line(&word), Some(word));
        // 同じ語がもう 1 行あると、変える前の語が残る。
        let mut position = 0;
        self.lines.retain(|(_, known)| {
            position += 1;
            position - 1 == index || !known.as_ref().is_some_and(|known| same(known, original))
        });
        Ok(())
    }

    pub fn remove(&mut self, word: &UserWord) {
        self.lines.retain(|(_, known)| !known.as_ref().is_some_and(|known| same(known, word)));
    }

    /// まだ登録していない語を足して、足した数を返す。
    pub fn merge(&mut self, words: Vec<UserWord>) -> usize {
        let mut known: HashSet<(String, String)> = self
            .lines
            .iter()
            .filter_map(|(_, word)| word.as_ref())
            .map(|word| (word.reading.clone(), word.surface.clone()))
            .collect();
        let count = self.lines.len();
        for word in words {
            if known.insert((word.reading.clone(), word.surface.clone())) {
                self.lines.push((to_line(&word), Some(word)));
            }
        }
        self.lines.len() - count
    }

    fn contains(&self, word: &UserWord) -> bool {
        self.position(word).is_some()
    }

    fn position(&self, word: &UserWord) -> Option<usize> {
        self.lines.iter().position(|(_, known)| known.as_ref().is_some_and(|known| same(known, word)))
    }
}

fn same(a: &UserWord, b: &UserWord) -> bool {
    a.reading == b.reading && a.surface == b.surface
}

/// UTF-8 か、BOM の付いた UTF-16 のファイルの中身を文字列にする。
pub fn decode(bytes: &[u8]) -> io::Result<String> {
    let units = |order: fn([u8; 2]) -> u16| -> Vec<u16> {
        bytes[2..].as_chunks::<2>().0.iter().map(|&pair| order(pair)).collect()
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "UTF-8 でも UTF-16 でもない");
    match bytes {
        [0xff, 0xfe, ..] | [0xfe, 0xff, ..] if !bytes.len().is_multiple_of(2) => Err(invalid()),
        [0xff, 0xfe, ..] => String::from_utf16(&units(u16::from_le_bytes)).map_err(|_| invalid()),
        [0xfe, 0xff, ..] => String::from_utf16(&units(u16::from_be_bytes)).map_err(|_| invalid()),
        _ => String::from_utf8(bytes.to_vec()).map_err(|_| invalid()),
    }
}

/// ファイルが無ければ、空の辞書として読む。
pub fn load(path: &Path) -> io::Result<Parsed> {
    Ok(parse(&read(path)?))
}

fn read(path: &Path) -> io::Result<String> {
    let invalid = |message: &str| io::Error::new(io::ErrorKind::InvalidData, message);
    match fs::metadata(path) {
        // 名前付きパイプなどは、読むと書き手が現れるまで止まる。
        Ok(metadata) if !metadata.is_file() => Err(invalid("ファイルではない")),
        Ok(metadata) if metadata.len() > FILE_MAX_BYTES as u64 => Err(invalid("ファイルが大きすぎる")),
        Ok(_) => {
            // 確かめてから読むまでの間に、大きくなることがある。
            let mut bytes = Vec::new();
            fs::File::open(path)?.take(FILE_MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > FILE_MAX_BYTES {
                return Err(invalid("ファイルが大きすぎる"));
            }
            decode(&bytes)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error),
    }
}

/// 変わったら読み直すファイル。
pub struct Watched {
    path: PathBuf,
    /// 最後に読んだ時の、更新時刻と大きさ。ファイルが無かった時は `None`。
    stamp: Option<(SystemTime, u64)>,
    read_once: bool,
}

impl Watched {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            stamp: None,
            read_once: false,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 前に読んだ時から変わっていれば読む。読めなかった時は、次も読んでみる。
    pub fn read_if_changed(&mut self) -> Option<io::Result<Parsed>> {
        let stamp = self.current_stamp();
        if self.read_once && stamp == self.stamp {
            return None;
        }
        self.stamp = stamp;
        let loaded = load(&self.path);
        // 読んでいる間に書き換えられたら、次に読み直す。
        self.read_once = loaded.is_ok() && self.current_stamp() == stamp;
        Some(loaded)
    }

    fn current_stamp(&self) -> Option<(SystemTime, u64)> {
        let metadata = fs::metadata(&self.path).ok()?;
        Some((metadata.modified().ok()?, metadata.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(reading: &str, surface: &str, pos: PartOfSpeech) -> UserWord {
        UserWord {
            reading: reading.to_string(),
            surface: surface.to_string(),
            pos,
            comment: String::new(),
        }
    }

    #[test]
    fn exported_words_are_read_with_their_parts_of_speech() {
        // Arrange: Google 日本語入力の辞書ツールの書き出し
        let text = "\u{feff}# 見出し\nかよいじ\tKayoiji\t固有名詞\t入力メソッド\nヨツヤナギ\t四柳\t姓\t\r\n\
                    でぷろい\tdeploy\t名詞サ変\t\nおせわ\tお世話になっております。\t短縮よみ\t\nあるく\t歩く\t動詞カ行五段\t\n";

        // Act
        let parsed = parse(text);

        // Assert
        assert_eq!(
            parsed.words,
            [
                UserWord {
                    comment: "入力メソッド".to_string(),
                    ..word("かよいじ", "Kayoiji", PartOfSpeech::ProperNoun)
                },
                word("よつやなぎ", "四柳", PartOfSpeech::Person),
                word("でぷろい", "deploy", PartOfSpeech::VerbalNoun),
                word("おせわ", "お世話になっております。", PartOfSpeech::Abbreviation),
                word("あるく", "歩く", PartOfSpeech::Noun),
            ]
        );
        assert_eq!(parsed.treated_as_noun, 1);
        assert!(parsed.problems.is_empty());
    }

    #[test]
    fn unreadable_lines_are_skipped_with_their_line_numbers() {
        // Act
        let parsed = parse("かよいじ\tKayoiji\n読みだけ\n\nk8s\tKubernetes\t名詞\nだめ\t駄目\t抑制単語\n\t空\t名詞\nあ\t\t名詞\n");

        // Assert
        assert_eq!(parsed.words, [word("かよいじ", "Kayoiji", PartOfSpeech::Noun)]);
        assert_eq!(parsed.problems.iter().map(|problem| problem.line).collect::<Vec<_>>(), [2, 4, 5, 6, 7]);
    }

    #[test]
    fn a_word_is_registered_once() {
        let parsed = parse("ねこ\t猫\t名詞\nネコ\t猫\t固有名詞\nねこ\tネコ\t名詞\n");
        assert_eq!(parsed.words.len(), 2);
    }

    #[test]
    fn saved_words_are_read_back() {
        // Arrange
        let directory = std::env::temp_dir().join(format!("kayoiji-user-dictionary-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        let path = directory.join("nested").join(USER_DICTIONARY_FILE);
        let words = PartOfSpeech::ALL.map(|pos| word("ねこ", pos.name(), pos));
        let mut watched = Watched::new(path.clone());
        assert!(watched.read_if_changed().expect("read once").expect("missing file is empty").words.is_empty());
        assert!(watched.read_if_changed().is_none());

        // Act
        let mut document = Document::default();
        assert_eq!(document.merge(words.to_vec()), words.len());
        document.save(&path).expect("saved");

        // Assert
        assert_eq!(watched.read_if_changed().expect("changed").expect("readable").words, words);
        assert!(watched.read_if_changed().is_none());
    }

    #[test]
    fn editing_a_word_keeps_the_other_lines_as_they_are() {
        // Arrange: コメント、読めない行、名前の違う品詞
        let text = "# 会社の用語\nよつやなぎ\t四柳\t姓\t\n読めない行\nねこ\t猫\t名詞\nネコ\t猫\n";
        let mut document = Document::parse(text);

        // Act
        document.replace(&word("ねこ", "猫", PartOfSpeech::Noun), word("ネコ", "Neko", PartOfSpeech::ProperNoun)).expect("replaced");
        document.add(word("いぬ", "犬", PartOfSpeech::Noun)).expect("added");

        // Assert: 同じ語の 2 行目も消える
        assert_eq!(
            document.text(),
            "# 会社の用語\nよつやなぎ\t四柳\t姓\t\n読めない行\nねこ\tNeko\t固有名詞\t\nいぬ\t犬\t名詞\t\n"
        );
        document.remove(&word("よつやなぎ", "四柳", PartOfSpeech::Person));
        assert!(!document.text().contains("四柳"));
    }

    #[test]
    fn a_word_cannot_be_added_twice_or_replaced_after_it_was_removed() {
        // Arrange
        let mut document = Document::parse("ねこ\t猫\t名詞\nいぬ\t犬\t名詞\n");
        let cat = word("ねこ", "猫", PartOfSpeech::Noun);
        let dog = word("いぬ", "犬", PartOfSpeech::Noun);

        // Act / Assert
        assert!(document.add(cat.clone()).is_err());
        assert!(document.replace(&dog, cat.clone()).is_err());
        assert!(document.replace(&word("とり", "鳥", PartOfSpeech::Noun), cat.clone()).is_err());
        assert!(document.add(word("", "空", PartOfSpeech::Noun)).is_err());
        assert_eq!(document.merge(vec![cat, word("とり", "鳥", PartOfSpeech::Noun)]), 1);
    }

    #[test]
    fn utf16_files_are_decoded() {
        let text = "ねこ\t猫";
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode(&bytes).expect("UTF-16"), text);
        assert!(decode(&[0x82, 0xa0]).is_err());
        bytes.push(0);
        assert!(decode(&bytes).is_err());
    }
}
