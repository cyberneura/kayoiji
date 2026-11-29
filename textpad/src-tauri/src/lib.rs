//! Kayoiji のテキストパッド。入力メソッドが起動して常駐させる補助プロセス。
//! 標準入力で開く指示を受け、エディターで書いた文章を標準出力で返す (`kayoiji_core::textpad`)。

mod backups;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;

use backups::{Backups, Entry};
use kayoiji_core::textpad::{decode, encode, Anchor, Reply, Request};
use serde::Serialize;
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

const WINDOW: &str = "textpad";
/// 開いているエディターに、新しく開き直したことを知らせるイベント。
const OPEN_EVENT: &str = "textpad-open";
const WIDTH: f64 = 640.0;
const HEIGHT: f64 = 320.0;
/// 未確定文字列とエディターの間隔。
const GAP: f64 = 6.0;
/// 控えを置くディレクトリを渡す引数。入力メソッドが自分のデータのディレクトリの中を渡す。
const DATA_DIR_ARGUMENT: &str = "--data-dir";

struct Textpad {
    backups: Backups,
    session: Mutex<Session>,
    /// 閉じた時に前面に戻すアプリ。
    target_pid: Mutex<Option<i32>>,
}

/// エディターを開いてから閉じるまで。
#[derive(Clone, Serialize)]
struct Session {
    /// 入力メソッドが開くたびに付ける番号。画面は閉じる時にこれを送り返す。
    request: u64,
    /// 閉じる処理を済ませた。同じ番号の 2 度目 (送った直後の Esc など) は受け付けない。受け付けると、
    /// 送った文章の流し込みを、後から届いた取り消しが消す。
    #[serde(skip)]
    finished: bool,
    /// 内容の控えの ID。
    id: String,
    /// 開いた時に入力中だった文字列。エディターの初めの内容にする。
    seed: String,
}

#[tauri::command]
fn textpad_session(state: State<'_, Textpad>) -> Session {
    state.session.lock().expect("session lock").clone()
}

#[tauri::command]
fn textpad_backup(state: State<'_, Textpad>, id: String, text: String) -> Result<(), String> {
    state.backups.save(&id, &text).map_err(|error| error.to_string())
}

#[tauri::command]
fn textpad_history(state: State<'_, Textpad>) -> Result<Vec<Entry>, String> {
    state.backups.list().map_err(|error| error.to_string())
}

#[tauri::command]
fn textpad_load(state: State<'_, Textpad>, id: String) -> Result<String, String> {
    state.backups.load(&id).map_err(|error| error.to_string())
}

/// エディターを閉じる。`text` があれば、入力メソッドに流し込ませる。`request` は画面が開いた時の番号。
/// 送る間に入力メソッドが開き直していたら、前に開いた時の送信なので捨てる。捨てないと、開き直した
/// 先のアプリに入る。
#[tauri::command]
fn textpad_finish(app: AppHandle, request: u64, text: Option<String>) -> Result<(), String> {
    {
        let state = app.state::<Textpad>();
        let mut session = state.session.lock().expect("session lock");
        if session.request != request || session.finished {
            return Ok(());
        }
        session.finished = true;
    }
    finish(&app, text).map_err(|error| error.to_string())
}

fn finish(app: &AppHandle, text: Option<String>) -> io::Result<()> {
    if let Some(window) = app.get_webview_window(WINDOW) {
        window.hide().map_err(io::Error::other)?;
    }
    reply(app, text)
}

/// 入力メソッドに返事を書いてから、前のアプリを前面に戻す。
fn reply(app: &AppHandle, text: Option<String>) -> io::Result<()> {
    // 先に文章を返してから、前のアプリを前面に戻す。戻したアプリの入力先が入力メソッドにつながる前に、
    // 入力メソッドが流し込む文章を受け取っているようにする。
    {
        let mut stdout = io::stdout().lock();
        let session = app.state::<Textpad>().session.lock().expect("session lock").request;
        writeln!(stdout, "{}", encode(&Reply::Finished { session, text }))?;
        stdout.flush()?;
    }
    let target_pid = app.state::<Textpad>().target_pid.lock().expect("target lock").take();
    #[cfg(target_os = "macos")]
    if let Some(pid) = target_pid {
        activate(pid);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = target_pid;
    Ok(())
}

/// 開いた時のアプリを前面に戻す。macOS 14 以降は、前面のアプリ (このプロセス) が譲らないと、
/// ほかのアプリを前面にできない。
#[cfg(target_os = "macos")]
fn activate(pid: i32) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationOptions, NSRunningApplication};

    let Some(target) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
        return;
    };
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).yieldActivationToApplication(&target);
    }
    target.activateWithOptions(NSApplicationActivationOptions::empty());
}

fn open(app: &AppHandle, request: u64, seed: String, anchor: Option<Anchor>, target_pid: Option<i32>) -> tauri::Result<()> {
    let state = app.state::<Textpad>();
    *state.session.lock().expect("session lock") = Session {
        request,
        finished: false,
        id: Backups::new_id(),
        seed,
    };
    *state.target_pid.lock().expect("target lock") = target_pid;
    let window = match app.get_webview_window(WINDOW) {
        Some(window) => {
            app.emit_to(WINDOW, OPEN_EVENT, ())?;
            window
        }
        None => create_window(app)?,
    };
    if let Some(anchor) = anchor {
        let (x, y) = position(anchor, screen_containing(&window, anchor));
        window.set_position(LogicalPosition::new(x, y))?;
    } else {
        window.center()?;
    }
    window.show()?;
    window.set_focus()
}

