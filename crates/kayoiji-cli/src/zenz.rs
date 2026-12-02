//! ニューラルかな漢字変換のモデル (zenz) を、辞書だけの変換と比べる。
//!
//! モデルの使い方は azooKey の Zenzai に合わせてある。辞書で作った変換 (下書き) をモデルに読ませ、
//! モデルが別の文字を選ぶ所があれば、そこまでの表記を制約にして下書きを選び直す。モデルに文を
//! 作らせないので、読みと合わない表記は出ない。
//!
//! 制約に合う下書きは、辞書の変換の上位 (`--candidates`) から探す。ラティス全体からは探さないので、
//! 直す所が 2 つ以上ある長い文では、Zenzai より下書きが見つかりにくい。

use std::ffi::{c_char, CStr};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kayoiji_core::converter::{Conversion, Converter};
use kayoiji_core::dict::Dictionary;
use kayoiji_core::kana::{to_hiragana, to_katakana};
use kayoiji_core::resources::DICTIONARY_FILE;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::kv_overrides::ParamOverrideValue;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::token::LlamaToken;
use serde::Deserialize;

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
/// 辞書のコストとモデルの対数確率を足し合わせる時の、コストの単位。重み 1 は、コスト 500 を対数確率 1 と同じに扱う。
const COST_UNIT: f64 = 500.0;
/// 足し合わせの重みと、モデルに許すコストの増加。どの値が良いかを見るために、まとめて試す。
const WEIGHTS: [f64; 7] = [0.0, 0.05, 0.1, 0.2, 0.3, 0.5, 1.0];
const COST_GAPS: [i32; 6] = [500, 1000, 2000, 3000, 5000, i32::MAX];
/// モデルが扱える長さ。これより長くなる文は、評価から外す。
const CONTEXT_TOKENS: u32 = 1024;

pub struct Options {
    pub raw: PathBuf,
    pub model: PathBuf,
    pub gpu_layers: u32,
    pub threads: i32,
    /// モデルに下書きを読ませる回数の上限。
    pub limit: usize,
    /// 下書きを探す、辞書の変換の上位の数。
    pub candidates: usize,
    /// モデルの点数で並べ替える、辞書の変換の上位の数。
    pub rerank: usize,
    /// 並べ替えで、辞書のコストに掛ける重み。
    pub weight: f64,
    pub examples: usize,
    pub verbose: bool,
}

pub fn run(data: &Path, options: &Options, reading: Option<&str>, context: &str) -> io::Result<()> {
    if options.candidates == 0 || options.rerank == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--candidates and --rerank must be at least 1",
        ));
    }
    let converter = Converter::new(Arc::new(Dictionary::open(&data.join(DICTIONARY_FILE))?));

    let mut backend = LlamaBackend::init().map_err(io::Error::other)?;
    if !options.verbose {
        backend.void_logs();
    }
    let started = Instant::now();
    let model = load_model(&backend, &options.model, options.gpu_layers)?;
    let mut session = Session::new(&backend, &model, options.threads)?;
    // 初回の計算には、GPU の準備の時間が入る。測る前に済ませておく。
    session.generate(&session.prompt("", "あ"), 4)?;
    println!(
        "model: {} ({:.0} MB, {:.1}M parameters), gpu layers {}, threads {}, loaded in {:.0} ms",
        options.model.display(),
        model.size() as f64 / 1e6,
        model.n_params() as f64 / 1e6,
        options.gpu_layers,
        options.threads,
        started.elapsed().as_secs_f64() * 1e3
    );

    if let Some(reading) = reading {
        return show(&converter, &mut session, options, reading, context);
    }
    let ajimee = ajimee_items(&options.raw.join("ajimee/evaluation_items.json"))?;
    evaluate("AJIMEE-Bench", &converter, &mut session, options, &ajimee)?;
    let mozc = mozc_items(&options.raw.join("mozc/evaluation.tsv"))?;
    evaluate(
        "Mozc's evaluation sentences with an expected first candidate",
        &converter,
        &mut session,
        options,
        &mozc,
    )
}

fn load_model(backend: &LlamaBackend, path: &Path, gpu_layers: u32) -> io::Result<LlamaModel> {
    if !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{}: no such model (run scripts/fetch-zenz.sh)",
                path.display()
            ),
        ));
    }
    let mut params = pin!(LlamaModelParams::default().with_n_gpu_layers(gpu_layers));
    params
        .as_mut()
        .append_kv_override(TOKENIZER_KEY, ParamOverrideValue::Str(TOKENIZER));
    LlamaModel::load_from_file(backend, path, &params).map_err(io::Error::other)
}

