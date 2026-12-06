//! セキュア入力 (Secure Event Input) がオンのままになっていて、日本語入力に切り替えられない間、画面に知らせを出す。
//!
//! OS は、`/Library/Input Methods` にある入力メソッドだけを、セキュア入力の間も使える入力ソースとして扱う。
//! ユーザーごとの `~/Library/Input Methods` で動いている時は、パスワード欄にフォーカスを残したまま裏に回ったアプリがあると、
//! フォーカスが入った入力欄から外されて英字のキーボード配列になる。「かな」を押すと入力メニューは Kayoiji になるが、
//! 打鍵は入力欄にそのまま入り、入力メソッドには届かない。入力メソッドは「かな」が押されたことを知れないので、
//! 打鍵の時ではなく、その状態の間ずっと知らせを出す。`/Library/Input Methods` で動いている時は、入力欄から外されないので見張らない。
//!
//! OS が報告するのは、セキュア入力がオンになった時に前面にあったアプリ。パスワード欄を持つアプリが自分でオンにした時は、
//! そのアプリになる。そのアプリが今も前面なら、利用者はパスワードを打っている最中なので、知らせない。
//! 画面に出ないプロセスがオンにした時は、オンにしたプロセスではないアプリの名前になる。知らせの文は、言い切らない。
//!
//! 状態を読むのも、ウインドウを触るのも、メインスレッドだけで行う。`IsSecureEventInputEnabled` はスレッドセーフではない。

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSColor, NSRunningApplication, NSWorkspace};
use objc2_foundation::NSString;
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "notice";
const NOTICE_EVENT: &str = "secure-input";
/// 状態を読む間隔。状態が変わったことを知らせる仕組みは、OS に無い。
const INTERVAL: Duration = Duration::from_secs(1);
/// 知らせを出すまでに、同じ状態が続く回数。アプリを切り替えた直後の、一時的な食い違いでは出さない。
const SETTLED: u32 = 2;
/// 知らせのウインドウの大きさと、使える領域の下端からの間隔 (論理ピクセル)。
const WIDTH: f64 = 420.0;
const HEIGHT: f64 = 104.0;
const MARGIN: f64 = 12.0;
/// 知らせの角の丸み (論理ピクセル)。画面 (`src/routes/notice`) の枠の丸みと合わせる。
const RADIUS: f64 = 12.0;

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

extern "C" {
    fn getuid() -> u32;
}

/// `CFNumberGetValue` に渡す、32 ビットの整数の種類 (`kCFNumberSInt32Type`)。
const SINT32: isize = 3;

/// 辞書の `key` の値を、32 ビットの整数として読む。
///
/// # Safety
/// `dictionary` は、生きている CFDictionary。
unsafe fn number(dictionary: Ref, key: &NSString) -> Option<i32> {
    let value = CFDictionaryGetValue(dictionary, (key as *const NSString).cast());
    if value.is_null() || CFGetTypeID(value) != CFNumberGetTypeID() {
        return None;
    }
    let mut number = 0i32;
    (CFNumberGetValue(value, SINT32, (&mut number as *mut i32).cast()) != 0).then_some(number)
}

