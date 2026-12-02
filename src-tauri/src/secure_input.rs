//! セキュア入力 (Secure Event Input) がオンのままになっていて、日本語入力に切り替えられない間、画面に知らせを出す。
//!
//! セキュア入力がオンの間、OS は入力ソースを英字のキーボード配列にして、入力メソッドに切り替えさせない。
//! パスワード欄にフォーカスを残したまま裏に回ったアプリがあると、前面のアプリで「かな」を押しても日本語入力にならない。
//! その間、打鍵は前面のアプリにしか届かないので、入力メソッドは「かな」が押されたことを知れない。打鍵の時ではなく、
//! その状態の間ずっと知らせを出す。
//!
//! OS が報告するのは、セキュア入力がオンになった時に前面にあったアプリ。パスワード欄を持つアプリが自分でオンにした時は、
//! そのアプリになる。そのアプリが今も前面なら、利用者はパスワードを打っている最中なので、知らせない。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::NSString;
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "notice";
const NOTICE_EVENT: &str = "secure-input";
/// 状態を読む間隔。状態が変わったことを知らせる仕組みは、OS に無い。
const INTERVAL: Duration = Duration::from_secs(1);
/// 知らせを出すまでに、同じ状態が続く回数。アプリを切り替えた直後の、一時的な食い違いでは出さない。
const SETTLED: u32 = 2;
/// 知らせのウインドウの大きさと、画面の右上の角からの間隔 (論理ピクセル)。
const WIDTH: f64 = 420.0;
const HEIGHT: f64 = 64.0;
const MARGIN: f64 = 12.0;
/// メニューバーの下に置くための、画面の上端からの距離。
const TOP: f64 = 40.0;

type Ref = *const c_void;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IORegistryGetRootEntry(main_port: u32) -> u32;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: Ref, allocator: Ref, options: u32) -> Ref;
    fn IOObjectRelease(object: u32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: Ref);
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFNumberGetValue(number: Ref, number_type: isize, value: *mut c_void) -> u8;
}

/// `CFNumberGetValue` に渡す、32 ビットの整数の種類 (`kCFNumberSInt32Type`)。
const SINT32: isize = 3;

/// セキュア入力がオンになった時に前面にあったアプリの pid。オフなら `None`。
///
/// ログイン中の利用者ごとの記録 (IORegistry のルートの `IOConsoleUsers`) にある。同じ名前の値は
/// `CGSessionCopyCurrentDictionary` にもあるが、そちらは今の前面のアプリに変わっていくので、使わない。
fn holder() -> Option<i32> {
    // SAFETY: 引数を取らない C の関数。
    if unsafe { IsSecureEventInputEnabled() } == 0 {
        return None;
    }
    let users_key = NSString::from_str("IOConsoleUsers");
    let pid_key = NSString::from_str("kCGSSessionSecureInputPID");
    // SAFETY: ルートの項目と、作った値は、使った後に解放する。値の種類は、読む前に確かめる。
    // NSString は CFString として渡せる。
    unsafe {
        let root = IORegistryGetRootEntry(0);
        let users = IORegistryEntryCreateCFProperty(root, (&*users_key as *const NSString).cast(), std::ptr::null(), 0);
        IOObjectRelease(root);
        if users.is_null() {
            return None;
        }
        let mut found = None;
        if CFGetTypeID(users) == CFArrayGetTypeID() {
            for index in 0..CFArrayGetCount(users) {
                let user = CFArrayGetValueAtIndex(users, index);
                if user.is_null() || CFGetTypeID(user) != CFDictionaryGetTypeID() {
                    continue;
                }
                let number = CFDictionaryGetValue(user, (&*pid_key as *const NSString).cast());
                if number.is_null() || CFGetTypeID(number) != CFNumberGetTypeID() {
                    continue;
                }
                let mut pid = 0i32;
                if CFNumberGetValue(number, SINT32, (&mut pid as *mut i32).cast()) != 0 {
                    found = Some(pid);
                }
            }
        }
        CFRelease(users);
        found
    }
}