struct Session<'a> {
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
    fn new(backend: &LlamaBackend, model: &'a LlamaModel, threads: i32) -> io::Result<Self> {
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(CONTEXT_TOKENS))
            .with_n_batch(CONTEXT_TOKENS)
            .with_n_threads(threads)
            .with_n_threads_batch(threads);
        let [end] = model.vocab().tokenize(END.as_bytes(), false, true)[..] else {
            return Err(io::Error::other(
                "the model has no token for the end of the output",
            ));
        };
        Ok(Self {
            model,
            context: model
                .new_context(backend, params)
                .map_err(io::Error::other)?,
            cached: Vec::new(),
            end,
        })
    }

    fn tokenize(&self, text: &str, add_special: bool) -> Vec<LlamaToken> {
        self.model
            .vocab()
            .tokenize(normalize(text).as_bytes(), add_special, false)
    }

    fn prompt(&self, context: &str, reading: &str) -> Vec<LlamaToken> {
        let mut text = String::new();
        if !context.is_empty() {
            let skipped = context.chars().count().saturating_sub(CONTEXT_CHARS);
            text.push(CONTEXT_TAG);
            text.extend(context.chars().skip(skipped));
        }
        text.push(INPUT_TAG);
        text.push_str(&to_katakana(reading));
        text.push(OUTPUT_TAG);
        self.tokenize(&text, true)
    }

    fn piece(&self, token: LlamaToken) -> Vec<u8> {
        self.model.vocab().token_to_piece(token, false, None)
    }

    fn bytes(&self, tokens: &[LlamaToken]) -> Vec<u8> {
        tokens.iter().flat_map(|&token| self.piece(token)).collect()
    }

    /// `tokens` を計算して、`logits_from` 番目以降のトークンの出力を読めるようにする。
    /// 戻り値は、計算し直さなかった先頭のトークンの数。`i` 番目の出力は `logits(i - 戻り値)` で読む。
    fn decode(&mut self, tokens: &[LlamaToken], logits_from: usize) -> io::Result<usize> {
        if tokens.len() > CONTEXT_TOKENS as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the input is longer than the model's context",
            ));
        }
        let common = self
            .cached
            .iter()
            .zip(tokens)
            .take_while(|(a, b)| a == b)
            .count();
        // 出力は計算した時にしか得られないので、出力が要る位置からは計算し直す。
        let keep = common.min(logits_from);
        self.context
            .kv_cache_seq_rm(0, Some(keep as u32), None)
            .map_err(io::Error::other)?;
        let mut batch = LlamaBatch::new(tokens.len() - keep, 1);
        for (index, &token) in tokens.iter().enumerate().skip(keep) {
            batch
                .add(token, index as i32, &[0], index >= logits_from)
                .map_err(io::Error::other)?;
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
    fn review(
        &mut self,
        prompt: &[LlamaToken],
        draft: &str,
        agreed: &[LlamaToken],
    ) -> io::Result<Review> {
        let draft_tokens = self.tokenize(draft, false);
        if draft_tokens.is_empty() {
            return Ok(Review::Pass);
        }
        let skip = if draft_tokens.starts_with(agreed) {
            agreed.len()
        } else {
            0
        };
        let first = prompt.len();
        let tokens = [prompt, &draft_tokens].concat();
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
    fn generate(&mut self, prompt: &[LlamaToken], max_tokens: usize) -> io::Result<String> {
        let mut tokens = prompt.to_vec();
        while tokens.len() - prompt.len() < max_tokens {
            let last = tokens.len() - 1;
            let keep = self.decode(&tokens, last)?;
            let best = self.best_token(last - keep);
            if best == self.end {
                break;
            }
            tokens.push(best);
        }
        Ok(String::from_utf8_lossy(&self.bytes(&tokens[prompt.len()..])).into_owned())
    }

    /// 読みに対する表記の対数確率。表記がそこで終わる確率も含める。
    fn score(&mut self, prompt: &[LlamaToken], surface: &str) -> io::Result<f64> {
        let first = prompt.len();
        let tokens = [prompt, &self.tokenize(surface, false)].concat();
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
struct Trace {
    /// モデルに読ませた回数ごとの、その時点の変換。先頭は、辞書だけの変換。
    steps: Vec<(String, Duration)>,
    end: End,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// モデルが下書きを認めた。
    Passed,
    /// 回数の上限まで直した。最後の下書きは、モデルに読ませていない。
    Limit,
    /// 制約に合う変換が、辞書の変換の上位に無かった。
    NoDraft,
}

impl Trace {
    /// モデルに読ませる回数を `limit` に抑えた時の変換と、かかった時間。
    fn at(&self, limit: usize) -> &(String, Duration) {
        &self.steps[limit.min(self.steps.len() - 1)]
    }
}

fn refine(
    session: &mut Session,
    prompt: &[LlamaToken],
    conversions: &[Conversion],
    limit: usize,
) -> io::Result<Trace> {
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
fn satisfying<'a>(
    conversions: &'a [Conversion],
    constraint: &[u8],
    exact: bool,
) -> Option<&'a Conversion> {
    conversions.iter().find(|conversion| {
        let surface = normalize(&conversion.surface);
        if exact {
            surface.as_bytes() == constraint
        } else {
            surface.as_bytes().starts_with(constraint)
        }
    })
}

/// 辞書の変換それぞれの、モデルの対数確率。
fn scores(
    session: &mut Session,
    prompt: &[LlamaToken],
    conversions: &[Conversion],
) -> io::Result<Vec<f64>> {
    conversions
        .iter()
        .map(|conversion| session.score(prompt, &conversion.surface))
        .collect()
}

/// モデルの対数確率から、辞書のコストを `weight` の重みで引いた値が最も大きい変換の位置。
/// `weight` が 0 なら、モデルだけで選ぶ。
fn best_scored(conversions: &[Conversion], scores: &[f64], weight: f64) -> usize {
    let combined =
        |index: usize| scores[index] - weight * conversions[index].cost as f64 / COST_UNIT;
    (0..scores.len())
        .max_by(|&a, &b| combined(a).total_cmp(&combined(b)))
        .expect("there is at least one conversion")
}

/// 1 つの読みを変換して、経過を表示する。
fn show(
    converter: &Converter,
    session: &mut Session,
    options: &Options,
    reading: &str,
    context: &str,
) -> io::Result<()> {
    let reading = to_hiragana(reading);
    let started = Instant::now();
    let conversions = converter.convert(&reading, options.candidates);
    let dictionary_time = started.elapsed();
    if conversions.is_empty() {
        return Err(io::Error::other(
            "the dictionary has no conversion for the reading",
        ));
    }
    println!(
        "dictionary        {}  ({} candidates in {:.1} ms)",
        conversions[0].surface,
        conversions.len(),
        milliseconds(dictionary_time)
    );
    let prompt = session.prompt(context, &reading);
    session.cached.clear();
    let trace = refine(session, &prompt, &conversions, options.limit)?;
    for (index, (surface, elapsed)) in trace.steps.iter().enumerate().skip(1) {
        println!(
            "review {index:<2}         {surface}  ({:.1} ms)",
            milliseconds(*elapsed)
        );
    }
    println!(
        "                  {}",
        match trace.end {
            End::Passed => "the model accepted the draft",
            End::Limit => "stopped at the limit of reviews",
            End::NoDraft => "no dictionary candidate satisfies the model's choice",
        }
    );
    session.cached.clear();
    let started = Instant::now();
    let top = &conversions[..options.rerank.min(conversions.len())];
    let scores = scores(session, &prompt, top)?;
    println!(
        "rerank            {}  ({:.1} ms)",
        top[best_scored(top, &scores, 0.0)].surface,
        milliseconds(started.elapsed())
    );
    println!(
        "rerank + cost     {}  (weight {})",
        top[best_scored(top, &scores, options.weight)].surface,
        options.weight
    );
    session.cached.clear();
    let started = Instant::now();
    let generated = session.generate(&prompt, reading.chars().count() + 8)?;
    println!(
        "model alone       {generated}  ({:.1} ms)",
        milliseconds(started.elapsed())
    );
    Ok(())
}

struct Item {
    reading: String,
    context: String,
    expected: Vec<String>,
}

impl Item {
    fn is_expected(&self, surface: &str) -> bool {
        let surface = half_width(surface);
        self.expected
            .iter()
            .any(|expected| half_width(expected) == surface)
    }
}

#[derive(Deserialize)]
struct AjimeeItem {
    context_text: String,
    input: String,
    expected_output: Vec<String>,
}

fn ajimee_items(path: &Path) -> io::Result<Vec<Item>> {
    let items: Vec<AjimeeItem> =
        serde_json::from_reader(BufReader::new(open(path)?)).map_err(io::Error::other)?;
    Ok(items
        .into_iter()
        .map(|item| Item {
            reading: to_hiragana(&item.input),
            context: item.context_text,
            expected: item.expected_output,
        })
        .collect())
}

/// Mozc の評価データのうち、先頭の候補として期待する表記が書いてある行。Mozc 自身が失敗する行も含む。
fn mozc_items(path: &Path) -> io::Result<Vec<Item>> {
    let mut items = Vec::new();
    for line in BufReader::new(open(path)?).lines() {
        let line = line?;
        let fields: Vec<&str> = line.split('\t').collect();
        let [status, input, _, "Conversion Expected", expected, ..] = fields[..] else {
            continue;
        };
        if status.starts_with('#') {
            continue;
        }
        items.push(Item {
            reading: input.to_string(),
            context: String::new(),
            expected: vec![expected.to_string()],
        });
    }
    Ok(items)
}

fn open(path: &Path) -> io::Result<File> {
    File::open(path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "{}: {error} (run scripts/fetch-data.sh and scripts/fetch-zenz.sh)",
                path.display()
            ),
        )
    })
}

