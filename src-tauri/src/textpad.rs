//! テキストパッドの補助プロセス (`textpad/src-tauri`) を起動して、開く指示を送る。
//! 補助プロセスは初めて開く時に起動し、以後は常駐させる。入力メソッドが終わると、標準入力が閉じて終わる。

use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;

use kayoiji_core::textpad::{decode, encode, Reply, Request};
use objc2_foundation::NSBundle;
use tauri::{AppHandle, Manager};

/// 補助プロセスの実行ファイルを差し替える環境変数。開発時に使う。
const HELPER_VARIABLE: &str = "KAYOIJI_TEXTPAD";
/// `Kayoiji.app/Contents` からの、補助プロセスの実行ファイルの場所。
const HELPER_PATH: &str = "Helpers/KayoijiTextpad.app/Contents/MacOS/kayoiji-textpad";

struct Helper {
    /// 起動した順の番号。終わったのを見つけたスレッドが、起動し直した後の補助プロセスを片付けないようにする。
    generation: u64,
    child: Child,
    stdin: ChildStdin,
}

static HELPER: Mutex<Option<Helper>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn helper_path() -> PathBuf {
    if let Some(path) = std::env::var_os(HELPER_VARIABLE) {
        return PathBuf::from(path);
    }
    let bundle = NSBundle::mainBundle().bundlePath().to_string();
    PathBuf::from(bundle).join("Contents").join(HELPER_PATH)
}

/// テキストパッドを開く。補助プロセスが動いていなければ起動する。終わっていたら、起動し直して送り直す。
/// 指示を受け取った補助プロセスの世代を返す。その世代が終わった時に `imk::textpad_stopped` が呼ばれる。
pub fn open(app: &AppHandle, request: &Request) -> io::Result<u64> {
    let line = encode(request);
    let mut helper = HELPER.lock().expect("helper lock");
    for _ in 0..2 {
        if helper.is_none() {
            *helper = Some(spawn(app)?);
        }
        let running = helper.as_mut().expect("spawned");
        if writeln!(running.stdin, "{line}").and_then(|()| running.stdin.flush()).is_ok() {
            return Ok(running.generation);
        }
        // 書けなかったのは、補助プロセスが終わっていたから。片付けて起動し直す。
        if let Some(mut stopped) = helper.take() {
            let _ = stopped.child.kill();
            reap(stopped);
        }
    }
    Err(io::Error::other("the text pad helper does not accept requests"))
}

/// 終わった補助プロセスを、メインスレッドとロックの外で待って片付ける。
fn reap(mut stopped: Helper) {
    thread::spawn(move || {
        let _ = stopped.child.wait();
    });
}

fn spawn(app: &AppHandle) -> io::Result<Helper> {
    let data_dir = app.path().app_data_dir().map_err(io::Error::other)?.join("textpad");
    let mut child = Command::new(helper_path())
        .arg("--data-dir")
        .arg(data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    let handle = app.clone();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else {
                break;
            };
            match decode::<Reply>(&line) {
                Some(Reply::Finished { session, text }) => {
                    let _ = handle.run_on_main_thread(move || crate::imk::finish_textpad(session, text));
                }
                None => eprintln!("kayoiji: unreadable reply from the text pad: {line}"),
            }
        }
        // 補助プロセスが終わった。次に開く時に起動し直す。
        let stopped = {
            let mut helper = HELPER.lock().expect("helper lock");
            if helper.as_ref().is_some_and(|running| running.generation == generation) {
                helper.take()
            } else {
                None
            }
        };
        if let Some(stopped) = stopped {
            reap(stopped);
            let _ = handle.run_on_main_thread(move || crate::imk::textpad_stopped(generation));
        }
    });
    Ok(Helper {
        generation,
        child,
        stdin,
    })
}
