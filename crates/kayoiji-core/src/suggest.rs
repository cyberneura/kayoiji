//! 変換の先頭の候補を、言語モデルで選び直す段取り。
//!
//! 言語モデルは別のプロセスで動き、答えは後から届く。打鍵は答えを待たない。
//!
//! - かなを入力している間に、読みと辞書の変換を言語モデルに渡しておく。変換を始めた時に答えが届いていれば、
//!   入力先に出す前に置き換える (`replace_at_start`) ので、先頭の候補が後から変わることは無い
//! - 届いていなければ、辞書だけの変換を表示する。利用者がまだ何も打鍵していない間に、変換を始めてから
//!   `LATE_ANSWER_MS` の内に答えが届いたら置き換える。それより遅く届いた答えは、表示中の変換には使わない。
//!   利用者が読んでいる途中の変換を変えないため

use std::collections::VecDeque;

use crate::converter::Conversion;
use crate::engine::{Engine, Output};

/// 言語モデルに渡す、辞書の変換の上位の数。答えは、この中から選ばれる。
pub const CHOICES: usize = 100;
/// 変換を始めた打鍵から、この時間の内に届いた答えなら、表示中の変換を置き換える。置き換えの計算 (1 〜 2 ミリ秒) は、
/// この時間に入れない。
const LATE_ANSWER_MS: u64 = 200;
/// 覚えておく答えの数。打ち直して同じ読みに戻った時に、頼み直さずに済む。
const KEPT_ANSWERS: usize = 8;
/// 頼む読みの長さの上限 (文字数)。辞書の変換の上位を求める時間は読みの長さで増え、その計算は打鍵のたびに
/// メインスレッドで行う。これより長い読みは、辞書だけの変換のままにする。
const LONGEST_READING: usize = 60;

/// 言語モデルへの依頼。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// 答えを `Suggestions::answered` に渡す時に付ける番号。
    pub id: u64,
    pub reading: String,
    /// 読みの直前にある文章。
    pub context: String,
    pub conversions: Vec<Conversion>,
}

/// 打鍵の後にすること。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Advice {
    /// 言語モデルに送る依頼。
    pub ask: Option<Ask>,
    /// 変換を置き換えた時の、入力先に反映する内容。
    pub output: Option<Output>,
}

struct Asked {
    id: u64,
    reading: String,
    context: String,
}

struct Answered {
    reading: String,
    context: String,
    surface: String,
}

/// 答えを待っている変換。
struct Waiting {
    reading: String,
    /// 変換を始めた時刻。
    since: u64,
}

#[derive(Default)]
pub struct Suggestions {
    last_id: u64,
    /// 最後に頼んだ依頼。言語モデルは、処理中に溜まった依頼のうち最後の 1 つにしか答えない。
    asked: Option<Asked>,
    /// 届いた答え。新しいものが後ろ。
    answers: VecDeque<Answered>,
    waiting: Option<Waiting>,
    /// 依頼と答えが前提にしている、エンジンの学習の番号。学習が変わると、同じ読みでも辞書の変換が変わる。
    /// 前の変換から選んだ答えで、利用者が覚えさせた語を上書きしないように、番号が変わったら捨てる。
    revision: u64,
}

impl Suggestions {
    /// 学習が変わっていたら、依頼と答えを捨てる。
    fn follow(&mut self, engine: &Engine) {
        if self.revision != engine.learning_revision() {
            self.revision = engine.learning_revision();
            self.asked = None;
            self.answers.clear();
        }
    }

    fn answer(&self, reading: &str, context: &str) -> Option<&str> {
        self.answers
            .iter()
            .find(|answer| answer.reading == reading && answer.context == context)
            .map(|answer| answer.surface.as_str())
    }

    /// 変換を始めた打鍵を入力先に反映する前に呼ぶ。答えが届いていれば、変換を置き換えて、入力先に反映する内容を返す。
    /// 辞書だけの変換を 1 度入力先に出してから置き換えると、入力先がその間に描くことがある。
    pub fn replace_at_start(&mut self, engine: &mut Engine, context: &str) -> Option<Output> {
        self.follow(engine);
        let (reading, converting) = engine.conversion_reading()?;
        let surface = self.answer(&reading, context).filter(|_| converting)?;
        engine.prefer_conversion(&reading, surface, CHOICES)
    }

