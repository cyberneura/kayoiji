//! 変換する時だけ試す読みの補正。

use std::ops::Range;

use crate::kana::is_kana;
use crate::romaji::{kana_reading, RomajiTable};

/// 補正の組み合わせが増えても、変換を始める打鍵を長く待たせない。
const MAX_ALTERNATIVES: usize = 24;
const COMBINED_VOWEL_ALTERNATIVES: usize = 6;
const MAX_REPEATED_VOWEL_EDITS: usize = 12;
const MAX_INPUT_CHARS: usize = 120;
const REPEATED_VOWEL_COST: i32 = 2200;
const MIXED_VOWEL_COST: i32 = 4000;
const EXTRA_SOKUON_COST: i32 = 1200;
const STRAY_LETTER_COST: i32 = 1500;

#[derive(Clone)]
pub(crate) struct Correction {
    pub reading: String,
    pub cost: i32,
    /// 母音を減らした時に変わる、元の読みの範囲。
    pub vowel_edits: Vec<VowelEdit>,
    /// 英字を除いた位置。ここでつながったかなを、辞書で同じ語として引ける必要がある。
    pub joins: Vec<usize>,
}

struct RepeatedVowelEdit {
    raw_range: Range<usize>,
    replacement: String,
    vowel_edit: VowelEdit,
    cost: i32,
}

