//! 辞書のビルドと、ターミナルからのエンジンの動作確認。

mod evaluate;
mod sentences;
#[cfg(feature = "zenz")]
mod zenz;

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Parser, Subcommand};
use kayoiji_core::converter::Converter;
use kayoiji_core::dict::{write_replacing, Dictionary, DictionaryBuilder};
use kayoiji_core::emoji;
use kayoiji_core::engine::{Engine, EngineConfig};
use kayoiji_core::english::EnglishLexicon;
use kayoiji_core::learning::Learning;
use kayoiji_core::resources::{open_engine, DICTIONARY_FILE, ENGLISH_FILE, SYMBOLS_FILE};
use kayoiji_core::simulate::Simulator;

const ENGLISH_SOURCE: &str = "english/enwiki-2023-04-13.txt";

/// 英単語の頻度表から採用する最小の出現回数。これより少ない語は、綴りの誤りや
/// 英語以外の語がほとんどを占める。
const ENGLISH_MIN_COUNT: u64 = 20;

#[derive(Parser)]
#[command(about = "Kayoiji の辞書ビルドと動作確認")]
struct Cli {
    /// ビルド済みの辞書があるディレクトリ。
    #[arg(long, global = true, default_value = "data/build")]
    data: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// `scripts/fetch-data.sh` で取得したデータから辞書を作る。
    BuildData {
        #[arg(long, default_value = "data/raw")]
        raw: PathBuf,
    },
    /// かなを漢字に変換して候補を表示する。
    Convert {
        reading: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// 打鍵の列を入力した結果を表示する。`{enter}` `{esc}` `{henkan}` `{wait}` などが使える。
    Type {
        script: String,
        /// 打鍵の間隔 (ミリ秒)。
        #[arg(long, default_value_t = 50)]
        interval: u64,
        /// 登録した語のファイル (`user_dictionary.tsv`)。
        #[arg(long)]
        user_dictionary: Option<PathBuf>,
    },
    /// 変換の精度を、Mozc の評価データで測る。
    Evaluate {
        #[arg(long, default_value = "data/raw")]
        raw: PathBuf,
    },
    /// 技術者・開発者が書く文を、一度に変換できるか、文節の区切りを付ければ変換できるかを確かめる。
    Sentences,
    /// ニューラルかな漢字変換のモデル (zenz) を、辞書だけの変換と比べる。読みを渡すと、その読みだけを変換する。
    /// モデルと評価データは `scripts/fetch-zenz.sh` で取得する。
    #[cfg(feature = "zenz")]
    Zenz {
        reading: Option<String>,
        /// 読みの直前にある文章。
        #[arg(long, default_value = "")]
        context: String,
        #[arg(long, default_value = "data/raw")]
        raw: PathBuf,
        #[arg(long, default_value = "data/raw/zenz/zenz-v3.2-small.gguf")]
        model: PathBuf,
        /// GPU に載せる層の数。0 なら CPU だけで計算する。
        #[arg(long, default_value_t = 99)]
        gpu_layers: u32,
        #[arg(long, default_value_t = 4)]
        threads: i32,
        /// モデルに下書きを読ませる回数の上限。
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// 下書きを探す、辞書の変換の上位の数。
        #[arg(long, default_value_t = 100)]
        candidates: usize,
        /// モデルの点数で並べ替える、辞書の変換の上位の数。
        #[arg(long, default_value_t = 10)]
        rerank: usize,
        /// 読みを渡した時の並べ替えで、辞書のコストに掛ける重み。0 なら、モデルの点数だけで並べ替える。
        /// 評価では、いくつかの重みをまとめて試す。
        #[arg(long, default_value_t = 0.2)]
        weight: f64,
        /// 辞書だけの変換と食い違った文を、種類ごとに表示する数。
        #[arg(long, default_value_t = 10)]
        examples: usize,
        /// llama.cpp のログを表示する。
        #[arg(long)]
        verbose: bool,
    },
}

fn main() -> io::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::BuildData { raw } => build_data(&raw, &cli.data),
        Command::Convert { reading, limit } => {
            let dictionary = Arc::new(Dictionary::open(&cli.data.join(DICTIONARY_FILE))?);
            for conversion in Converter::new(dictionary).convert(&reading, limit) {
                println!("{:>6}  {}", conversion.cost, conversion.surface);
            }
            Ok(())
        }
        Command::Type {
            script,
            interval,
            user_dictionary,
        } => {
            let mut engine = load_engine(&cli.data)?;
            if let Some(path) = user_dictionary {
                engine.watch_user_dictionary(path);
                for problem in engine.user_dictionary_problems() {
                    eprintln!("line {}: {}", problem.line, problem.reason);
                }
            }
            let mut simulator = Simulator::new(engine);
            simulator.interval_ms = interval;
            simulator.run(&script);
            println!("{}", simulator.text);
            let view = simulator.engine.view();
            if !view.candidates.is_empty() {
                println!("candidates: {}", view.candidates.join(" / "));
            }
            Ok(())
        }
        Command::Evaluate { raw } => evaluate::run(&cli.data, &raw),
        Command::Sentences => sentences::run(&cli.data),
        #[cfg(feature = "zenz")]
        Command::Zenz {
            reading,
            context,
            raw,
            model,
            gpu_layers,
            threads,
            limit,
            candidates,
            rerank,
            weight,
            examples,
            verbose,
        } => zenz::run(
            &cli.data,
            &zenz::Options {
                raw,
                model,
                gpu_layers,
                threads,
                limit,
                candidates,
                rerank,
                weight,
                examples,
                verbose,
            },
            reading.as_deref(),
            &context,
        ),
    }
}