    /// 打鍵を入力先に反映した後に呼ぶ。`context` は、読みの直前にある文章 (分からなければ空)。
    /// `key_ms` は打鍵の時刻、`now_ms` は今の時刻。入力先への反映に時間がかかると、2 つは離れる。
    pub fn after_key(&mut self, engine: &mut Engine, context: &str, key_ms: u64, now_ms: u64) -> Advice {
        self.follow(engine);
        let Some((reading, converting)) = engine.conversion_reading() else {
            self.waiting = None;
            return Advice::default();
        };
        if let Some(surface) = self.answer(&reading, context) {
            // ふつうは `replace_at_start` が先に置き換えている。ここに来るのは、直前の文章をこの打鍵の後で読んだ時。
            let in_time = converting && now_ms.saturating_sub(key_ms) <= LATE_ANSWER_MS;
            let output = in_time.then(|| engine.prefer_conversion(&reading, surface, CHOICES)).flatten();
            self.waiting = None;
            return Advice { ask: None, output };
        }
        // 待ち始めた時刻は、変換を始めた時のまま動かさない。動かすと、置き換えてよい時間が延びる。
        if !converting {
            self.waiting = None;
        } else if self.waiting.as_ref().is_none_or(|waiting| waiting.reading != reading) {
            self.waiting = Some(Waiting {
                reading: reading.clone(),
                since: key_ms,
            });
        }
        let asked = self.asked.as_ref().is_some_and(|asked| asked.reading == reading && asked.context == context);
        if asked || reading.chars().count() > LONGEST_READING {
            return Advice::default();
        }
        let conversions = engine.conversions(&reading, CHOICES);
        // 変換が 1 つしか無ければ、選び直すものが無い。
        if conversions.len() < 2 {
            return Advice::default();
        }
        self.last_id += 1;
        self.asked = Some(Asked {
            id: self.last_id,
            reading: reading.clone(),
            context: context.to_string(),
        });
        Advice {
            ask: Some(Ask {
                id: self.last_id,
                reading,
                context: context.to_string(),
                conversions,
            }),
            output: None,
        }
    }

    /// 言語モデルの答えが届いた時に呼ぶ。変換を置き換えたら、入力先に反映する内容を返す。
    pub fn answered(&mut self, engine: &mut Engine, id: u64, surface: &str, now_ms: u64) -> Option<Output> {
        self.follow(engine);
        // 最後の依頼より前の依頼への答えは、打鍵が進む前の読みに対するもの。
        let asked = self.asked.as_ref().filter(|asked| asked.id == id)?;
        if self.answers.len() == KEPT_ANSWERS {
            self.answers.pop_front();
        }
        self.answers.push_back(Answered {
            reading: asked.reading.clone(),
            context: asked.context.clone(),
            surface: surface.to_string(),
        });
        let waiting = self.waiting.take().filter(|waiting| waiting.reading == asked.reading)?;
        if now_ms.saturating_sub(waiting.since) > LATE_ANSWER_MS {
            return None;
        }
        engine.prefer_conversion(&asked.reading, surface, CHOICES)
    }

    /// 覚えている答えと、待っている依頼を捨てる。言語モデルを止めた時に呼ぶ。
    pub fn clear(&mut self) {
        *self = Self {
            last_id: self.last_id,
            revision: self.revision,
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tests::simulator_with;

    #[test]
    fn an_answer_that_arrived_while_typing_is_shown_from_the_start_of_the_conversion() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");

        // Act
        let typing = suggestions.after_key(&mut simulator.engine, "", 1000, 1000);
        let ask = typing.ask.expect("asked while typing");
        let answered = suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1020);
        simulator.run(" ");
        let converting = suggestions.after_key(&mut simulator.engine, "", 1100, 1100);

        // Assert
        assert_eq!(ask.reading, "きょうははれ");
        assert_eq!(ask.conversions[0].surface, "今日は晴れ");
        assert_eq!(typing.output, None);
        assert_eq!(answered, None);
        assert_eq!(converting.ask, None);
        assert_eq!(converting.output.expect("replaced").preedit, "京は腫れ");
    }