#[derive(Clone)]
pub(crate) struct VowelEdit {
    /// 同じ母音が続くときは、前から除いても後ろから除いても同じ読みになることがある。
    pub ranges: [Range<usize>; 2],
    pub run_length: usize,
    pub mixed_pair: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VowelScript {
    Romaji,
    Hiragana,
}

pub(crate) fn alternatives(raw: &str, original: &str) -> Vec<Correction> {
    if raw.chars().count() > MAX_INPUT_CHARS || !original.chars().any(is_kana) {
        return Vec::new();
    }

    let mut readings = Vec::new();
    add_structural_corrections(&mut readings, original, raw, Correction {
        reading: original.to_string(),
        cost: 0,
        vowel_edits: Vec::new(),
        joins: Vec::new(),
    });
    let chars: Vec<char> = raw.chars().collect();
    let mut repeated_edits = Vec::new();
    let mut start = 0;
    while start < chars.len() && !chars[start].is_ascii_uppercase() {
        let Some(script) = vowel_script(chars[start]) else {
            start += 1;
            continue;
        };
        let end = start + chars[start..].iter().take_while(|&&c| vowel_script(c) == Some(script)).count();
        let run = &chars[start..end];
        let repeated = run.iter().all(|&c| c == run[0]);
        // 「はああ」「ねええ」のように、1 音を伸ばしたまま終わる時は声の表記とみなす。
        let stretched = if repeated && chars.get(end).is_none_or(|&c| is_punctuation(c)) {
            let head = chars[..start].iter().rposition(|&c| is_punctuation(c)).map_or(0, |index| index + 1);
            match script {
                VowelScript::Romaji => run.len() >= 3
                    && kana_reading(&chars[head..=start].iter().collect::<String>()).chars().count() == 1,
                VowelScript::Hiragana => run.len() >= 2 && start == head + 1 && is_kana(chars[head]),
            }
        } else {
            false
        };
        if run.len() == 1 || stretched {
            start = end;
            continue;
        }
        let price = if repeated { REPEATED_VOWEL_COST } else { MIXED_VOWEL_COST };
        let prefix: String = chars[..start].iter().collect();
        let suffix: String = chars[end..].iter().collect();
        for replacement in shortened_vowels(run) {
            let try_single = readings.len() < MAX_ALTERNATIVES - COMBINED_VOWEL_ALTERNATIVES;
            let try_combined = repeated && run.len() > 2 && repeated_edits.len() < MAX_REPEATED_VOWEL_EDITS;
            if !try_single && !try_combined {
                break;
            }
            let corrected = format!("{prefix}{replacement}{suffix}");
            let removed = run.len() - replacement.chars().count();
            let reading = kana_reading(&corrected);
            let cost = price * removed as i32;
            let edit = VowelEdit {
                ranges: changed_ranges(original, &reading),
                run_length: run.len(),
                mixed_pair: run.len() == 2 && run[0] != run[1],
            };
            if try_combined {
                repeated_edits.push(RepeatedVowelEdit {
                    raw_range: start..end,
                    replacement,
                    vowel_edit: edit.clone(),
                    cost,
                });
            }
            if try_single {
                add_structural_corrections(&mut readings, original, &corrected, Correction {
                    reading,
                    cost,
                    vowel_edits: vec![edit],
                    joins: Vec::new(),
                });
            }
        }
        start = end;
    }
    for (index, first) in repeated_edits.iter().enumerate() {
        for second in &repeated_edits[index + 1..] {
            if first.raw_range.end > second.raw_range.start {
                continue;
            }
            let corrected: String = chars[..first.raw_range.start].iter().copied()
                .chain(first.replacement.chars())
                .chain(chars[first.raw_range.end..second.raw_range.start].iter().copied())
                .chain(second.replacement.chars())
                .chain(chars[second.raw_range.end..].iter().copied())
                .collect();
            add_structural_corrections(&mut readings, original, &corrected, Correction {
                reading: kana_reading(&corrected),
                cost: first.cost + second.cost,
                vowel_edits: vec![first.vowel_edit.clone(), second.vowel_edit.clone()],
                joins: Vec::new(),
            });
            if readings.len() == MAX_ALTERNATIVES {
                return readings;
            }
        }
    }
    readings
}

fn vowel_script(c: char) -> Option<VowelScript> {
    match c {
        'a' | 'i' | 'u' | 'e' | 'o' => Some(VowelScript::Romaji),
        'あ' | 'い' | 'う' | 'え' | 'お' => Some(VowelScript::Hiragana),
        _ => None,
    }
}

fn is_punctuation(c: char) -> bool {
    matches!(c, ',' | '.' | '!' | '?' | '、' | '。' | '！' | '？')
}

fn shortened_vowels(run: &[char]) -> Vec<String> {
    let mut choices = Vec::new();
    if run.len() > 2 {
        for (index, &first) in run.iter().enumerate() {
            for &second in &run[index + 1..] {
                let pair: String = [first, second].into_iter().collect();
                if !choices.contains(&pair) {
                    choices.push(pair);
                }
            }
        }
    }
    if run.len() > 1 {
        for &vowel in run {
            let single = vowel.to_string();
            if !choices.contains(&single) {
                choices.push(single);
            }
        }
    }
    choices
}

pub(crate) fn changed_ranges(original: &str, reading: &str) -> [Range<usize>; 2] {
    let length = original.chars().count();
    let shorter = length.min(reading.chars().count());
    let prefix = original.chars().zip(reading.chars()).take_while(|(a, b)| a == b).count();
    let suffix = original.chars().rev().zip(reading.chars().rev())
        .take_while(|(a, b)| a == b)
        .count();
    [prefix..length - suffix.min(shorter - prefix), prefix.min(shorter - suffix)..length - suffix]
}

/// 文字を除くだけで読みを作れた時は、残った各文字の元の位置を前と後ろの両方から求める。
pub(crate) fn deletion_alignments(original: &str, corrected: &str) -> impl Iterator<Item = Vec<usize>> {
    let original: Vec<char> = original.chars().collect();
    let forward = match_subsequence(original.iter().copied().enumerate(), corrected.chars());
    let backward = match_subsequence(original.iter().copied().enumerate().rev(), corrected.chars().rev())
        .map(|positions| positions.into_iter().rev().collect());
    forward.into_iter().chain(backward)
}

fn match_subsequence(
    mut original: impl Iterator<Item = (usize, char)>,
    corrected: impl Iterator<Item = char>,
) -> Option<Vec<usize>> {
    corrected.map(|target| original.find(|&(_, c)| c == target).map(|(position, _)| position)).collect()
}

fn add_structural_corrections(readings: &mut Vec<Correction>, original: &str, raw: &str, base: Correction) {
    if base.reading.contains("っっ") {
        let collapsed = collapse_sokuon(&base, raw);
        if collapsed.cost > base.cost {
            add_letter_corrections(readings, original, &collapsed);
            add_alternative(readings, original, collapsed);
        }
    }
    add_letter_corrections(readings, original, &base);
    add_alternative(readings, original, base);
}

fn collapse_sokuon(base: &Correction, raw: &str) -> Correction {
    let mut explicit = Vec::new();
    let mut position = 0;
    for segment in RomajiTable::global().parse(raw).finalize() {
        // 子音を重ねて出た「っ」は 1 打鍵を使う。かなや `xtu` で入れたものと区別する。
        if segment.out == "っ" && segment.raw.len() > 1 {
            explicit.push(position);
        }
        position += segment.out.chars().count();
    }
    let mut collapsed = base.clone();
    collapsed.reading.clear();
    let chars: Vec<char> = base.reading.chars().collect();
    let mut start = 0;
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if c != 'っ' {
            if !is_kana(c) {
                start = index + 1;
            }
            collapsed.reading.push(c);
            index += 1;
            continue;
        }
        let end = index + chars[index..].iter().take_while(|&&c| c == 'っ').count();
        // 感嘆の後に別の語が続く場合でも、利用者が「っ」を明示していれば残す。
        let interjection = index > start && index - start <= 2
            && chars[start..index].iter().any(|&c| vowel_script(c) == Some(VowelScript::Hiragana))
            && (index..end).all(|position| explicit.contains(&position));
        if !interjection && chars.get(end).copied().is_some_and(is_kana) {
            collapsed.reading.push('っ');
            collapsed.cost += (end - index - 1) as i32 * EXTRA_SOKUON_COST;
        } else {
            collapsed.reading.extend(&chars[index..end]);
        }
        index = end;
    }

