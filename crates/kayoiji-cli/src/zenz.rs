//! ニューラルかな漢字変換のモデル (zenz) を、辞書だけの変換と比べる。モデルの使い方は `kayoiji-zenz` にある。

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kayoiji_core::converter::{Conversion, Converter};
use kayoiji_core::dict::Dictionary;
use kayoiji_core::kana::to_hiragana;
use kayoiji_core::resources::DICTIONARY_FILE;
use kayoiji_zenz::{backend, choose, load_model, refine, End, Prompt, Session, MAX_COST_GAP, REVIEW_LIMIT};
use serde::Deserialize;

/// 辞書のコストとモデルの対数確率を足し合わせる時の、コストの単位。重み 1 は、コスト 500 を対数確率 1 と同じに扱う。
const COST_UNIT: f64 = 500.0;
/// 足し合わせの重みと、モデルに許すコストの増加。どの値が良いかを見るために、まとめて試す。
const WEIGHTS: [f64; 7] = [0.0, 0.05, 0.1, 0.2, 0.3, 0.5, 1.0];
const COST_GAPS: [i32; 6] = [500, 1000, 2000, 3000, 5000, i32::MAX];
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

    let backend = backend(options.verbose)?;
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

/// 辞書の変換それぞれの、モデルの対数確率。
fn scores(
    session: &mut Session,
    prompt: &Prompt,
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
    session.forget();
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
    println!(
        "input method      {}  (with contextual rescoring and a cost limit of +{MAX_COST_GAP})",
        choose(session, context, &reading, &conversions)?.surface
    );
    session.forget();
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
    session.forget();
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
    let mut input_method = Tally::default();
    let mut before_context = 0;
    let mut after_context = 0;
    let mut with_context = 0;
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
        let has_context = !item.context.trim().is_empty();
        let top = &conversions[..options.rerank.min(conversions.len())];
        // 文ごとに、前の文の計算が残っていない状態から測る。
        let measured = (|| -> io::Result<_> {
            session.forget();
            let trace = refine(session, &prompt, &conversions, options.limit)?;
            // 再採点の効果だけを比べる時は、現在の入力メソッドと同じ回数で下書きを選ぶ。
            let reference = if has_context && options.limit < REVIEW_LIMIT {
                session.forget();
                Some(refine(session, &prompt, &conversions, REVIEW_LIMIT)?)
            } else {
                None
            };
            session.forget();
            let started = Instant::now();
            let chosen = choose(session, &item.context, &item.reading, &conversions)?;
            let choice_time = started.elapsed();
            session.forget();
            let started = Instant::now();
            let scores = scores(session, &prompt, top)?;
            let rerank_time = started.elapsed();
            session.forget();
            let started = Instant::now();
            let generated = session.generate(&prompt, item.reading.chars().count() + 8)?;
            Ok((trace, reference, chosen, choice_time, scores, rerank_time, generated, started.elapsed()))
        })();
        let (trace, reference, chosen, choice_time, scores, rerank_time, generated, generate_time) = match measured {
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
        let cost_of = |surface: &str| conversions
            .iter()
            .find(|conversion| conversion.surface == surface)
            .map_or(first.cost, |conversion| conversion.cost);
        let cost = cost_of(surface);
        gaps.push((cost - first.cost, dictionary_correct, model_correct));
        let choice_correct = input_method.add(item, &chosen.surface, dictionary_time + choice_time);
        if has_context {
            with_context += 1;
            let (reviewed, _) = reference.as_ref().unwrap_or(&trace).at(REVIEW_LIMIT);
            let old_correct = if cost_of(reviewed) - first.cost > MAX_COST_GAP {
                dictionary_correct
            } else {
                item.is_expected(reviewed)
            };
            before_context += usize::from(old_correct);
            after_context += usize::from(choice_correct);
        }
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
    input_method.print("input method");
    if with_context > 0 {
        println!(
            "  on {with_context} readings with left context: review only {before_context}, input method {after_context}"
        );
    }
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
        let used = if limit == MAX_COST_GAP {
            " (the input method's cost limit)"
        } else {
            ""
        };
        println!(
            "    {label:>6}: {correct} ({:.1}%), {worsened} right -> wrong{used}",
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
}