pub fn load_engine(data: &Path) -> io::Result<Engine> {
    open_engine(data, Learning::in_memory(), EngineConfig::default())
}

/// 英単語の頻度表 (`単語 出現回数` の行) から、英小文字だけの単語を読む。
fn read_english_counts(path: &Path) -> io::Result<Vec<(String, u64)>> {
    let mut words = Vec::new();
    for line in BufReader::new(File::open(path)?).lines() {
        let line = line?;
        let Some((word, count)) = line.split_once(' ') else {
            continue;
        };
        let Ok(count) = count.trim().parse::<u64>() else {
            continue;
        };
        if count >= ENGLISH_MIN_COUNT && word.bytes().all(|b| b.is_ascii_lowercase()) {
            words.push((word.to_string(), count));
        }
    }
    Ok(words)
}

fn build_data(raw: &Path, output: &Path) -> io::Result<()> {
    fs::create_dir_all(output)?;

    let mozc = DictionaryBuilder::from_mozc_dir(&raw.join("mozc"))?;
    build_emoji(raw, output, &mozc)?;
    let dictionary = mozc.build();
    let dictionary_path = output.join(DICTIONARY_FILE);
    write_replacing(&dictionary_path, &dictionary)?;
    println!("{}: {} bytes", dictionary_path.display(), dictionary.len());

    let symbols = DictionaryBuilder::from_mozc_symbols(&raw.join("mozc"))?.build();
    let symbols_path = output.join(SYMBOLS_FILE);
    write_replacing(&symbols_path, &symbols)?;
    println!("{}: {} bytes", symbols_path.display(), symbols.len());

    let english = EnglishLexicon::build(read_english_counts(&raw.join(ENGLISH_SOURCE))?);
    let english_path = output.join(ENGLISH_FILE);
    write_replacing(&english_path, &english)?;
    println!("{}: {} bytes", english_path.display(), english.len());
    Ok(())
}

/// 絵文字の一覧と索引を作る。漢字を含むキーワードには、Mozc の辞書でその表記の読みを足す。
fn build_emoji(raw: &Path, output: &Path, mozc: &DictionaryBuilder) -> io::Result<()> {
    /// 1 つの表記に足す読みの数。コストの小さい方から取る。
    const READINGS_PER_KEYWORD: usize = 2;

    let source = emoji::Source::parse(
        &fs::read_to_string(raw.join("emoji/emoji.ja.json"))?,
        &fs::read_to_string(raw.join("emoji/search-index.json"))?,
    )?;
    let readings = mozc.readings_of(&source.kanji_keywords(), READINGS_PER_KEYWORD);
    let (catalog, index) = source.build(&readings);
    let catalog_path = output.join(emoji::CATALOG_FILE);
    write_replacing(&catalog_path, catalog.as_bytes())?;
    println!("{}: {} bytes", catalog_path.display(), catalog.len());
    let index_path = output.join(emoji::INDEX_FILE);
    write_replacing(&index_path, &index)?;
    println!("{}: {} bytes", index_path.display(), index.len());
    Ok(())
}