    #[test]
    fn an_answer_that_arrives_soon_after_the_conversion_started_replaces_it() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked");
        simulator.run(" ");

        // Act
        let converting = suggestions.after_key(&mut simulator.engine, "", 1100, 1100);
        let answered = suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1100 + LATE_ANSWER_MS);

        // Assert: 同じ読みは頼み直さない。
        assert_eq!(converting, Advice::default());
        assert_eq!(answered.expect("replaced").preedit, "京は腫れ");
    }

    #[test]
    fn a_late_answer_does_not_change_the_conversion_but_is_used_the_next_time() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked");
        simulator.run(" ");
        suggestions.after_key(&mut simulator.engine, "", 1100, 1100);

        // Act
        let late = suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1101 + LATE_ANSWER_MS);
        let shown = simulator.text.clone();
        // かなに戻して、変換し直す。
        simulator.run("{bs} ");
        let next = suggestions.after_key(&mut simulator.engine, "", 5000, 5000);

        // Assert
        assert_eq!(late, None);
        assert_eq!(shown, "今日は晴れ");
        assert_eq!(next.ask, None);
        assert_eq!(next.output.expect("replaced").preedit, "京は腫れ");
    }

    #[test]
    fn an_answer_does_not_change_a_conversion_the_user_has_touched() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare ");
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked at the conversion");
        simulator.run("{right}");
        suggestions.after_key(&mut simulator.engine, "", 1050, 1050);

        // Act
        let answered = suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1060);

        // Assert
        assert_eq!(answered, None);
        assert_eq!(simulator.text, "今日は晴れ");
    }

    #[test]
    fn an_answer_to_an_earlier_reading_is_dropped() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouha");
        let earlier = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked");
        simulator.run("hare");
        let later = suggestions.after_key(&mut simulator.engine, "", 1100, 1100).ask.expect("asked again");
        simulator.run(" ");
        suggestions.after_key(&mut simulator.engine, "", 1200, 1200);

        // Act
        let answered = suggestions.answered(&mut simulator.engine, earlier.id, "京は", 1210);

        // Assert
        assert_ne!(earlier.id, later.id);
        assert_eq!(answered, None);
        assert_eq!(simulator.text, "今日は晴れ");
    }

    #[test]
    fn the_same_reading_after_other_text_is_asked_again() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");
        let first = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked");
        suggestions.answered(&mut simulator.engine, first.id, "京は腫れ", 1010);

        // Act
        let again = suggestions.after_key(&mut simulator.engine, "あしたは雨。", 1100, 1100);

        // Assert
        let ask = again.ask.expect("asked with the new context");
        assert_eq!(ask.context, "あしたは雨。");
        assert_eq!(again.output, None);
    }

    #[test]
    fn nothing_is_asked_without_kana_or_with_a_single_conversion() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();

        // Act / Assert: 何も入力していない。
        assert_eq!(suggestions.after_key(&mut simulator.engine, "", 0, 0), Advice::default());
        // 「ゆび」の変換は「指」しか無い。
        simulator.run("yubi");
        assert_eq!(simulator.engine.conversions("ゆび", CHOICES).len(), 1);
        assert_eq!(suggestions.after_key(&mut simulator.engine, "", 10, 10), Advice::default());
    }

    #[test]
    fn an_answer_is_applied_before_the_conversion_is_shown() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked");
        suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1010);

        // Act: かなを入力している間は置き換えない。変換を始めた打鍵の直後に置き換える。
        let typing = suggestions.replace_at_start(&mut simulator.engine, "");
        simulator.run(" ");
        let converting = suggestions.replace_at_start(&mut simulator.engine, "");
        let after = suggestions.after_key(&mut simulator.engine, "", 1100, 1100);

        // Assert
        assert_eq!(typing, None);
        assert_eq!(converting.expect("replaced").preedit, "京は腫れ");
        assert_eq!(after, Advice::default());
    }

    #[test]
    fn a_key_that_leaves_the_conversion_as_it_is_still_stops_the_replacement() {
        // Arrange: 日本語入力の「かな」は、変換を変えない。
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare ");
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked at the conversion");

        // Act
        simulator.run("{henkan}");
        let after_henkan = suggestions.after_key(&mut simulator.engine, "", 1050, 1050);
        let answered = suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1060);
        simulator.run("{henkan}");
        let later = suggestions.after_key(&mut simulator.engine, "", 9000, 9000);

        // Assert: 答えが届いた後に「かな」を押しても、置き換わらない。
        assert_eq!(after_henkan, Advice::default());
        assert_eq!(answered, None);
        assert_eq!(later, Advice::default());
        assert_eq!(simulator.text, "今日は晴れ");
    }

    #[test]
    fn answers_are_dropped_when_what_was_learned_changes() {
        // Arrange: 「きょうははれ」の答えを覚えた後に、別の変換で候補を選び直して確定する。
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked");
        suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1010);
        simulator.run("{esc}ame  {enter}");
        assert_eq!(simulator.committed, "飴");

        // Act
        simulator.run("kyouhahare ");
        let converting = suggestions.after_key(&mut simulator.engine, "", 5000, 5000);

        // Assert: 前の答えは使わず、頼み直す。
        assert_eq!(converting.output, None);
        assert_eq!(converting.ask.expect("asked again").reading, "きょうははれ");
        assert_eq!(simulator.text, "飴今日は晴れ");
    }

    #[test]
    fn a_reading_too_long_to_convert_on_every_key_is_not_asked() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run(&"kyouha".repeat(LONGEST_READING / 4));
        let within = suggestions.after_key(&mut simulator.engine, "", 0, 0);

        // Act
        simulator.run("kyouha");
        let beyond = suggestions.after_key(&mut simulator.engine, "", 10, 10);

        // Assert
        assert_eq!(within.ask.expect("asked").reading.chars().count(), LONGEST_READING);
        assert_eq!(beyond, Advice::default());
    }

    #[test]
    fn the_time_to_replace_is_counted_from_the_key_not_from_when_it_was_shown() {
        // Arrange: 変換を始めた打鍵を入力先に反映するのに、時間がかかった。
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare ");
        let shown = 1000 + LATE_ANSWER_MS - 10;
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000, shown).ask.expect("asked");

        // Act: 反映してから 20 ミリ秒後に答えが届く。打鍵からは、置き換えてよい時間を過ぎている。
        let answered = suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", shown + 20);

        // Assert
        assert_eq!(answered, None);
        assert_eq!(simulator.text, "今日は晴れ");
    }

    #[test]
    fn an_answer_found_after_a_slow_key_does_not_replace_the_conversion() {
        // Arrange: 答えは届いているが、直前の文章を読むのが変換を始めた後になり、その間に時間が過ぎた。
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked");
        suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1010);
        simulator.run(" ");

        // Act
        let late = suggestions.after_key(&mut simulator.engine, "", 2000, 2001 + LATE_ANSWER_MS);

        // Assert
        assert_eq!(late, Advice::default());
        assert_eq!(simulator.text, "今日は晴れ");
    }

    #[test]
    fn cleared_suggestions_forget_the_answers() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");
        let first = suggestions.after_key(&mut simulator.engine, "", 1000, 1000).ask.expect("asked");
        suggestions.answered(&mut simulator.engine, first.id, "京は腫れ", 1010);

        // Act
        suggestions.clear();
        let again = suggestions.after_key(&mut simulator.engine, "", 1100, 1100).ask.expect("asked again");

        // Assert: 前の依頼への答えが遅れて届いても、番号が違うので捨てられる。
        assert_ne!(again.id, first.id);
    }
}
