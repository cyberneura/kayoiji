//! 技術者・開発者が書く文を、実辞書で変換できるかを確かめる。
//!
//! 文ごとに、「かな」キーで文節の区切りを付けた時と、区切りを付けずに一度に変換した時の結果を、期待する変換と比べる。

use std::io;
use std::path::Path;

use kayoiji_core::simulate::Simulator;

use crate::load_engine;

const SENTENCES: &str = include_str!("../data/sentences.tsv");
const MARK: &str = "{henkan}";

pub fn run(data: &Path) -> io::Result<()> {
    let mut simulator = Simulator::new(load_engine(data)?);
    let mut convert = |keys: &str| -> String {
        simulator.clear();
        simulator.run(keys);
        simulator.run(" ");
        simulator.text.clone()
    };
    let (mut total, mut marked_passed, mut plain_passed) = (0, 0, 0);
    for line in SENTENCES.lines().filter(|line| !line.starts_with('#') && !line.is_empty()) {
        let Some((keys, expected)) = line.split_once('\t') else {
            continue;
        };
        let expected: Vec<&str> = expected.split('|').collect();
        let marked = convert(keys);
        let plain = convert(&keys.replace(MARK, ""));
        let (marked_ok, plain_ok) = (expected.contains(&marked.as_str()), expected.contains(&plain.as_str()));
        total += 1;
        marked_passed += usize::from(marked_ok);
        plain_passed += usize::from(plain_ok);
        let sign = |ok: bool| if ok { "ok  " } else { "FAIL" };
        println!("{} {}  {}", sign(plain_ok), sign(marked_ok), expected[0]);
        if !plain_ok {
            println!("            at once: {plain}");
        }
        if !marked_ok {
            println!("            marked:  {marked}");
        }
    }
    println!("converted at once: {plain_passed} of {total}");
    println!("with clause marks: {marked_passed} of {total}");
    Ok(())
}
