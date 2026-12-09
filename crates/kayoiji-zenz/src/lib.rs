//! ニューラルかな漢字変換のモデル (zenz) で、辞書の変換から 1 つを選ぶ。
//!
//! モデルの使い方は azooKey の Zenzai に合わせてある。辞書で作った変換 (下書き) をモデルに読ませ、
//! モデルが別の文字を選ぶ所があれば、そこまでの表記を制約にして下書きを選び直す。モデルに文を
//! 作らせないので、読みと合わない表記は出ない。
//!
//! 制約に合う下書きは、渡された辞書の変換の中から探す。ラティス全体からは探さないので、
//! 直す所が 2 つ以上ある長い文では、Zenzai より下書きが見つかりにくい。

use std::ffi::{c_char, CStr};
use std::io;
use std::num::NonZeroU32;
use std::path::Path;
use std::pin::pin;
use std::time::{Duration, Instant};

use kayoiji_core::converter::{is_kanji, Conversion};
use kayoiji_core::kana::to_katakana;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::kv_overrides::ParamOverrideValue;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::token::LlamaToken;

pub use llama_cpp_2::llama_backend::LlamaBackend;
pub use llama_cpp_2::model::LlamaModel;

/// zenz-v3 の入力の書式。`<左文脈の印><左文脈><読みの印><カタカナの読み><出力の印><表記>`。
const INPUT_TAG: char = '\u{EE00}';
const OUTPUT_TAG: char = '\u{EE01}';
const CONTEXT_TAG: char = '\u{EE02}';
/// 表記の終わりにモデルが出すトークン。ファイルのメタデータは別のトークン (`<s>`) を終端としているので、
/// llama.cpp が返す終端のトークンは使えない。
const END: &str = "</s>";
/// 左文脈としてモデルに渡す文字数 (末尾から)。Zenzai の既定。
const CONTEXT_CHARS: usize = 40;
/// zenz のファイルは、前処理の種類に azooKey の llama.cpp だけが知っている名前 (`gpt2-small-japanese-char`) を
/// 書いている。本家の llama.cpp はその名前では読み込めない。azooKey の側の処理は本家の `gpt-2` と同じなので、読み替える。
const TOKENIZER_KEY: &CStr = c"tokenizer.ggml.pre";
const TOKENIZER: [c_char; 128] = {
    let name = b"gpt-2";
    let mut value = [0; 128];
    let mut index = 0;
    while index < name.len() {
        value[index] = name[index] as c_char;
        index += 1;
    }
    value
};
/// モデルが扱える長さ。これより長くなる読みは、選べない (`io::ErrorKind::InvalidInput`)。
const CONTEXT_TOKENS: u32 = 1024;

/// 入力メソッドで使う時に、モデルに下書きを読ませる回数の上限。ほとんどの読みは 1 回か 2 回で終わる。
pub const REVIEW_LIMIT: usize = 10;
/// 入力メソッドで使う時に、モデルが選んだ変換に許す、辞書だけの変換からのコストの増加。
///
/// モデルは、辞書に 1 語で入っている珍しい語を、ありふれた文字で始まる別の区切りに直してしまうことがある
/// (「二要素認証」を「に要素認証」)。そういう変換は、辞書のコストが大きく上がる。
pub const MAX_COST_GAP: i32 = 3000;
/// 短い読みの同音異義語を比べる。長い文は今の読みだけでも判断できることが多く、全文の採点も重い。
const CONTEXT_RERANK_CHARS: usize = 16;
const CONTEXT_RERANK_CHOICES: usize = 6;
/// 文脈が増やした対数確率を足しても、文脈つきの点数が低すぎる候補には変えない。
const CONTEXT_GAIN_WEIGHT: f64 = 2.5;
const CONTEXT_SCORE_GAP: f64 = 1.0;
const CONTEXT_CHANGE_MARGIN: f64 = 0.25;

/// llama.cpp を使えるようにする。`verbose` でなければ、llama.cpp のログを捨てる。
pub fn backend(verbose: bool) -> io::Result<LlamaBackend> {
    let mut backend = LlamaBackend::init().map_err(io::Error::other)?;
    if !verbose {
        backend.void_logs();
    }
    Ok(backend)
}