    collapsed
}

fn add_letter_corrections(readings: &mut Vec<Correction>, original: &str, base: &Correction) {
    let mut chars = base.reading.char_indices().enumerate().peekable();
    let mut previous = None;
    let mut letters = Vec::new();
    while let Some((index, (offset, c))) = chars.next() {
        let next = chars.peek().map(|&(_, (_, c))| c);
        if c.is_ascii_lowercase() && previous.is_some_and(is_kana) && next.is_some_and(is_kana) {
            letters.push((index, offset));
        }
        previous = Some(c);
    }
    // すべてを消すと語がつながらない時にも、つながる箇所だけを補正できるようにする。
    if letters.len() > 2 {
        add_alternative(readings, original, without_letters(base, &letters));
    }
    for letter in &letters {
        if readings.len() == MAX_ALTERNATIVES {
            return;
        }
        add_alternative(readings, original, without_letters(base, std::slice::from_ref(letter)));
    }
    for (index, &letter) in letters.iter().enumerate() {
        for &other in &letters[index + 1..] {
            if readings.len() == MAX_ALTERNATIVES {
                return;
            }
            add_alternative(readings, original, without_letters(base, &[letter, other]));
        }
    }
}

fn without_letters(base: &Correction, letters: &[(usize, usize)]) -> Correction {
    let mut corrected = base.clone();
    for (removed, &(index, offset)) in letters.iter().enumerate().rev() {
        corrected.reading.remove(offset);
        corrected.cost += STRAY_LETTER_COST;
        corrected.joins.push(index - removed);
    }
    corrected
}

fn add_alternative(readings: &mut Vec<Correction>, original: &str, alternative: Correction) {
    if alternative.reading == original || readings.len() == MAX_ALTERNATIVES {
        return;
    }
    if let Some(known) = readings.iter_mut().find(|candidate| candidate.reading == alternative.reading) {
        if alternative.cost < known.cost {
            *known = alternative;
        }
    } else {
        readings.push(alternative);
    }
}
