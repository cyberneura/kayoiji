//! 変換の先頭の候補を、言語モデルで選び直す段取り。
//!
//! 言語モデルは別のプロセスで動き、答えは後から届く。打鍵は答えを待たない。
//!
//! - かなを入力している間に、読みと辞書の変換を言語モデルに渡しておく。変換を始めた時に答えが届いていれば、
//!   表示する前に置き換えるので、先頭の候補が後から変わることは無い
//! - 届いていなければ、辞書だけの変換を表示する。答えが届いた時に、利用者がまだ何も打鍵しておらず、変換を始めてから
//!   `LATE_ANSWER_MS` の内なら置き換える。それより遅い答えは使わない。利用者が読んでいる途中の変換を変えないため

use std::collections::VecDeque;

use crate::converter::Conversion;
use crate::engine::{Engine, Output};

/// 言語モデルに渡す、辞書の変換の上位の数。答えは、この中から選ばれる。
pub const CHOICES: usize = 100;
/// 変換を始めてから、遅れて届いた答えで置き換えてよい時間。
const LATE_ANSWER_MS: u64 = 200;
/// 覚えておく答えの数。打ち直して同じ読みに戻った時に、頼み直さずに済む。
const KEPT_ANSWERS: usize = 8;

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

#[derive(Default)]
pub struct Suggestions {
    last_id: u64,
    /// 最後に頼んだ依頼。言語モデルは、処理中に溜まった依頼のうち最後の 1 つにしか答えない。
    asked: Option<Asked>,
    /// 届いた答え。新しいものが後ろ。
    answers: VecDeque<Answered>,
    /// 答えを待っている変換を始めた時刻。
    waiting_since: Option<u64>,
}

impl Suggestions {
    /// 打鍵をエンジンに渡した後に呼ぶ。`context` は、読みの直前にある文章 (分からなければ空)。
    pub fn after_key(&mut self, engine: &mut Engine, context: &str, now_ms: u64) -> Advice {
        self.waiting_since = None;
        let Some(choices) = engine.conversion_choices(CHOICES) else {
            return Advice::default();
        };
        // 変換が 1 つしか無ければ、選び直すものが無い。
        if choices.conversions.len() < 2 {
            return Advice::default();
        }
        if let Some(answer) = self.answers.iter().find(|answer| answer.reading == choices.reading && answer.context == context) {
            let output = choices
                .converting
                .then(|| engine.prefer_conversion(&choices.reading, &answer.surface, CHOICES))
                .flatten();
            return Advice { ask: None, output };
        }
        if choices.converting {
            self.waiting_since = Some(now_ms);
        }
        if self.asked.as_ref().is_some_and(|asked| asked.reading == choices.reading && asked.context == context) {
            return Advice::default();
        }
        self.last_id += 1;
        self.asked = Some(Asked {
            id: self.last_id,
            reading: choices.reading.clone(),
            context: context.to_string(),
        });
        Advice {
            ask: Some(Ask {
                id: self.last_id,
                reading: choices.reading,
                context: context.to_string(),
                conversions: choices.conversions,
            }),
            output: None,
        }
    }

    /// 言語モデルの答えが届いた時に呼ぶ。変換を置き換えたら、入力先に反映する内容を返す。
    pub fn answered(&mut self, engine: &mut Engine, id: u64, surface: &str, now_ms: u64) -> Option<Output> {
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
        let since = self.waiting_since.take()?;
        if now_ms.saturating_sub(since) > LATE_ANSWER_MS {
            return None;
        }
        engine.prefer_conversion(&asked.reading, surface, CHOICES)
    }

    /// 覚えている答えと、待っている依頼を捨てる。言語モデルを止めた時に呼ぶ。
    pub fn clear(&mut self) {
        *self = Self {
            last_id: self.last_id,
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
        let typing = suggestions.after_key(&mut simulator.engine, "", 1000);
        let ask = typing.ask.expect("asked while typing");
        let answered = suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1020);
        simulator.run(" ");
        let converting = suggestions.after_key(&mut simulator.engine, "", 1100);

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
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000).ask.expect("asked");
        simulator.run(" ");

        // Act
        let converting = suggestions.after_key(&mut simulator.engine, "", 1100);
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
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000).ask.expect("asked");
        simulator.run(" ");
        suggestions.after_key(&mut simulator.engine, "", 1100);

        // Act
        let late = suggestions.answered(&mut simulator.engine, ask.id, "京は腫れ", 1101 + LATE_ANSWER_MS);
        let shown = simulator.text.clone();
        // かなに戻して、変換し直す。
        simulator.run("{bs} ");
        let next = suggestions.after_key(&mut simulator.engine, "", 5000);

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
        let ask = suggestions.after_key(&mut simulator.engine, "", 1000).ask.expect("asked at the conversion");
        simulator.run("{right}");
        suggestions.after_key(&mut simulator.engine, "", 1050);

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
        let earlier = suggestions.after_key(&mut simulator.engine, "", 1000).ask.expect("asked");
        simulator.run("hare");
        let later = suggestions.after_key(&mut simulator.engine, "", 1100).ask.expect("asked again");
        simulator.run(" ");
        suggestions.after_key(&mut simulator.engine, "", 1200);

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
        let first = suggestions.after_key(&mut simulator.engine, "", 1000).ask.expect("asked");
        suggestions.answered(&mut simulator.engine, first.id, "京は腫れ", 1010);

        // Act
        let again = suggestions.after_key(&mut simulator.engine, "あしたは雨。", 1100);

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
        assert_eq!(suggestions.after_key(&mut simulator.engine, "", 0), Advice::default());
        // 「ゆび」の変換は「指」しか無い。
        simulator.run("yubi");
        assert_eq!(simulator.engine.conversion_choices(CHOICES).expect("choices").conversions.len(), 1);
        assert_eq!(suggestions.after_key(&mut simulator.engine, "", 10), Advice::default());
    }

    #[test]
    fn cleared_suggestions_forget_the_answers() {
        // Arrange
        let mut simulator = simulator_with(false);
        let mut suggestions = Suggestions::default();
        simulator.run("kyouhahare");
        let first = suggestions.after_key(&mut simulator.engine, "", 1000).ask.expect("asked");
        suggestions.answered(&mut simulator.engine, first.id, "京は腫れ", 1010);

        // Act
        suggestions.clear();
        let again = suggestions.after_key(&mut simulator.engine, "", 1100).ask.expect("asked again");

        // Assert: 前の依頼への答えが遅れて届いても、番号が違うので捨てられる。
        assert_ne!(again.id, first.id);
    }
}