/// セキュア入力がオンになった時に前面にあったアプリの pid。オフなら `None`。メインスレッドで呼ぶ。
///
/// ログイン中の利用者ごとの記録 (IORegistry のルートの `IOConsoleUsers`) のうち、この利用者のものを読む。
/// 同じ名前の値は `CGSessionCopyCurrentDictionary` にもあるが、そちらは今の前面のアプリに変わっていくので、使わない。
fn holder() -> Option<i32> {
    // SAFETY: 引数を取らない C の関数。
    if unsafe { IsSecureEventInputEnabled() } == 0 {
        return None;
    }
    let users_key = NSString::from_str("IOConsoleUsers");
    let user_key = NSString::from_str("kCGSSessionUserIDKey");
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
                // 利用者を切り替えて使っていると、ほかの利用者の記録も並ぶ。
                if number(user, &user_key) == Some(getuid() as i32) {
                    found = number(user, &pid_key).or(found);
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
    /// 知らせに出したいアプリの名前。出さない時は `None`。
    wanted: Mutex<Option<String>>,
    /// ウインドウに出せているアプリの名前。隠れていれば `None`。`wanted` と違う間は、反映をやり直す。
    applied: Mutex<Option<String>>,
    /// 知らせのウインドウの画面が、内容を受け取れるようになったかどうか。
    ready: AtomicBool,
    /// 確認をメインスレッドに頼んでいて、まだ済んでいない。メインスレッドが忙しい間に、確認を溜めない。
    checking: AtomicBool,
}

/// 管理者が入れる入力メソッドの置き場所。OS は、バンドルのパスがここで始まるかで、セキュア入力の間も使える入力ソースかを決める。
const KEPT_DURING_SECURE_INPUT: &str = "/Library/Input Methods";

/// この場所の実行ファイルで動く入力メソッドが、セキュア入力の間に入力欄から外されるか。
fn dropped_during_secure_input(executable: &Path) -> bool {
    !executable.starts_with(KEPT_DURING_SECURE_INPUT)
}

/// 状態を見張り始める。待たずに戻る。
pub fn watch(app: AppHandle) {
    if std::env::current_exe().is_ok_and(|executable| !dropped_during_secure_input(&executable)) {
        return;
    }
    thread::spawn(move || loop {
        thread::sleep(INTERVAL);
        let notice = app.state::<Notice>();
        if notice.checking.swap(true, Ordering::Relaxed) {
            continue;
        }
        let handle = app.clone();
        if app.run_on_main_thread(move || check(&handle)).is_err() {
            notice.checking.store(false, Ordering::Relaxed);
        }
    });
}

/// 今、知らせるべきアプリの pid。設定で止めていれば `None`。メインスレッドで呼ぶ。
fn stuck(app: &AppHandle) -> Option<i32> {
    if !crate::secure_input_notice_enabled(app) {
        return None;
    }
    // オフの間 (ほとんどの時間) は、前面のアプリを調べない。
    let holder = holder()?;
    let front = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|application| application.processIdentifier());
    left_on(Some(holder), front)
}

/// 状態を読んで、知らせを出す、または消す。メインスレッドで呼ぶ。
fn check(app: &AppHandle) {
    let notice = app.state::<Notice>();
    notice.checking.store(false, Ordering::Relaxed);
    let pid = notice.settling.lock().expect("notice lock").observe(stuck(app));
    let name = pid.map(|pid| {
        NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .and_then(|application| application.localizedName())
            .map_or_else(|| format!("pid {pid}"), |name| name.to_string())
    });
    *notice.wanted.lock().expect("notice lock") = name;
    if let Err(error) = reflect(app) {
        eprintln!("kayoiji: secure input notice: {error}");
    }
}

/// 出したい内容を、ウインドウに反映する。失敗した時は `applied` を変えないので、次の確認でやり直す。
fn reflect(app: &AppHandle) -> tauri::Result<()> {
    let notice = app.state::<Notice>();
    let wanted = notice.wanted.lock().expect("notice lock").clone();
    if wanted == *notice.applied.lock().expect("notice lock") {
        return Ok(());
    }
    let Some(name) = wanted else {
        if let Some(window) = app.get_webview_window(LABEL) {
            window.hide()?;
        }
        *notice.applied.lock().expect("notice lock") = None;
        return Ok(());
    };
    // ウインドウは、初めて知らせる時に作る。画面が内容を受け取れるようになったら、`secure_input_notice_ready` が
    // ここをもう一度呼ぶ。
    if app.get_webview_window(LABEL).is_none() {
        create(app)?;
    }
    if notice.ready.load(Ordering::Relaxed) {
        // 画面は、名前を描き終えてから `secure_input_notice_drawn` を呼ぶ。ウインドウは、その時に表示する。
        app.emit_to(LABEL, NOTICE_EVENT, name)?;
    }
    Ok(())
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
    round(&window)?;
    Ok(window)
}

/// ウインドウの角を丸める。Tauri の透明なウインドウは非公開の API (`macos-private-api`) が要るので、使わない。
/// ウインドウを不透明でなくして、中身のビューのレイヤーで WebView ごと切り抜く。
fn round(window: &WebviewWindow) -> tauri::Result<()> {
    let ns_window = window.ns_window()?.cast::<AnyObject>();
    let clear = NSColor::clearColor();
    // SAFETY: Tauri が作った生きている NSWindow で、ウインドウの作成と同じメインスレッドから呼ばれる。
    // 呼ぶのは NSWindow、NSView、CALayer の公開のメソッドで、引数と戻り値の型は宣言のとおり。
    unsafe {
        let _: () = msg_send![ns_window, setOpaque: false];
        let _: () = msg_send![ns_window, setBackgroundColor: &*clear];
        let view: Option<Retained<AnyObject>> = msg_send![ns_window, contentView];
        let Some(view) = view else {
            return Ok(());
        };
        let _: () = msg_send![&*view, setWantsLayer: true];
        let layer: Option<Retained<AnyObject>> = msg_send![&*view, layer];
        if let Some(layer) = layer {
            let _: () = msg_send![&*layer, setCornerRadius: RADIUS];
            let _: () = msg_send![&*layer, setMasksToBounds: true];
        }
    }
    Ok(())
}

