//! Kayoiji のテキストパッド。入力メソッドが起動して常駐させる補助プロセス。
//! 標準入力で開く指示を受け、エディターで書いた文章を標準出力で返す (`kayoiji_core::textpad`)。
//! エディターの横のチャットの AI も、このプロセスが起動する (`agent`)。

mod agent;
#[cfg(target_os = "macos")]
#[path = "../../../src-tauri/src/app_menu.rs"]
mod app_menu;
mod backups;
mod dictionary;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use backups::{Backups, Entry};
use kayoiji_core::textpad::{decode, encode, Anchor, Reply, Request};
use kayoiji_core::user_dictionary::USER_DICTIONARY_FILE;
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

pub(crate) const WINDOW: &str = "textpad";
/// 開いているエディターに、新しく開き直したことを知らせるイベント。
const OPEN_EVENT: &str = "textpad-open";
const WIDTH: f64 = 640.0;
const HEIGHT: f64 = 320.0;
/// チャットを開いた時に足す幅と、その時の高さの下限。
const CHAT_WIDTH: f64 = 440.0;
const CHAT_HEIGHT: f64 = 520.0;
/// 未確定文字列とエディターの間隔。
const GAP: f64 = 6.0;
/// エディターが準備できたと知らせて来るのを待つ時間。過ぎたら、準備を待たずにウインドウを表示する。
const READY_WAIT: Duration = Duration::from_millis(1500);
/// 控えを置くディレクトリを渡す引数。入力メソッドが自分のデータのディレクトリの中を渡す。
const DATA_DIR_ARGUMENT: &str = "--data-dir";
/// 利用者が登録した語のファイルを渡す引数。
const USER_DICTIONARY_ARGUMENT: &str = "--user-dictionary";

struct Textpad {
    backups: Backups,
    session: Mutex<Session>,
    /// 閉じた時に前面に戻すアプリ。
    target_pid: Mutex<Option<i32>>,
    /// チャットを開く前のウインドウの高さ。チャットを開いている間だけ入っている。
    height_without_chat: Mutex<Option<f64>>,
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
    /// ウインドウを表示した。エディターの準備ができてから表示する。先に表示すると、エディターが内容を作り直す
    /// 前に打鍵が届いて、その打鍵で入った文字が消える。
    #[serde(skip)]
    shown: bool,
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

/// チャットを開閉した時に、ウインドウの大きさを合わせる。開く時はエディターの幅を保ったまま右に広げ、
/// 閉じる時は開く前の大きさに戻す。
///
/// `request` は画面が開いた時の番号。入力メソッドが開き直した後に届いた、前に開いた時の要求は捨てる。
/// 捨てないと、開き直して閉じた状態から始めたチャットが、開いてしまう。
#[tauri::command]
fn textpad_chat(window: WebviewWindow, state: State<'_, Textpad>, request: u64, open: bool) -> Result<(), String> {
    if state.session.lock().expect("session lock").request != request {
        return Ok(());
    }
    let resized = if open {
        widen_for_chat(&window, &state)
    } else {
        shrink_without_chat(&window, &state)
    };
    resized.map_err(|error| error.to_string())
}

fn widen_for_chat(window: &WebviewWindow, state: &Textpad) -> tauri::Result<()> {
    let (width, height) = window_size(window);
    {
        let mut before = state.height_without_chat.lock().expect("chat lock");
        if before.is_some() {
            return Ok(());
        }
        *before = Some(height);
    }
    let size = (width + CHAT_WIDTH, height.max(CHAT_HEIGHT));
    window.set_size(LogicalSize::new(size.0, size.1))?;
    // 広げた分が画面の外に出ないようにする。
    let position = window.outer_position()?.to_logical::<f64>(window.scale_factor()?);
    if let Some(monitor) = window.current_monitor()? {
        let (x, y) = fit((position.x, position.y), size, screen_of(&monitor));
        window.set_position(LogicalPosition::new(x, y))?;
    }
    Ok(())
}

/// チャットのために広げたウインドウを、広げる前の大きさに戻す。広げていなければ何もしない。
fn shrink_without_chat(window: &WebviewWindow, state: &Textpad) -> tauri::Result<()> {
    let Some(height) = state.height_without_chat.lock().expect("chat lock").take() else {
        return Ok(());
    };
    let (width, _) = window_size(window);
    window.set_size(LogicalSize::new((width - CHAT_WIDTH).max(WIDTH), height))
}

/// チャットの中のリンクを、既定のブラウザーで開く。WebView の中では開かない (開いた先のページが、このアプリの
/// コマンドを呼べてしまう)。
#[tauri::command]
fn open_link(url: String) -> Result<(), String> {
    if !["https://", "http://", "mailto:"].iter().any(|scheme| url.starts_with(scheme)) {
        return Err(format!("開けないリンク: {url}"));
    }
    #[cfg(target_os = "macos")]
    return std::process::Command::new("/usr/bin/open")
        .arg(&url)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string());
    #[cfg(not(target_os = "macos"))]
    Err("この OS ではリンクを開けません".to_string())
}

