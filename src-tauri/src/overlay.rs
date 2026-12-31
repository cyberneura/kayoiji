//! 候補ウインドウ。未確定文字列の近くに、フォーカスを奪わずに表示する。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use kayoiji_core::engine::{Mode, View};
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

pub const LABEL: &str = "overlay";
const VIEW_EVENT: &str = "view";

/// 未確定文字列と候補ウインドウの間隔。
const GAP: f64 = 6.0;

/// 画面上の矩形。左上が原点の論理ピクセル。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub struct Overlay {
    /// 表示すべき状態かどうか。実際に表示するのは、内容の大きさが届いてから。
    wanted: AtomicBool,
    latest: Mutex<View>,
    /// 未確定文字列の先頭の位置。
    anchor: Mutex<Option<Rect>>,
    /// クリックしても入力先が前面のままなので、クリックを受けてよいかどうか。
    clickable: AtomicBool,
}

impl Overlay {
    pub fn new(view: View) -> Self {
        Self {
            wanted: AtomicBool::new(false),
            latest: Mutex::new(view),
            anchor: Mutex::new(None),
            clickable: AtomicBool::new(false),
        }
    }

    fn shown(&self, view: View) -> Shown {
        Shown {
            view,
            clickable: self.clickable.load(Ordering::Relaxed),
        }
    }
}

/// 候補ウインドウの画面へ渡す内容。
#[derive(Debug, Clone, Serialize)]
pub struct Shown {
    #[serde(flatten)]
    view: View,
    /// 文節をクリックで打ち直せるかどうか。できない時は、画面にもその案内を出さない。
    clickable: bool,
}

pub fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("overlay".into()))
        .title("Kayoiji")
        .inner_size(240.0, 40.0)
        .decorations(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .focused(false)
        .focusable(false)
        // フォーカスを持たないウインドウなので、付けないと、クリックが画面の中まで届かない。
        .accept_first_mouse(true)
        .visible(false)
        .build()?;
    // ふだんは、クリックを入力先のウインドウへ通す (`takes_clicks`)。候補は番号キーで選ぶ。
    window.set_ignore_cursor_events(true)?;
    #[cfg(target_os = "macos")]
    {
        // SAFETY: Tauri が作った生きている NSWindow で、ウインドウの作成と同じメインスレッドから呼ばれる。
        let clickable = unsafe { crate::overlay_panel::keep_app_inactive(window.ns_window()?) };
        if !clickable {
            eprintln!("kayoiji: clicks on the candidate window are off, because they would take the focus");
        }
        app.state::<Overlay>().clickable.store(clickable, Ordering::Relaxed);
        raise_above_apps(&window)?;
    }
    Ok(window)
}

/// ポップアップメニューと同じ高さ (`NSPopUpMenuWindowLevel`)。`always_on_top` の高さ
/// (`NSFloatingWindowLevel` = 3) では、ランチャーのようにメニューバーより上に出るウインドウで入力すると、
/// 候補がその後ろに隠れる。
#[cfg(target_os = "macos")]
const LEVEL: isize = 101;

#[cfg(target_os = "macos")]
fn raise_above_apps(window: &WebviewWindow) -> tauri::Result<()> {
    let ns_window = window.ns_window()?.cast::<objc2::runtime::AnyObject>();
    // SAFETY: Tauri が作った生きている NSWindow で、ウインドウの作成と同じメインスレッドから呼ばれる。
    // `setLevel:` は NSInteger を 1 つ取り、何も返さない。
    unsafe {
        let _: () = objc2::msg_send![ns_window, setLevel: LEVEL];
    }
    Ok(())
}

/// クリックを受ける表示内容かどうか。ここまでの変換の文節は、クリックで打ち直せる。打ち直している間も受けて、何もしない。
/// 続けて 2 度クリックした時の 2 度目を入力先へ通すと、入力先が未確定文字列を確定してしまう。
fn takes_clicks(view: &View) -> bool {
    view.commits_live || view.retyping
}

/// 候補ウインドウに出すものが無い表示内容かどうか。
pub fn is_hidden(view: &View) -> bool {
    view.mode == Mode::Direct
}

/// 表示内容を候補ウインドウへ反映する。`anchor` は未確定文字列の先頭の位置。
pub fn update(app: &AppHandle, view: View, anchor: Option<Rect>) -> tauri::Result<()> {
    let overlay = app.state::<Overlay>();
    let Some(window) = app.get_webview_window(LABEL) else {
        return Ok(());
    };
    *overlay.latest.lock().expect("overlay lock") = view.clone();
    if is_hidden(&view) {
        overlay.wanted.store(false, Ordering::Relaxed);
        // 空の内容も渡す。次に表示する時に、前の内容が一瞬出ないようにする。
        window.hide()?;
        window.set_ignore_cursor_events(true)?;
        return app.emit_to(LABEL, VIEW_EVENT, overlay.shown(view));
    }
    overlay.wanted.store(true, Ordering::Relaxed);
    let clicks = takes_clicks(&view) && overlay.clickable.load(Ordering::Relaxed);
    window.set_ignore_cursor_events(!clicks)?;
    if anchor.is_some() {
        *overlay.anchor.lock().expect("overlay lock") = anchor;
    }
    app.emit_to(LABEL, VIEW_EVENT, overlay.shown(view))
}