/// 主な画面の、下の中央に置く。右上は、OS の通知のバナーが重なる。
fn place(window: &WebviewWindow) -> tauri::Result<()> {
    let Some(monitor) = window.primary_monitor()? else {
        return Ok(());
    };
    // Dock とメニューバーを除いた領域。Dock は知らせのウインドウより上に描かれるので、画面の下端に置くと隠れる。
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let (left, top) = spot(
        area.position.x as f64 / scale,
        area.position.y as f64 / scale,
        area.size.width as f64 / scale,
        area.size.height as f64 / scale,
    );
    window.set_position(LogicalPosition::new(left, top))
}

/// 使える領域 (左上の角と大きさ。論理ピクセル) の下の中央に置く時の、ウインドウの左上の角。
fn spot(left: f64, top: f64, width: f64, height: f64) -> (f64, f64) {
    (left + (width - WIDTH) / 2.0, top + height - HEIGHT - MARGIN)
}

/// 知らせのウインドウの画面が、内容を受け取れるようになった。出したい内容があれば、画面に送る。
#[tauri::command]
pub fn secure_input_notice_ready(app: AppHandle, notice: State<'_, Notice>) {
    notice.ready.store(true, Ordering::Relaxed);
    if let Err(error) = reflect(&app) {
        eprintln!("kayoiji: secure input notice: {error}");
    }
}

/// 知らせのウインドウの画面が、`name` を描き終えた。今も知らせるべき状態なら、ウインドウを表示する。
/// 描いている間に、状態や設定が変わっていることがある。
#[tauri::command]
pub fn secure_input_notice_drawn(app: AppHandle, window: WebviewWindow, notice: State<'_, Notice>, name: String) {
    let wanted = *notice.wanted.lock().expect("notice lock") == Some(name.clone());
    if !wanted || stuck(&app).is_none() {
        return;
    }
    match place(&window).and_then(|()| window.show()) {
        Ok(()) => *notice.applied.lock().expect("notice lock") = Some(name),
        Err(error) => eprintln!("kayoiji: secure input notice: {error}"),
    }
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
    fn a_location_under_the_system_input_methods_folder_is_not_watched() {
        let executable = Path::new("/Library/Input Methods/Kayoiji.app/Contents/MacOS/kayoiji");
        assert!(!dropped_during_secure_input(executable));
    }

    #[test]
    fn any_other_location_is_watched() {
        let executable = Path::new("/Users/someone/Library/Input Methods/Kayoiji.app/Contents/MacOS/kayoiji");
        assert!(dropped_during_secure_input(executable));
        // 開発時に、ビルドした場所から起動した時。
        assert!(dropped_during_secure_input(Path::new("/Users/someone/kayoiji/target/release/kayoiji")));
    }

    #[test]
    fn the_notice_sits_at_the_bottom_centre_of_the_usable_area() {
        // Arrange: メニューバー (25) と Dock (70) を除いた、1440x900 の画面の領域。
        let (left, top, width, height) = (0.0, 25.0, 1440.0, 805.0);

        // Act
        let (x, y) = spot(left, top, width, height);

        // Assert: 左右の余白が同じで、下端は Dock の上から MARGIN だけ離れる。
        assert_eq!(x, (1440.0 - WIDTH) / 2.0);
        assert_eq!(y + HEIGHT + MARGIN, 830.0);
    }

    #[test]
    fn the_notice_follows_a_main_screen_that_does_not_start_at_the_origin() {
        let (x, y) = spot(-1920.0, 0.0, 1920.0, 1080.0);

        assert_eq!(x, -1920.0 + (1920.0 - WIDTH) / 2.0);
        assert_eq!(y, 1080.0 - HEIGHT - MARGIN);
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
