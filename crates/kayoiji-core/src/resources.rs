//! ビルド済みの辞書からエンジンを組み立てる。

use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::converter::Converter;
use crate::dict::Dictionary;
use crate::emoji::Emoji;
use crate::engine::{Engine, EngineConfig};
use crate::english::EnglishLexicon;
use crate::learning::Learning;

pub const DICTIONARY_FILE: &str = "kayoiji.dict";
pub const ENGLISH_FILE: &str = "english.fst";
pub const SYMBOLS_FILE: &str = "symbols.dict";

fn with_path(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// `data_dir` の辞書を開いてエンジンを作る。
pub fn open_engine(data_dir: &Path, learning: Learning, config: EngineConfig) -> io::Result<Engine> {
    let dictionary_path = data_dir.join(DICTIONARY_FILE);
    let dictionary = Dictionary::open(&dictionary_path).map_err(|error| with_path(&dictionary_path, error))?;
    let symbols_path = data_dir.join(SYMBOLS_FILE);
    let symbols = Dictionary::open(&symbols_path).map_err(|error| with_path(&symbols_path, error))?;

    let mut converter = Converter::new(Arc::new(dictionary)).with_symbols(Arc::new(symbols));
    // 英単語の語彙と絵文字のデータは、無いか読めなくても起動する。打鍵の中の英単語を読まず、絵文字を出さないだけ。
    if let Ok(english) = EnglishLexicon::open(&data_dir.join(ENGLISH_FILE)) {
        converter = converter.with_english(Arc::new(english));
    }
    if let Ok(emoji) = Emoji::open(data_dir) {
        converter = converter.with_emoji(Arc::new(emoji));
    }
    Ok(Engine::new(converter, learning, config))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::DictionaryBuilder;
    use std::fs;
    use crate::engine::Key;
    use std::path::PathBuf;

    fn data_dir(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("kayoiji-resources-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("directory");
        let mut builder = DictionaryBuilder::new(2, vec![0; 4], 1);
        builder.add("これ", 1, 1, 2500, "これ");
        fs::write(directory.join(DICTIONARY_FILE), builder.build()).expect("dictionary");
        let english = EnglishLexicon::build([("the".to_string(), 1_000_000)]);
        fs::write(directory.join(ENGLISH_FILE), english).expect("lexicon");
        let mut symbols = DictionaryBuilder::lookup_only();
        symbols.add("これ", 0, 0, 0, "☞");
        fs::write(directory.join(SYMBOLS_FILE), symbols.build()).expect("symbols");
        directory
    }

    fn typed_kore(engine: &mut Engine) -> String {
        for (index, c) in "kore".chars().enumerate() {
            engine.handle(Key::Char(c), index as u64 * 50);
        }
        engine.handle(Key::Space, 200).preedit
    }

    #[test]
    fn engine_opens_from_built_files() {
        // Arrange
        let directory = data_dir("open");

        // Act
        let mut engine = open_engine(&directory, Learning::in_memory(), EngineConfig::default()).expect("engine opens");

        // Assert
        assert_eq!(typed_kore(&mut engine), "これ");
        // 次の候補は、記号の辞書から来る。
        assert_eq!(engine.handle(Key::Space, 300).preedit, "☞");
    }

    #[test]
    fn engine_opens_without_the_english_lexicon() {
        // Arrange
        let directory = data_dir("no-english");
        fs::remove_file(directory.join(ENGLISH_FILE)).expect("removed");

        // Act
        let mut engine = open_engine(&directory, Learning::in_memory(), EngineConfig::default()).expect("engine opens");

        // Assert
        assert_eq!(typed_kore(&mut engine), "これ");
    }

    #[test]
    fn a_missing_dictionary_names_the_file_that_failed() {
        // Arrange
        let missing = data_dir("missing").join("missing");

        // Act
        let result = open_engine(&missing, Learning::in_memory(), EngineConfig::default());

        // Assert
        assert!(result.err().expect("fails").to_string().contains(DICTIONARY_FILE));
    }
}