#[derive(Default)]
struct Tally {
    correct: usize,
    times: Vec<Duration>,
}

impl Tally {
    fn add(&mut self, item: &Item, surface: &str, time: Duration) -> bool {
        let correct = item.is_expected(surface);
        self.correct += usize::from(correct);
        self.times.push(time);
        correct
    }

    fn print(&mut self, label: &str) {
        self.times.sort();
        let total = self.times.len();
        let at = |fraction: f64| {
            milliseconds(self.times[((total - 1) as f64 * fraction).round() as usize])
        };
        let mean = self
            .times
            .iter()
            .map(|time| milliseconds(*time))
            .sum::<f64>()
            / total as f64;
        println!(
            "  {label:<34} {:>4} of {total} ({:>5.1}%)   {mean:>7.1} {:>7.1} {:>7.1} {:>7.1}",
            self.correct,
            100.0 * self.correct as f64 / total as f64,
            at(0.5),
            at(0.95),
            at(1.0),
        );
    }
}

fn evaluate(
    title: &str,
    converter: &Converter,
    session: &mut Session,
    options: &Options,
    items: &[Item],
) -> io::Result<()> {
    let mut dictionary = Tally::default();
    let mut listed = 0;
    let mut one_review = Tally::default();
    let mut reviews = Tally::default();
    let mut reranked = Tally::default();
    let mut alone = Tally::default();
    let mut ends = [0; 3];
    let mut review_count = 0;
    // 辞書だけの変換とモデルで直した変換が食い違った文。(辞書が正しい, モデルが正しい) ごとに数える。
    let mut disagreements: Vec<(bool, bool, String)> = Vec::new();
    let mut skipped = 0;
    let mut too_long = 0;
    // モデルで直した変換の、辞書だけの変換からのコストの増加と、直す前後が正しいかどうか。
    let mut gaps: Vec<(i32, bool, bool)> = Vec::new();
    // 並べ替えの重みごとの正解数。
    let mut weighted = [0; WEIGHTS.len()];

    for item in items {
        let started = Instant::now();
        let conversions = converter.convert(&item.reading, options.candidates);
        let dictionary_time = started.elapsed();
        let Some(first) = conversions.first() else {
            skipped += 1;
            continue;
        };
        let prompt = session.prompt(&item.context, &item.reading);
        let top = &conversions[..options.rerank.min(conversions.len())];
        // 文ごとに、前の文の計算が残っていない状態から測る。
        let measured = (|| -> io::Result<_> {
            session.cached.clear();
            let trace = refine(session, &prompt, &conversions, options.limit)?;
            session.cached.clear();
            let started = Instant::now();
            let scores = scores(session, &prompt, top)?;
            let rerank_time = started.elapsed();
            session.cached.clear();
            let started = Instant::now();
            let generated = session.generate(&prompt, item.reading.chars().count() + 8)?;
            Ok((trace, scores, rerank_time, generated, started.elapsed()))
        })();
        let (trace, scores, rerank_time, generated, generate_time) = match measured {
            Ok(measured) => measured,
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                too_long += 1;
                continue;
            }
            Err(error) => return Err(error),
        };

        let dictionary_correct = dictionary.add(item, &first.surface, dictionary_time);
        listed += usize::from(
            conversions
                .iter()
                .any(|conversion| item.is_expected(&conversion.surface)),
        );
        ends[trace.end as usize] += 1;
        review_count += trace.steps.len() - 1;
        // モデルを使う変換の時間には、下書きを作る辞書の変換の時間も入れる。
        let (surface, time) = trace.at(1);
        one_review.add(item, surface, dictionary_time + *time);
        let (surface, time) = trace.at(options.limit);
        let model_correct = reviews.add(item, surface, dictionary_time + *time);
        let cost = conversions
            .iter()
            .find(|conversion| conversion.surface == *surface)
            .map_or(first.cost, |conversion| conversion.cost);
        gaps.push((cost - first.cost, dictionary_correct, model_correct));
        if *surface != first.surface {
            disagreements.push((
                dictionary_correct,
                model_correct,
                format!(
                    "{}\n      dictionary  {}\n      model       {}\n      expected    {}",
                    item.reading,
                    first.surface,
                    surface,
                    item.expected.join(" / ")
                ),
            ));
        }
        reranked.add(
            item,
            &top[best_scored(top, &scores, 0.0)].surface,
            dictionary_time + rerank_time,
        );
        for (count, weight) in weighted.iter_mut().zip(WEIGHTS) {
            *count +=
                usize::from(item.is_expected(&top[best_scored(top, &scores, weight)].surface));
        }
        alone.add(item, &generated, generate_time);
    }

    let total = dictionary.times.len();
    println!();
    println!("{title}: {total} sentences");
    if skipped > 0 {
        println!("  ({skipped} sentences without a dictionary conversion are left out)");
    }
    if too_long > 0 {
        println!("  ({too_long} sentences too long for the model are left out)");
    }
    if total == 0 {
        return Ok(());
    }
    println!("  (letters, digits and symbols that differ only in width count as the same)");
    println!(
        "  {:<34} {:<22} time per sentence (ms): mean, median, 95%, max",
        "", "first candidate correct"
    );
    dictionary.print(&format!("dictionary only (top {})", options.candidates));
    one_review.print("model reviews the draft once");
    reviews.print(&format!("model reviews up to {} times", options.limit));
    reranked.print(&format!("model reranks the top {}", options.rerank));
    alone.print("model alone (no dictionary)");
    println!(
        "  the expected conversion is within the dictionary's top {}: {listed} of {total} ({:.1}%)",
        options.candidates,
        100.0 * listed as f64 / total as f64
    );
    println!(
        "  reviews: {:.2} per sentence; accepted {}, stopped at the limit {}, no candidate for the model's choice {}",
        review_count as f64 / total as f64,
        ends[End::Passed as usize],
        ends[End::Limit as usize],
        ends[End::NoDraft as usize]
    );
    println!(
        "  reviews, keeping the dictionary's candidate when the model's choice costs more than:"
    );
    for limit in COST_GAPS {
        let correct = gaps
            .iter()
            .filter(|&&(gap, dictionary, model)| if gap > limit { dictionary } else { model })
            .count();
        let worsened = gaps
            .iter()
            .filter(|&&(gap, dictionary, model)| gap <= limit && dictionary && !model)
            .count();
        let label = if limit == i32::MAX {
            "any".to_string()
        } else {
            format!("+{limit}")
        };
        println!(
            "    {label:>6}: {correct} ({:.1}%), {worsened} right -> wrong",
            100.0 * correct as f64 / total as f64
        );
    }
    println!(
        "  rerank of the top {} by the model's log probability minus weight x cost / {COST_UNIT}:",
        options.rerank
    );
    for (correct, weight) in weighted.iter().zip(WEIGHTS) {
        println!(
            "    {weight:>6}: {correct} ({:.1}%)",
            100.0 * *correct as f64 / total as f64
        );
    }
    println!(
        "  the model changed the dictionary's first candidate in {} sentences:",
        disagreements.len()
    );
    for (label, dictionary_correct, model_correct) in [
        ("wrong -> right", false, true),
        ("right -> wrong", true, false),
        ("wrong -> wrong", false, false),
        ("right -> right (another accepted answer)", true, true),
    ] {
        let matching: Vec<&String> = disagreements
            .iter()
            .filter(|(dictionary, model, _)| {
                (*dictionary, *model) == (dictionary_correct, model_correct)
            })
            .map(|(_, _, text)| text)
            .collect();
        println!("    {label}: {}", matching.len());
        for text in matching.iter().take(options.examples) {
            println!("      {text}");
        }
    }
    Ok(())
}