/// モデルを読み込む。`gpu_layers` は GPU に載せる層の数で、0 なら CPU だけで計算する。
pub fn load_model(backend: &LlamaBackend, path: &Path, gpu_layers: u32) -> io::Result<LlamaModel> {
    // 無いファイルを渡すと、デバッグビルドの llama-cpp-2 はパニックする。
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{}: no such model", path.display())));
    }
    let mut params = pin!(LlamaModelParams::default().with_n_gpu_layers(gpu_layers));
    params.as_mut().append_kv_override(TOKENIZER_KEY, ParamOverrideValue::Str(TOKENIZER));
    LlamaModel::load_from_file(backend, path, &params).map_err(io::Error::other)
}

/// モデルに読ませる、表記の手前までのトークン。
pub struct Prompt(Vec<LlamaToken>);

pub struct Session<'a> {
    model: &'a LlamaModel,
    context: LlamaContext<'a>,
    /// モデルに入っているトークン。次の計算と共通する先頭の部分は、計算し直さない。
    cached: Vec<LlamaToken>,
    end: LlamaToken,
}

/// 下書きをモデルに読ませた結果。
enum Review {
    /// どの位置でも、モデルが最も確からしいとした文字が下書きと同じだった。
    Pass,
    /// モデルは `constraint` で始まる表記を選んだ。`exact` なら、表記は `constraint` で終わる。
    /// `agreed` は、下書きとモデルが一致した先頭のトークン。
    Fix {
        agreed: Vec<LlamaToken>,
        constraint: Vec<u8>,
        exact: bool,
    },
}