/// エディターが、開く指示のとおりの内容になって、入力を受けられるようになった。ウインドウを表示して、
/// 入力メソッドに知らせる。入力メソッドは、開く時に取り出した未確定文字列を、この後でエディターに出し直す。
#[tauri::command]
fn textpad_ready(app: AppHandle, request: u64) -> Result<(), String> {
    {
        let state = app.state::<Textpad>();
        let session = state.session.lock().expect("session lock");
        // 開き直す前の画面の知らせや、閉じた後の知らせは、送らない。
        if session.request != request || session.finished {
            return Ok(());
        }
    }
    reveal(&app, request).map_err(|error| error.to_string())?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{}", encode(&Reply::Ready { session: request }))
        .and_then(|()| stdout.flush())
        .map_err(|error| error.to_string())
}

/// その回のウインドウを、まだ表示していなければ表示して、前面にする。
fn reveal(app: &AppHandle, request: u64) -> tauri::Result<()> {
    {
        let state = app.state::<Textpad>();
        let session = state.session.lock().expect("session lock");
        if session.request != request || session.finished || session.shown {
            return Ok(());
        }
    }
    let Some(window) = app.get_webview_window(WINDOW) else {
        return Ok(());
    };
    window.show()?;
    // 表示できた後で印を付ける。先に付けると、表示に失敗した時に、待ち時間の後のやり直しまで飛ばされる。
    let state = app.state::<Textpad>();
    let mut session = state.session.lock().expect("session lock");
    if session.request == request {
        session.shown = true;
    }
    drop(session);
    window.set_focus()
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
        shown: false,
        id: Backups::new_id(),
        seed,
    };
    *state.target_pid.lock().expect("target lock") = target_pid;
    let window = match app.get_webview_window(WINDOW) {
        Some(window) => {
            // 開くたびに、チャットは閉じた状態から始める (画面も、この知らせでチャットを閉じる)。
            // 位置を決める前に、元の大きさに戻しておく。
            shrink_without_chat(&window, &state)?;
            app.emit_to(WINDOW, OPEN_EVENT, ())?;
            window
        }
        None => create_window(app)?,
    };
    if let Some(anchor) = anchor {
        let (x, y) = position(anchor, window_size(&window), screen_containing(&window, anchor));
        window.set_position(LogicalPosition::new(x, y))?;
    } else {
        window.center()?;
    }
    // ウインドウは、画面がエディターの内容を作り終えて `textpad_ready` を呼んだ時に表示する。画面が知らせて
    // 来ない時は、少し待ってから表示する (開く操作をしたのに、何も出ないままにしない)。
    let handle = app.clone();
    thread::spawn(move || {
        thread::sleep(READY_WAIT);
        let app = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if let Err(error) = reveal(&app, request) {
                eprintln!("kayoiji-textpad: {error}");
            }
        });
    });
    Ok(())
}

fn create_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let builder = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App("textpad".into()))
        .title("Kayoiji テキストパッド")
        .inner_size(WIDTH, HEIGHT)
        .always_on_top(true)
        .visible(false);
    // タイトルバーは画面 (`src/routes/textpad/+page.svelte` の header) が描く。OS のタイトルの文字は
    // 色を変えられず、背景とのコントラストを決められないため。
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        // 画面のタイトルバー (30px) の縦の真ん中に置く
        .traffic_light_position(LogicalPosition::new(14.0, 15.0));
    let window = builder.build()?;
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
/// `size` はウインドウの今の大きさ。チャットを開いたままだと、初めの大きさより大きい。
fn position(anchor: Anchor, (width, height): (f64, f64), screen: Option<Screen>) -> (f64, f64) {
    let mut x = anchor.x;
    let mut y = anchor.y + anchor.height + GAP;
    if let Some(screen) = screen {
        if y + height > screen.y + screen.height {
            y = (anchor.y - GAP - height).max(screen.y);
        }
        x = x.min(screen.x + screen.width - width).max(screen.x);
    }
    (x, y)
}

/// ウインドウが画面からはみ出さない位置。画面より大きい時は、左上を画面に合わせる。
fn fit((x, y): (f64, f64), (width, height): (f64, f64), screen: Screen) -> (f64, f64) {
    (
        x.min(screen.x + screen.width - width).max(screen.x),
        y.min(screen.y + screen.height - height).max(screen.y),
    )
}

/// ウインドウの中身の大きさ (論理ピクセル)。取れなければ、初めの大きさ。
fn window_size(window: &WebviewWindow) -> (f64, f64) {
    match (window.inner_size(), window.scale_factor()) {
        (Ok(size), Ok(scale)) => {
            let size = size.to_logical::<f64>(scale);
            (size.width, size.height)
        }
        _ => (WIDTH, HEIGHT),
    }
}

fn screen_of(monitor: &tauri::Monitor) -> Screen {
    let scale = monitor.scale_factor();
    let position = monitor.position().to_logical::<f64>(scale);
    let size = monitor.size().to_logical::<f64>(scale);
    Screen {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    }
}

