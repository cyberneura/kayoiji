//! 実際の補助プロセスとモデルと辞書を通して、打鍵から変換の置き換えまでを確かめる。
//!
//! `pnpm data`、`pnpm helper`、モデルの取得 (`scripts/fetch-zenz.sh`) の後に、次のように実行する。
//! テストの作業ディレクトリはクレートの場所なので、パスは絶対パスで渡す。
//!
//! ```sh
//! KAYOIJI_ZENZ_HELPER="$PWD/data/build/kayoiji-zenz-<ターゲット名>" \
//! KAYOIJI_ZENZ_MODEL="$PWD/data/raw/zenz/zenz-v3.2-small.gguf" \
//! KAYOIJI_DATA_DIR="$PWD/data/build" \
//!   cargo test -p kayoiji-neural -- --ignored
//! ```

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use kayoiji_core::engine::{EngineConfig, Key};
use kayoiji_core::learning::Learning;
use kayoiji_core::resources::open_engine;
use kayoiji_core::rules::RuleSet;
use kayoiji_core::simulate::Simulator;
use kayoiji_core::suggest::Suggestions;
use kayoiji_neural::chooser::{Chooser, Event};

fn path(variable: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(variable).unwrap_or_else(|| panic!("{variable} is set")))
}

#[test]
#[ignore = "needs the helper binary, the model file and the dictionary"]
fn the_model_s_choice_replaces_the_dictionary_conversion() {
    // Arrange
    let engine = open_engine(
        &path("KAYOIJI_DATA_DIR"),
        RuleSet::standard(),
        Learning::in_memory(),
        EngineConfig::default(),
    )
    .expect("the dictionary opens");
    let mut simulator = Simulator::new(engine);
    let mut suggestions = Suggestions::default();
    let (sender, events) = mpsc::channel();
    let chooser = Chooser::start(&path("KAYOIJI_ZENZ_HELPER"), &path("KAYOIJI_ZENZ_MODEL"), move |event| {
        let _ = sender.send(event);
    });
    assert_eq!(events.recv_timeout(Duration::from_secs(30)).expect("the model loads"), Event::Ready);

    // Act: 打鍵のたびに依頼を送る。答えるのは、最後の読みに対してだけ。
    let mut last = None;
    for c in "karehakikannnishozokushiteiru".chars() {
        simulator.press(Key::Char(c));
        if let Some(ask) = suggestions.after_key(&mut simulator.engine, "", 0, 0).ask {
            chooser.request(ask.id, &ask.reading, &ask.context, &ask.conversions);
            last = Some(ask.id);
        }
    }
    let (reading, _) = simulator.engine.conversion_reading().expect("typing kana");
    let dictionary = simulator.engine.conversions(&reading, 1).remove(0).surface;
    let (id, surface) = loop {
        match events.recv_timeout(Duration::from_secs(30)).expect("an answer") {
            Event::Chosen { id, surface } if Some(id) == last => break (id, surface),
            Event::Chosen { .. } => {}
            event => panic!("unexpected {event:?}"),
        }
    };
    let while_typing = suggestions.answered(&mut simulator.engine, id, &surface, 0);
    simulator.press(Key::Space);
    let converting = suggestions.replace_at_start(&mut simulator.engine, "");
    let after = suggestions.after_key(&mut simulator.engine, "", 0, 0);

    // Assert
    assert_eq!(dictionary, "彼は期間に所属している");
    assert_eq!(while_typing, None);
    assert_eq!(converting.expect("replaced").preedit, "彼は機関に所属している");
    assert_eq!(after.ask, None);
    assert_eq!(after.output, None);

    simulator.engine.set_advised(true);
    for (context, expected) in [("ハロウィーンでは", "飴を"), ("天気予報では", "雨を")] {
        simulator.run("{enter}amewo");
        let ask = suggestions.after_key(&mut simulator.engine, context, 0, 0).ask.expect("asked with context");
        chooser.request(ask.id, &ask.reading, &ask.context, &ask.conversions);
        let event = events.recv_timeout(Duration::from_secs(30)).expect("an answer with context");
        let Event::Chosen { id, surface } = event else {
            panic!("unexpected {event:?}");
        };
        assert_eq!(id, ask.id);
        assert_eq!(surface, expected);
        suggestions.answered(&mut simulator.engine, id, &surface, 0);
        simulator.press(Key::Space);
        suggestions.replace_at_start(&mut simulator.engine, context);
        assert_eq!(simulator.engine.preedit(), expected);
    }
}