impl<'a> Session<'a> {
    pub fn new(backend: &LlamaBackend, model: &'a LlamaModel, threads: i32) -> io::Result<Self> {
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(CONTEXT_TOKENS))
            .with_n_batch(CONTEXT_TOKENS)
            .with_n_threads(threads)
            .with_n_threads_batch(threads);
        let [end] = model.vocab().tokenize(END.as_bytes(), false, true)[..] else {
            return Err(io::Error::other("the model has no token for the end of the output"));
        };
        Ok(Self {
            model,
            context: model.new_context(backend, params).map_err(io::Error::other)?,
            cached: Vec::new(),
            end,
        })
    }

    /// 前の計算を、次の計算に使い回さないようにする。時間を測る時に、文ごとに同じ条件にするために使う。
    pub fn forget(&mut self) {
        self.cached.clear();
    }

    fn tokenize(&self, text: &str, add_special: bool) -> Vec<LlamaToken> {
        self.model.vocab().tokenize(normalize(text).as_bytes(), add_special, false)
    }

    /// `context` は読みの直前にある文章 (無ければ空)、`reading` はひらがなの読み。
    pub fn prompt(&self, context: &str, reading: &str) -> Prompt {
        let mut text = String::new();
        if !context.is_empty() {
            let skipped = context.chars().count().saturating_sub(CONTEXT_CHARS);
            text.push(CONTEXT_TAG);
            text.extend(context.chars().skip(skipped));
        }
        text.push(INPUT_TAG);
        text.push_str(&to_katakana(reading));
        text.push(OUTPUT_TAG);
        Prompt(self.tokenize(&text, true))
    }

    fn piece(&self, token: LlamaToken) -> Vec<u8> {
        self.model.vocab().token_to_piece(token, false, None)
    }

    fn bytes(&self, tokens: &[LlamaToken]) -> Vec<u8> {
        tokens.iter().flat_map(|&token| self.piece(token)).collect()
    }

    /// `tokens` を計算して、`logits_from` 番目以降のトークンの出力を読めるようにする。
    /// 戻り値は、計算し直さなかった先頭のトークンの数。`i` 番目の出力は `best_token(i - 戻り値)` で読む。
    fn decode(&mut self, tokens: &[LlamaToken], logits_from: usize) -> io::Result<usize> {
        if tokens.len() > CONTEXT_TOKENS as usize {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the input is longer than the model's context"));
        }
        let common = self.cached.iter().zip(tokens).take_while(|(a, b)| a == b).count();
        // 出力は計算した時にしか得られないので、出力が要る位置からは計算し直す。
        let keep = common.min(logits_from);
        // 失敗したら、モデルに何が入っているか分からない。次の計算は最初からやり直す。
        self.cached.clear();
        self.context.kv_cache_seq_rm(0, Some(keep as u32), None).map_err(io::Error::other)?;
        let mut batch = LlamaBatch::new(tokens.len() - keep, 1);
        for (index, &token) in tokens.iter().enumerate().skip(keep) {
            batch.add(token, index as i32, &[0], index >= logits_from).map_err(io::Error::other)?;
        }
        self.context.decode(&mut batch).map_err(io::Error::other)?;
        self.cached = tokens.to_vec();
        Ok(keep)
    }

    fn best_token(&self, batch_index: usize) -> LlamaToken {
        let logits = self.context.get_logits_ith(batch_index as i32);
        let (best, _) = logits
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .expect("the vocabulary is not empty");
        LlamaToken::new(best as i32)
    }

    /// 下書きの各トークンを、その直前までを読んだモデルが最も確からしいとするトークンと比べる。
    /// `agreed` は、前の下書きでモデルと一致した先頭のトークン。今度の下書きも同じトークンで始まるなら、
    /// その部分は比べ直さない。
    fn review(&mut self, prompt: &Prompt, draft: &str, agreed: &[LlamaToken]) -> io::Result<Review> {
        let draft_tokens = self.tokenize(draft, false);
        if draft_tokens.is_empty() {
            return Ok(Review::Pass);
        }
        let skip = if draft_tokens.starts_with(agreed) { agreed.len() } else { 0 };
        let first = prompt.0.len();
        let tokens = [&prompt.0[..], &draft_tokens].concat();
        // i 番目のトークンは i - 1 番目の出力と比べるので、最後のトークンは計算しなくてよい。
        let logits_from = first + skip - 1;
        if logits_from >= tokens.len() - 1 {
            return Ok(Review::Pass);
        }
        let keep = self.decode(&tokens[..tokens.len() - 1], logits_from)?;
        for index in first + skip..tokens.len() {
            let best = self.best_token(index - 1 - keep);
            if best == tokens[index] {
                continue;
            }
            let agreed = tokens[first..index].to_vec();
            let mut constraint = self.bytes(&agreed);
            let exact = best == self.end;
            if !exact {
                constraint.extend(self.piece(best));
            }
            return Ok(Review::Fix {
                agreed,
                constraint,
                exact,
            });
        }
        Ok(Review::Pass)
    }

    /// モデルだけで表記を作る。辞書を通さないので、読みと合わない表記が出ることがある。
    pub fn generate(&mut self, prompt: &Prompt, max_tokens: usize) -> io::Result<String> {
        let mut tokens = prompt.0.clone();
        while tokens.len() - prompt.0.len() < max_tokens {
            let last = tokens.len() - 1;
            let keep = self.decode(&tokens, last)?;
            let best = self.best_token(last - keep);
            if best == self.end {
                break;
            }
            tokens.push(best);
        }
        Ok(String::from_utf8_lossy(&self.bytes(&tokens[prompt.0.len()..])).into_owned())
    }

    /// 読みに対する表記の対数確率。表記がそこで終わる確率も含める。
    pub fn score(&mut self, prompt: &Prompt, surface: &str) -> io::Result<f64> {
        let first = prompt.0.len();
        let tokens = [&prompt.0[..], &self.tokenize(surface, false)].concat();
        let keep = self.decode(&tokens, first - 1)?;
        let mut total = 0.0;
        for index in first..=tokens.len() {
            let target = tokens.get(index).copied().unwrap_or(self.end);
            let logits = self.context.get_logits_ith((index - 1 - keep) as i32);
            let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max) as f64;
            let sum: f64 = logits.iter().map(|&logit| (logit as f64 - max).exp()).sum();
            total += logits[target.0 as usize] as f64 - max - sum.ln();
        }
        Ok(total)
    }
}

/// zenz の語彙には半角の空白が無い。Zenzai と同じく、全角の空白に読み替える。
fn normalize(text: &str) -> String {
    text.replace(' ', "\u{3000}").replace('\n', "")
}

/// 下書きを直していった経過。
pub struct Trace {
    /// モデルに読ませた回数ごとの、その時点の変換と、そこまでにかかった時間。先頭は、辞書だけの変換。
    pub steps: Vec<(String, Duration)>,
    pub end: End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// モデルが下書きを認めた。
    Passed,
    /// 回数の上限まで直した。最後の下書きは、モデルに読ませていない。
    Limit,
    /// 制約に合う変換が、渡された変換の中に無かった。
    NoDraft,
}