/// 知らせるべきアプリの pid。セキュア入力をオンにした時のアプリ (`holder`) が、今の前面のアプリ (`front`) と違う時だけ返す。
/// 同じなら、利用者はそのアプリのパスワード欄にいる。
fn left_on(holder: Option<i32>, front: Option<i32>) -> Option<i32> {
    holder.filter(|holder| Some(*holder) != front)
}

/// 同じ状態が `SETTLED` 回続いてから、知らせを出す。
#[derive(Default)]
struct Settling {
    pid: Option<i32>,
    count: u32,
}

impl Settling {
    /// 今の状態を受け取って、知らせるべきアプリの pid を返す。知らせない時は `None`。
    fn observe(&mut self, pid: Option<i32>) -> Option<i32> {
        if pid != self.pid {
            self.pid = pid;
            self.count = 0;
        }
        self.count = self.count.saturating_add(1);
        pid.filter(|_| self.count >= SETTLED)
    }
}

#[derive(Default)]
pub struct Notice {
    settling: Mutex<Settling>,
    /// 知らせに出しているアプリの名前。出していなければ `None`。
    shown: Mutex<Option<String>>,
    /// 知らせのウインドウの画面が、内容を受け取れるようになったかどうか。
    ready: AtomicBool,
    /// 状態を見ている最中かどうか。メインスレッドが忙しい間に、確認を溜めない。
    checking: AtomicBool,
}

/// 状態を見張り始める。待たずに戻る。
pub fn watch(app: AppHandle) {
    thread::spawn(move || loop {
        thread::sleep(INTERVAL);
        let notice = app.state::<Notice>();
        // SAFETY: 引数を取らない C の関数。
        let secure = unsafe { IsSecureEventInputEnabled() } != 0;
        let shown = notice.shown.lock().expect("notice lock").is_some();
        // オフで、知らせも出していなければ、することが無い。メインスレッドを起こさない。
        if !secure && !shown {
            *notice.settling.lock().expect("notice lock") = Settling::default();
            continue;
        }
        if notice.checking.swap(true, Ordering::Relaxed) {
            continue;
        }
        // 前面のアプリを調べるのと、ウインドウを出すのは、メインスレッドで行う。
        let handle = app.clone();
        if app.run_on_main_thread(move || check(&handle)).is_err() {
            notice.checking.store(false, Ordering::Relaxed);
        }
    });
}

/// 状態を読んで、知らせを出す、または消す。メインスレッドで呼ぶ。
fn check(app: &AppHandle) {
    let notice = app.state::<Notice>();
    notice.checking.store(false, Ordering::Relaxed);
    let enabled = crate::secure_input_notice_enabled(app);
    let front = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|application| application.processIdentifier());
    let pid = left_on(holder(), front).filter(|_| enabled);
    let pid = notice.settling.lock().expect("notice lock").observe(pid);
    let name = pid.map(|pid| {
        NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .and_then(|application| application.localizedName())
            .map_or_else(|| format!("pid {pid}"), |name| name.to_string())
    });
    {
        let mut shown = notice.shown.lock().expect("notice lock");
        if *shown == name {
            return;
        }
        *shown = name.clone();
    }
    if let Err(error) = show(app, name) {
        eprintln!("kayoiji: secure input notice: {error}");
    }
}

fn show(app: &AppHandle, name: Option<String>) -> tauri::Result<()> {
    let Some(name) = name else {
        if let Some(window) = app.get_webview_window(LABEL) {
            window.hide()?;
        }
        return Ok(());
    };
    // ウインドウは、初めて知らせる時に作る。作った直後は画面が内容を受け取れないので、
    // 画面の側が `secure_input_notice` で今の内容を取りに来て、その時に表示する。
    let window = match app.get_webview_window(LABEL) {
        Some(window) => window,
        None => return create(app).map(|_| ()),
    };
    if !app.state::<Notice>().ready.load(Ordering::Relaxed) {
        return Ok(());
    }
    place(&window)?;
    app.emit_to(LABEL, NOTICE_EVENT, name)?;
    window.show()
}

fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("notice".into()))
        .title("Kayoiji")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()?;
    // クリックを下のウインドウへ通す。知らせは、読むだけのもの。
    window.set_ignore_cursor_events(true)?;
    Ok(window)
}

/// 主な画面の右上に置く。
fn place(window: &WebviewWindow) -> tauri::Result<()> {
    let Some(monitor) = window.primary_monitor()? else {
        return Ok(());
    };
    let scale = monitor.scale_factor();
    let left = monitor.position().x as f64 / scale;
    let top = monitor.position().y as f64 / scale;
    let width = monitor.size().width as f64 / scale;
    window.set_position(LogicalPosition::new(left + width - WIDTH - MARGIN, top + TOP))
}

/// 知らせのウインドウの画面が、内容を取りに来る。出しているアプリの名前を返して、ウインドウを表示する。
#[tauri::command]
pub fn secure_input_notice(app: AppHandle, window: WebviewWindow) -> Option<String> {
    let notice = app.state::<Notice>();
    notice.ready.store(true, Ordering::Relaxed);
    let name = notice.shown.lock().expect("notice lock").clone();
    if name.is_some() {
        if let Err(error) = place(&window).and_then(|()| window.show()) {
            eprintln!("kayoiji: secure input notice: {error}");
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_left_secure_input_on_behind_another_app_is_reported() {
        assert_eq!(left_on(Some(100), Some(200)), Some(100));
        assert_eq!(left_on(Some(100), None), Some(100));
    }

    #[test]
    fn nothing_is_reported_while_the_app_is_in_front_or_secure_input_is_off() {
        // 利用者は、そのアプリのパスワード欄にいる。
        assert_eq!(left_on(Some(100), Some(100)), None);
        assert_eq!(left_on(None, Some(200)), None);
    }

    #[test]
    fn the_notice_waits_until_the_state_has_settled() {
        // Arrange
        let mut settling = Settling::default();

        // Act / Assert: 1 度だけでは出さない。続いたら出す。
        assert_eq!(settling.observe(Some(100)), None);
        assert_eq!(settling.observe(Some(100)), Some(100));
        assert_eq!(settling.observe(Some(100)), Some(100));
        // 別のアプリに替わったら、数え直す。
        assert_eq!(settling.observe(Some(300)), None);
        assert_eq!(settling.observe(Some(300)), Some(300));
        // 戻ったら、すぐに消す。
        assert_eq!(settling.observe(None), None);
        assert_eq!(settling.observe(Some(300)), None);
    }

    #[link(name = "Carbon", kind = "framework")]
    extern "C" {
        fn EnableSecureEventInput() -> i32;
        fn DisableSecureEventInput() -> i32;
    }

    /// 実際にセキュア入力をオンにして、OS の記録を読む。画面にログインしている利用者のセッションで、
    /// `cargo test -p kayoiji -- --ignored secure_input` で実行する。オンにしている間 (一瞬) は、日本語入力が英字に落ちる。
    #[test]
    #[ignore = "turns secure input on for a moment in the logged-in session"]
    fn the_holder_is_reported_while_secure_input_is_on() {
        // Arrange
        // SAFETY: 引数を取らない C の関数。オンにした分は、必ずオフに戻す。
        unsafe { EnableSecureEventInput() };

        // Act
        let on = holder();
        // SAFETY: 上でオンにした分を戻す。
        unsafe { DisableSecureEventInput() };

        // Assert: 報告されるのは、このテストのプロセスではなく、前面にあるアプリ。
        let front = NSWorkspace::sharedWorkspace().frontmostApplication().map(|app| app.processIdentifier());
        assert!(on.is_some());
        assert_eq!(on, front);
    }
}