fn screen_containing(window: &WebviewWindow, anchor: Anchor) -> Option<Screen> {
    window.available_monitors().ok()?.into_iter().find_map(|monitor| {
        let screen = screen_of(&monitor);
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
        let (session, seed, anchor, target_pid) = match decode(&line) {
            Some(Request::Open {
                session,
                seed,
                anchor,
                target_pid,
            }) => (session, seed, anchor, target_pid),
            Some(Request::Dictionary { target_pid }) => {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if let Err(error) = dictionary::open(&handle, String::new(), target_pid) {
                        eprintln!("kayoiji-textpad: {error}");
                    }
                });
                continue;
            }
            None => {
                eprintln!("kayoiji-textpad: unreadable request: {line}");
                continue;
            }
        };
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Err(error) = open(&handle, session, seed, anchor, target_pid) {
                eprintln!("kayoiji-textpad: {error}");
                // 開けなかった。入力メソッドは、入力中だった文字列を、開いた時の入力先に戻す。
                if let Err(error) = reply(&handle, None) {
                    eprintln!("kayoiji-textpad: {error}");
                }
            }
        });
    }
    app.exit(0);
}

fn path_argument(name: &str) -> Option<PathBuf> {
    let mut arguments = std::env::args_os();
    while let Some(argument) = arguments.next() {
        if argument == name {
            return arguments.next().map(PathBuf::from);
        }
    }
    None
}

pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(app_menu::without_quit);
    builder
        .setup(|app| {
            // Dock にもアプリ切り替えにも出さない。
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let dir = match path_argument(DATA_DIR_ARGUMENT) {
                Some(dir) => dir,
                None => app.path().app_data_dir()?,
            };
            let user_dictionary = match path_argument(USER_DICTIONARY_ARGUMENT) {
                Some(path) => path,
                None => app.path().app_data_dir()?.join(USER_DICTIONARY_FILE),
            };
            app.manage(dictionary::Dictionary::new(user_dictionary));
            app.manage(agent::Agents::new(dir.clone()));
            app.manage(Textpad {
                backups: Backups::new(dir),
                session: Mutex::new(Session {
                    request: 0,
                    finished: true,
                    shown: false,
                    id: Backups::new_id(),
                    seed: String::new(),
                }),
                target_pid: Mutex::new(None),
                height_without_chat: Mutex::new(None),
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
            textpad_finish,
            textpad_ready,
            textpad_chat,
            open_link,
            dictionary::dictionary_open,
            dictionary::dictionary_surface,
            dictionary::dictionary_list,
            dictionary::dictionary_add,
            dictionary::dictionary_replace,
            dictionary::dictionary_remove,
            dictionary::dictionary_import,
            dictionary::dictionary_export,
            agent::agent_reset,
            agent::agent_start,
            agent::agent_respond,
            agent::agent_write,
            agent::agent_stop
        ])
        .build(tauri::generate_context!())
        .expect("error while building the Kayoiji text pad")
        .run(|app, event| match event {
            // ウインドウを隠しても、次に開く指示を待ち続ける。
            tauri::RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
            // チャットの AI を残したまま終わらない。
            tauri::RunEvent::Exit => app.state::<agent::Agents>().stop_all_and_wait(),
            _ => {}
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
        assert_eq!(position(caret(100.0, 200.0), (WIDTH, HEIGHT), Some(SCREEN)), (100.0, 226.0));
    }

    #[test]
    fn the_editor_goes_above_the_caret_near_the_bottom_edge() {
        assert_eq!(position(caret(100.0, 800.0), (WIDTH, HEIGHT), Some(SCREEN)), (100.0, 800.0 - GAP - HEIGHT));
    }

    #[test]
    fn the_editor_stays_inside_the_right_edge() {
        assert_eq!(position(caret(1400.0, 200.0), (WIDTH, HEIGHT), Some(SCREEN)).0, 1440.0 - WIDTH);
    }

    #[test]
    fn a_window_widened_by_the_chat_is_placed_by_its_current_size() {
        // Arrange: チャットを開いたままのウインドウ。
        let size = (WIDTH + CHAT_WIDTH, CHAT_HEIGHT);

        // Act
        let (x, y) = position(caret(1000.0, 800.0), size, Some(SCREEN));

        // Assert: 右端からも下端からもはみ出さない。
        assert_eq!(x, 1440.0 - size.0);
        assert_eq!(y, 800.0 - GAP - size.1);
    }

    #[test]
    fn widening_near_the_right_edge_moves_the_window_back_inside() {
        let size = (WIDTH + CHAT_WIDTH, CHAT_HEIGHT);

        let moved = fit((900.0, 500.0), size, SCREEN);
        let kept = fit((100.0, 100.0), size, SCREEN);

        assert_eq!(moved, (1440.0 - size.0, 900.0 - size.1));
        assert_eq!(kept, (100.0, 100.0));
    }
}