/// 候補ウインドウを隠す。`view` は確定した後の内容で、確定した文字列を最後の内容として残さないために置き換える。
pub fn hide(app: &AppHandle, view: View) -> tauri::Result<()> {
    let overlay = app.state::<Overlay>();
    *overlay.latest.lock().expect("overlay lock") = view.clone();
    overlay.wanted.store(false, Ordering::Relaxed);
    let Some(window) = app.get_webview_window(LABEL) else {
        return Ok(());
    };
    window.hide()?;
    window.set_ignore_cursor_events(true)?;
    app.emit_to(LABEL, VIEW_EVENT, overlay.shown(view))
}

/// 未確定文字列の下に置く。画面の下端からはみ出す時は上に置く。
fn position(anchor: Rect, width: f64, height: f64, screen: Option<Rect>) -> (f64, f64) {
    let below = anchor.y + anchor.height + GAP;
    let Some(screen) = screen else {
        return (anchor.x, below);
    };
    let y = if below + height > screen.y + screen.height {
        anchor.y - height - GAP
    } else {
        below
    };
    let x = anchor.x.min(screen.x + screen.width - width).max(screen.x);
    (x, y)
}

/// `anchor` がある画面の範囲を返す。
fn screen_containing(window: &WebviewWindow, anchor: Rect) -> Option<Rect> {
    window.available_monitors().ok()?.into_iter().find_map(|monitor| {
        let scale = monitor.scale_factor();
        let screen = Rect {
            x: monitor.position().x as f64 / scale,
            y: monitor.position().y as f64 / scale,
            width: monitor.size().width as f64 / scale,
            height: monitor.size().height as f64 / scale,
        };
        let contains = (screen.x..screen.x + screen.width).contains(&anchor.x)
            && (screen.y..screen.y + screen.height).contains(&anchor.y);
        contains.then_some(screen)
    })
}

#[tauri::command]
pub fn current_view(overlay: State<'_, Overlay>) -> Shown {
    let view = overlay.latest.lock().expect("overlay lock").clone();
    overlay.shown(view)
}

/// 候補ウインドウの内容の大きさ (論理ピクセル) を受け取り、ウインドウを合わせて表示する。
#[tauri::command]
pub fn overlay_resize(
    window: WebviewWindow,
    overlay: State<'_, Overlay>,
    width: f64,
    height: f64,
) -> Result<(), String> {
    if !overlay.wanted.load(Ordering::Relaxed) || width < 1.0 || height < 1.0 {
        return Ok(());
    }
    let apply = || -> tauri::Result<()> {
        window.set_size(LogicalSize::new(width, height))?;
        if let Some(anchor) = *overlay.anchor.lock().expect("overlay lock") {
            let (x, y) = position(anchor, width, height, screen_containing(&window, anchor));
            window.set_position(LogicalPosition::new(x, y))?;
        }
        window.show()
    };
    apply().map_err(|error| error.to_string())
}

/// 候補ウインドウで、ここまでの変換の `index` 番目の文節がクリックされた。`composition` と `live` は、その時に
/// 出ていた入力の番号と内容。
#[cfg(target_os = "macos")]
#[tauri::command]
pub fn overlay_retype_clause(
    window: WebviewWindow,
    index: usize,
    composition: u64,
    live: Vec<String>,
) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("only the candidate window can do this".to_string());
    }
    let retype = move || crate::imk::retype_clause(index, (composition, &live));
    window.run_on_main_thread(retype).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1000.0,
        height: 800.0,
    };

    fn caret(x: f64, y: f64) -> Rect {
        Rect {
            x,
            y,
            width: 0.0,
            height: 20.0,
        }
    }

    #[test]
    fn window_goes_below_the_caret() {
        assert_eq!(position(caret(100.0, 200.0), 150.0, 250.0, Some(SCREEN)), (100.0, 226.0));
    }

    #[test]
    fn window_goes_above_the_caret_near_the_bottom_edge() {
        assert_eq!(position(caret(100.0, 700.0), 150.0, 250.0, Some(SCREEN)), (100.0, 444.0));
    }

    #[test]
    fn window_stays_inside_the_right_edge() {
        assert_eq!(position(caret(950.0, 200.0), 150.0, 250.0, Some(SCREEN)), (850.0, 226.0));
    }

    #[test]
    fn unknown_screen_keeps_the_caret_position() {
        assert_eq!(position(caret(950.0, 700.0), 150.0, 250.0, None), (950.0, 726.0));
    }
}
