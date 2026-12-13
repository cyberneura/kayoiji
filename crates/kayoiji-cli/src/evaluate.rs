//! 変換の精度を実データで測る。Mozc の評価データの読みを変換し、Mozc 自身の出力と一致する割合を数える。

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::sync::Arc;

use kayoiji_core::converter::Converter;
use kayoiji_core::dict::Dictionary;
use kayoiji_core::resources::DICTIONARY_FILE;

/// 変換の評価で、正解が上位何件に入っていれば「候補にある」と数えるか。
const CONVERSION_TOP: usize = 10;
const EVALUATION: &str = "mozc/evaluation.tsv";

pub fn run(data: &Path, raw: &Path) -> io::Result<()> {
    let converter = Converter::new(Arc::new(Dictionary::open(&data.join(DICTIONARY_FILE))?));
    let mut total = 0;
    let mut first = 0;
    let mut listed = 0;
    for line in BufReader::new(File::open(raw.join(EVALUATION))?).lines() {
        let line = line?;
        let fields: Vec<&str> = line.split('\t').collect();
        let [status, input, output, command, ..] = fields[..] else {
            continue;
        };
        if !status.starts_with("OK") || !command.starts_with("Conversion") {
            continue;
        }
        total += 1;
        let conversions = converter.convert(input, CONVERSION_TOP);
        if conversions.first().is_some_and(|best| best.surface == output) {
            first += 1;
        }
        if conversions.iter().any(|conversion| conversion.surface == output) {
            listed += 1;
        }
    }
    println!(
        "Conversion of Mozc's evaluation sentences: first candidate equals Mozc's output in {first} of {total} ({:.1}%), within the top {CONVERSION_TOP} in {listed} ({:.1}%)",
        100.0 * first as f64 / total as f64,
        100.0 * listed as f64 / total as f64
    );
    Ok(())
}
