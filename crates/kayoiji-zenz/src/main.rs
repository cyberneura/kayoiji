//! 入力メソッドが起動する補助プロセス。引数のモデルを読み込み、標準入力の依頼 (`kayoiji_neural::protocol`) に、
//! 辞書の変換から選んだ表記を標準出力で答える。標準入力が閉じたら終わる。

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::mpsc;
use std::thread;

use kayoiji_core::converter::Conversion;
use kayoiji_neural::protocol::{Answer, Hello, Request};
use kayoiji_zenz::{backend, choose, load_model, Session};

/// GPU に載せる層の数。モデルの層の数より多ければ、全部を載せる。GPU が無ければ、llama.cpp が CPU で計算する。
const GPU_LAYERS: u32 = 99;
const THREADS: i32 = 4;

fn main() {
    let Some(model) = std::env::args_os().nth(1) else {
        eprintln!("usage: kayoiji-zenz <model.gguf>");
        std::process::exit(2);
    };
    if let Err(error) = serve(Path::new(&model)) {
        // モデルを読み込めなかった。理由を伝えて終わる。
        write(&Hello {
            available: false,
            reason: error.to_string(),
        });
    }
}

fn write(message: &impl serde::Serialize) {
    let mut stdout = io::stdout().lock();
    let line = serde_json::to_string(message).expect("a message serializes");
    // 書けないのは、入力メソッドが読むのをやめた時。標準入力も閉じるので、そちらで終わる。
    let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
}

fn serve(model: &Path) -> io::Result<()> {
    let backend = backend(false)?;
    let model = load_model(&backend, model, GPU_LAYERS)?;
    let mut session = Session::new(&backend, &model, THREADS)?;
    // 初回の計算には、GPU の準備の時間が入る。最初の依頼を待たせないように、先に済ませておく。
    let warm_up = session.prompt("", "あ");
    session.generate(&warm_up, 2)?;
    write(&Hello {
        available: true,
        reason: String::new(),
    });

    // 計算している間に届いた依頼を読めるように、標準入力は別のスレッドで読む。
    let (sender, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    while let Ok(mut line) = lines.recv() {
        // 溜まっている依頼は、最後の 1 つにだけ答える。前の依頼は、打鍵が進む前の読みに対するもの。
        while let Ok(newer) = lines.try_recv() {
            line = newer;
        }
        let Ok(request) = serde_json::from_str::<Request>(&line) else {
            continue;
        };
        write(&answer(&mut session, request));
    }
    Ok(())
}

fn answer(session: &mut Session, request: Request) -> Answer {
    let conversions: Vec<Conversion> = request
        .candidates
        .into_iter()
        .map(|candidate| Conversion {
            surface: candidate.surface,
            cost: candidate.cost,
        })
        .collect();
    let chosen = if conversions.is_empty() {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "the request has no candidates"))
    } else {
        choose(session, &request.context, &request.reading, &conversions).map(|chosen| chosen.surface.clone())
    };
    match chosen {
        Ok(surface) => Answer {
            id: request.id,
            surface,
            error: None,
        },
        Err(error) => Answer {
            id: request.id,
            surface: String::new(),
            error: Some(error.to_string()),
        },
    }
}