impl Trace {
    /// モデルに読ませる回数を `limit` に抑えた時の変換と、かかった時間。
    pub fn at(&self, limit: usize) -> &(String, Duration) {
        &self.steps[limit.min(self.steps.len() - 1)]
    }

    /// 最後の変換。
    pub fn surface(&self) -> &str {
        &self.steps[self.steps.len() - 1].0
    }
}

/// 辞書の変換 `conversions` (コストの小さい順、1 つ以上) の先頭を下書きにして、モデルが認めるまで選び直す。
/// モデルに読ませるのは `limit` 回まで。
pub fn refine(session: &mut Session, prompt: &Prompt, conversions: &[Conversion], limit: usize) -> io::Result<Trace> {
    let started = Instant::now();
    let mut draft = conversions[0].surface.clone();
    let mut steps = vec![(draft.clone(), Duration::ZERO)];
    let mut agreed = Vec::new();
    let mut end = End::Limit;
    for _ in 0..limit {
        let (constraint, exact) = match session.review(prompt, &draft, &agreed)? {
            Review::Pass => {
                end = End::Passed;
                steps.push((draft.clone(), started.elapsed()));
                break;
            }
            Review::Fix {
                agreed: tokens,
                constraint,
                exact,
            } => {
                agreed = tokens;
                (constraint, exact)
            }
        };
        let Some(conversion) = satisfying(conversions, &constraint, exact) else {
            end = End::NoDraft;
            steps.push((draft.clone(), started.elapsed()));
            break;
        };
        draft = conversion.surface.clone();
        steps.push((draft.clone(), started.elapsed()));
    }
    Ok(Trace { steps, end })
}

/// コストの小さい順に並んだ変換から、表記が `constraint` で始まる (`exact` なら一致する) 最初のもの。
fn satisfying<'a>(conversions: &'a [Conversion], constraint: &[u8], exact: bool) -> Option<&'a Conversion> {
    conversions.iter().find(|conversion| {
        let surface = normalize(&conversion.surface);
        if exact {
            surface.as_bytes() == constraint
        } else {
            surface.as_bytes().starts_with(constraint)
        }
    })
}

/// 入力メソッドで使う選び方。辞書とのコスト差を抑え、短い読みは直前の文が後押しする候補も比べる。
/// `conversions` はコストの小さい順で、1 つ以上。
pub fn choose<'a>(
    session: &mut Session,
    context: &str,
    reading: &str,
    conversions: &'a [Conversion],
) -> io::Result<&'a Conversion> {
    let prompt = session.prompt(context, reading);
    let trace = refine(session, &prompt, conversions, REVIEW_LIMIT)?;
    let draft = guarded(conversions, trace.surface());
    if context.trim().is_empty() || reading.chars().count() > CONTEXT_RERANK_CHARS {
        return Ok(draft);
    }
    let max_cost = conversions[0].cost + MAX_COST_GAP;
    let mut choices: Vec<&Conversion> = conversions.iter()
        .take_while(|candidate| candidate.cost <= max_cost)
        // かな表記への変更は下書きの選び直しに任せる。ここでは同音の語を見分ける。
        .filter(|candidate| candidate.surface.chars().any(is_kanji))
        .take(CONTEXT_RERANK_CHOICES)
        .collect();
    if !choices.contains(&draft) {
        choices.push(draft);
    }
    if choices.len() < 2 {
        return Ok(draft);
    }

    let mut scores: Vec<_> = choices.into_iter()
        .map(|choice| session.score(&prompt, &choice.surface).map(|score| (choice, score)))
        .collect::<io::Result<_>>()?;
    let best_context_score = scores.iter().map(|(_, score)| *score).fold(f64::NEG_INFINITY, f64::max);
    let minimum = best_context_score - CONTEXT_SCORE_GAP;
    scores.retain(|&(choice, score)| choice == draft || score >= minimum);
    if scores.len() < 2 {
        return Ok(draft);
    }

    let neutral = session.prompt("", reading);
    let mut best = draft;
    let mut best_score = f64::NEG_INFINITY;
    let mut draft_score = f64::NEG_INFINITY;
    for (choice, context_score) in scores {
        let neutral_score = session.score(&neutral, &choice.surface)?;
        let score = contextual_score(context_score, neutral_score, choice.cost);
        if choice == draft {
            draft_score = score;
        }
        if context_score >= minimum && context_score > neutral_score && score > best_score {
            best = choice;
            best_score = score;
        }
    }
    Ok(if best_score > draft_score + CONTEXT_CHANGE_MARGIN { best } else { draft })
}