/// 全角の英数字と記号を半角にする。Kayoiji は全角の英数字を出さないので、幅の違いは誤りに数えない。
fn half_width(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .collect()
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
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
    fn the_weight_decides_between_the_model_and_the_dictionary() {
        // Arrange: モデルは 2 番目を少しだけ好み、辞書は 1 番目を大きく好む。
        let conversions = [
            conversion("二要素認証", 3000),
            conversion("に要素認証", 9000),
        ];
        let scores = [-6.0, -5.0];

        // Act
        let by_model = best_scored(&conversions, &scores, 0.0);
        let with_cost = best_scored(&conversions, &scores, 0.2);

        // Assert
        assert_eq!(by_model, 1);
        assert_eq!(with_cost, 0);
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
        assert_eq!(
            prefixed.map(|c| c.surface.as_str()),
            Some("公演で公園を聞く")
        );
        assert_eq!(whole.map(|c| c.surface.as_str()), Some("公演で公演を聞く"));
        assert_eq!(part_as_whole, None);
        assert_eq!(missing, None);
    }

    #[test]
    fn width_of_letters_and_digits_does_not_count_as_a_mistake() {
        // Arrange
        let item = Item {
            reading: "5まんえん".to_string(),
            context: String::new(),
            expected: vec!["５万円".to_string()],
        };

        // Act & Assert
        assert!(item.is_expected("5万円"));
        assert!(!item.is_expected("5万延"));
    }

    #[test]
    fn mozc_rows_with_an_expected_first_candidate_are_read() {
        // Arrange: Mozc が失敗する行は使い、順位つきの期待と正規表現の行は使わない。
        let path =
            std::env::temp_dir().join(format!("kayoiji-zenz-test-{}.tsv", std::process::id()));
        std::fs::write(
            &path,
            "# status\tinput\toutput\tcommand\targument\tversion\n\
             OK:\tおわりをむかえた\t終わりを迎えた\tConversion Expected\t終わりを迎えた\t2.30\n\
             FAILED:\tたな\t店\tConversion Expected\t棚\t2.31\n\
             OK:\tきんじて\t禁じて\tConversion Expected 2\t禁じ手\t2.26\n\
             OK:\tこれは\tこれは\tConversion Match\t.*は\t2.26\n",
        )
        .unwrap();

        // Act
        let items = mozc_items(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        // Assert
        let pairs: Vec<(&str, &str)> = items
            .iter()
            .map(|item| (item.reading.as_str(), item.expected[0].as_str()))
            .collect();
        assert_eq!(
            pairs,
            [("おわりをむかえた", "終わりを迎えた"), ("たな", "棚")]
        );
    }

    /// 実際のモデルを通す。`KAYOIJI_ZENZ_MODEL` に gguf のファイルを絶対パスで渡す。
    /// 本家の llama.cpp で読み込むための読み替え (`TOKENIZER`) と、終端のトークン (`END`) を確かめる。
    #[test]
    #[ignore]
    fn the_model_converts_and_stops_at_the_end_of_the_reading() {
        // Arrange
        let path = std::env::var("KAYOIJI_ZENZ_MODEL").expect("KAYOIJI_ZENZ_MODEL is set");
        let mut backend = LlamaBackend::init().unwrap();
        backend.void_logs();
        let model = load_model(&backend, Path::new(&path), 0).unwrap();
        let mut session = Session::new(&backend, &model, 4).unwrap();
        let prompt = session.prompt("", "はしをわたる");

        // Act
        let generated = session.generate(&prompt, 32).unwrap();
        let review = session.review(&prompt, "箸を渡る", &[]).unwrap();

        // Assert
        assert_eq!(generated, "橋を渡る");
        let Review::Fix {
            constraint, exact, ..
        } = review
        else {
            panic!("the model accepted a wrong draft");
        };
        assert_eq!(String::from_utf8(constraint).unwrap(), "橋");
        assert!(!exact);
    }
}