fn create_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App("textpad".into()))
        .title("Kayoiji テキストパッド")
        .inner_size(WIDTH, HEIGHT)
        .always_on_top(true)
        .visible(false)
        .build()?;
    let handle = app.clone();
    window.on_window_event(move |event| {
        // 閉じるボタンは、送らずに閉じる操作にする。ウインドウは次に開く時のために残す。
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let request = handle.state::<Textpad>().session.lock().expect("session lock").request;
            if let Err(error) = textpad_finish(handle.clone(), request, None) {
                eprintln!("kayoiji-textpad: {error}");
            }
        }
    });
    Ok(window)
}

/// 画面上の矩形。左上が原点の論理ピクセル。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Screen {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// 未確定文字列の下に置く。画面の下端からはみ出す時は上に、右端からはみ出す時は左に寄せる。
fn position(anchor: Anchor, screen: Option<Screen>) -> (f64, f64) {
    let mut x = anchor.x;
    let mut y = anchor.y + anchor.height + GAP;
    if let Some(screen) = screen {
        if y + HEIGHT > screen.y + screen.height {
            y = (anchor.y - GAP - HEIGHT).max(screen.y);
        }
        x = x.min(screen.x + screen.width - WIDTH).max(screen.x);
    }
    (x, y)
}

fn screen_containing(window: &WebviewWindow, anchor: Anchor) -> Option<Screen> {
    window.available_monitors().ok()?.into_iter().find_map(|monitor| {
        let scale = monitor.scale_factor();
        let position = monitor.position().to_logical::<f64>(scale);
        let size = monitor.size().to_logical::<f64>(scale);
        let screen = Screen {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        };
        let inside = (screen.x..screen.x + screen.width).contains(&anchor.x)
            && (screen.y..screen.y + screen.height).contains(&anchor.y);
        inside.then_some(screen)
    })
}

/// 入力メソッドからの指示を読む。入力メソッドが終わって標準入力が閉じたら、このプロセスも終わる。
fn read_requests(app: AppHandle) {
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let Some(Request::Open {
            session,
            seed,
            anchor,
            target_pid,
        }) = decode(&line)
        else {
            eprintln!("kayoiji-textpad: unreadable request: {line}");
            continue;
        };
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Err(error) = open(&handle, session, seed.clone(), anchor, target_pid) {
                eprintln!("kayoiji-textpad: {error}");
                // 開けなかった。入力中だった文字列を、そのまま入力先に戻させる。
                if let Err(error) = reply(&handle, Some(seed).filter(|seed| !seed.is_empty())) {
                    eprintln!("kayoiji-textpad: {error}");
                }
            }
        });
    }
    app.exit(0);
}

fn data_dir() -> Option<PathBuf> {
    let mut arguments = std::env::args_os();
    while let Some(argument) = arguments.next() {
        if argument == DATA_DIR_ARGUMENT {
            return arguments.next().map(PathBuf::from);
        }
    }
    None
}

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            // Dock にもアプリ切り替えにも出さない。
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let dir = match data_dir() {
                Some(dir) => dir,
                None => app.path().app_data_dir()?,
            };
            app.manage(Textpad {
                backups: Backups::new(dir),
                session: Mutex::new(Session {
                    request: 0,
                    finished: true,
                    id: Backups::new_id(),
                    seed: String::new(),
                }),
                target_pid: Mutex::new(None),
            });
            let handle = app.handle().clone();
            thread::spawn(move || read_requests(handle));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            textpad_session,
            textpad_backup,
            textpad_history,
            textpad_load,
            textpad_finish
        ])
        .build(tauri::generate_context!())
        .expect("error while building the Kayoiji text pad")
        .run(|_app, event| {
            // ウインドウを隠しても、次に開く指示を待ち続ける。
            if let tauri::RunEvent::ExitRequested { api, code: None, .. } = event {
                api.prevent_exit();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Screen = Screen {
        x: 0.0,
        y: 0.0,
        width: 1440.0,
        height: 900.0,
    };

    fn caret(x: f64, y: f64) -> Anchor {
        Anchor {
            x,
            y,
            width: 2.0,
            height: 20.0,
        }
    }

    #[test]
    fn the_editor_goes_below_the_caret() {
        assert_eq!(position(caret(100.0, 200.0), Some(SCREEN)), (100.0, 226.0));
    }

    #[test]
    fn the_editor_goes_above_the_caret_near_the_bottom_edge() {
        assert_eq!(position(caret(100.0, 800.0), Some(SCREEN)), (100.0, 800.0 - GAP - HEIGHT));
    }

    #[test]
    fn the_editor_stays_inside_the_right_edge() {
        assert_eq!(position(caret(1400.0, 200.0), Some(SCREEN)).0, 1440.0 - WIDTH);
    }
}