fn contextual_score(context: f64, neutral: f64, cost: i32) -> f64 {
    // もともと出やすい表記に埋もれないよう、直前の文で増えた対数確率も足す。
    context + CONTEXT_GAIN_WEIGHT * (context - neutral) - f64::from(cost) / 5000.0
}

/// `surface` の変換を返す。辞書だけの変換 (先頭) よりコストが `MAX_COST_GAP` を超えて高ければ、先頭を返す。
fn guarded<'a>(conversions: &'a [Conversion], surface: &str) -> &'a Conversion {
    let first = &conversions[0];
    conversions
        .iter()
        .find(|conversion| conversion.surface == surface)
        .filter(|conversion| conversion.cost - first.cost <= MAX_COST_GAP)
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conversion(surface: &str, cost: i32) -> Conversion {
        Conversion {
            surface: surface.to_string(),
            cost,
        }
    }

    #[test]
    fn the_cheapest_conversion_that_starts_with_the_constraint_is_the_next_draft() {
        // Arrange
        let conversions = [
            conversion("公園で公園を聞く", 1000),
            conversion("公演で公園を聞く", 2000),
            conversion("公演で公演を聞く", 3000),
        ];

        // Act
        let prefixed = satisfying(&conversions, "公演".as_bytes(), false);
        let whole = satisfying(&conversions, "公演で公演を聞く".as_bytes(), true);
        let part_as_whole = satisfying(&conversions, "公演".as_bytes(), true);
        let missing = satisfying(&conversions, "講演".as_bytes(), false);

        // Assert
        assert_eq!(prefixed.map(|c| c.surface.as_str()), Some("公演で公園を聞く"));
        assert_eq!(whole.map(|c| c.surface.as_str()), Some("公演で公演を聞く"));
        assert_eq!(part_as_whole, None);
        assert_eq!(missing, None);
    }

    #[test]
    fn a_choice_that_costs_much_more_than_the_dictionary_conversion_is_not_used() {
        // Arrange
        let conversions = [
            conversion("二要素認証", 3000),
            conversion("二要素人証", 6000),
            conversion("に要素認証", 6001),
        ];

        // Act / Assert
        assert_eq!(guarded(&conversions, "二要素人証").surface, "二要素人証");
        assert_eq!(guarded(&conversions, "に要素認証").surface, "二要素認証");
        assert_eq!(guarded(&conversions, "二要素認証").surface, "二要素認証");
    }

    /// 実際のモデルを通す。`KAYOIJI_ZENZ_MODEL` に gguf のファイルを絶対パスで渡す。
    /// 本家の llama.cpp で読み込むための読み替え (`TOKENIZER`) と、終端のトークン (`END`) を確かめる。
    #[test]
    #[ignore = "needs the model file"]
    fn the_model_converts_and_stops_at_the_end_of_the_reading() {
        // Arrange
        let path = std::env::var("KAYOIJI_ZENZ_MODEL").expect("KAYOIJI_ZENZ_MODEL is set");
        let backend = backend(false).unwrap();
        let model = load_model(&backend, Path::new(&path), 0).unwrap();
        let mut session = Session::new(&backend, &model, 4).unwrap();
        let prompt = session.prompt("", "はしをわたる");
        let conversions = [conversion("箸を渡る", 5000), conversion("橋を渡る", 5500), conversion("端を渡る", 9000)];

        // Act
        let generated = session.generate(&prompt, 32).unwrap();
        let review = session.review(&prompt, "箸を渡る", &[]).unwrap();
        let chosen = choose(&mut session, "", "はしをわたる", &conversions).unwrap();

        // Assert
        assert_eq!(generated, "橋を渡る");
        let Review::Fix { constraint, exact, .. } = review else {
            panic!("the model accepted a wrong draft");
        };
        assert_eq!(String::from_utf8(constraint).unwrap(), "橋");
        assert!(!exact);
        assert_eq!(chosen.surface, "橋を渡る");
    }
}
