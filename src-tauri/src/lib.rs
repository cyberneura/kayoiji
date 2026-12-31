#[cfg(target_os = "macos")]
mod app_menu;
#[cfg(target_os = "macos")]
mod imk;
#[cfg(target_os = "macos")]
mod input_source;
#[cfg(target_os = "macos")]
mod keys;
mod neural;
mod overlay;
#[cfg(target_os = "macos")]
mod overlay_panel;
#[cfg(target_os = "macos")]
mod secure_input;
#[cfg(target_os = "macos")]
mod textpad;
#[cfg(target_os = "macos")]
mod updates;

use std::error::Error;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[cfg(target_os = "macos")]
use kayoiji_core::engine::Key;
use kayoiji_core::engine::Engine;
use kayoiji_core::learning::Learning;
use kayoiji_core::resources::open_engine;
use kayoiji_core::user_dictionary::USER_DICTIONARY_FILE;
use serde::Serialize;
use tauri::path::BaseDirectory;
use tauri::{App, AppHandle, Emitter, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder};

use kayoiji_core::settings::Settings;
use kayoiji_core::shortcut::Shortcut;
use overlay::Overlay;

pub(crate) const SETTINGS_WINDOW: &str = "settings";
const ABOUT_WINDOW: &str = "about";
const LICENSES_WINDOW: &str = "licenses";
/// 配布物に入る依存のライセンス。ビルドした版の内容を埋め込み、実行時にリポジトリのファイルを読まない。
/// このアプリ (`src-tauri`) を配るのは macOS だけ。Windows 版は TSF の DLL で、画面を持たない
/// (`THIRD-PARTY-NOTICES-windows.txt` はインストール先のフォルダーに置く)。
const THIRD_PARTY_NOTICES: &str = include_str!("../../THIRD-PARTY-NOTICES.txt");
/// 設定が変わったことを、開いている設定画面に知らせるイベント。
const SETTINGS_EVENT: &str = "settings-changed";

/// 辞書があるディレクトリを差し替える環境変数。開発時に使う。
const DATA_DIR_VARIABLE: &str = "KAYOIJI_DATA_DIR";

pub(crate) struct AppState {
    engine: Arc<Mutex<Engine>>,
    /// 変換の先頭の候補を選び直す言語モデルのファイル。
    pub(crate) neural: neural::Model,
    settings: Mutex<Settings>,
    settings_path: PathBuf,
    /// OS の入力メソッドとして動いているかどうか。
    input_method_running: bool,
    /// 起動時に読めなかった利用者のファイルと、その理由。
    startup_warnings: Vec<String>,
}

#[derive(Serialize)]
struct AppStatus {
    settings: Settings,
    input_method_running: bool,
    version: String,
    /// ビルドした時刻 (UNIX 時間の秒)。画面が表示するマシンのタイムゾーンで出す。
    built_at: u64,
    /// その時刻でのこのマシンのタイムゾーンの略称 (`JST`)。OS が持っていなければ `None`。
    built_zone: Option<String>,
    warnings: Vec<String>,
    neural: neural::Status,
}

/// ビルドした時刻 (UNIX 時間の秒)。`build.rs` が埋め込む。
fn built_at() -> u64 {
    env!("KAYOIJI_BUILT_AT")
        .parse()
        .expect("build.rs writes the time as a number")
}

/// `epoch` の時点での、このマシンのタイムゾーンの略称 (`JST`、夏時間なら `PDT`。文字の略称が無い地域は `+04`)。
///
/// WebView の `Intl` ではなく C ライブラリの tzdata に尋ねる。`Intl` は表示言語が使う略称しか持たず、
/// 英語表示の Mac (Asia/Tokyo) では `GMT+9` になる。
#[cfg(unix)]
fn zone_abbreviation(epoch: u64) -> Option<String> {
    let time = libc::time_t::try_from(epoch).ok()?;
    // SAFETY: `tm` はすべて 0 でも正しい値になる素のデータで、`localtime_r` はそこへ書くだけ。
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: どちらのポインタも呼び出しの間有効。
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() || tm.tm_zone.is_null() {
        return None;
    }
    // SAFETY: `localtime_r` は `tm_zone` に、C ライブラリが持ち続ける NUL 終端の名前を指させる。ここですぐ写す。
    let name = unsafe { std::ffi::CStr::from_ptr(tm.tm_zone) }.to_str().ok()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Windows のタイムゾーンには略称が無い。画面が WebView の名前で補う。
#[cfg(not(unix))]
fn zone_abbreviation(_epoch: u64) -> Option<String> {
    None
}

#[tauri::command]
fn app_status(app: AppHandle, state: State<'_, AppState>) -> AppStatus {
    AppStatus {
        settings: state.settings.lock().expect("settings lock").clone(),
        input_method_running: state.input_method_running,
        version: app.package_info().version.to_string(),
        built_at: built_at(),
        built_zone: zone_abbreviation(built_at()),
        warnings: state.startup_warnings.clone(),
        neural: state.neural.status(),
    }
}

#[tauri::command]
fn third_party_notices() -> &'static str {
    THIRD_PARTY_NOTICES
}

/// About の画面のボタンから開く。同期のコマンドの中でウインドウを作ると Windows で止まるので、async にしてある。
/// 作るのはメインスレッドに回す。入力メニューの項目 (メインスレッド) と同時に押されても、既存のウインドウを探してから
/// 作るまでが直列になり、同じラベルのウインドウが 2 つできない。
#[tauri::command]
async fn show_third_party_licenses(app: AppHandle) -> Result<(), String> {
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if let Err(error) = show_licenses_window(&handle) {
            eprintln!("kayoiji: licenses window: {error}");
        }
    })
    .map_err(|error| error.to_string())
}

/// 変換の学習をすべて消す。動いているエンジンにもすぐに効く。
#[tauri::command]
fn forget_learning(state: State<'_, AppState>) -> Result<(), String> {
    state.engine.lock().expect("engine lock").forget_learning().map_err(|error| error.to_string())
}

/// 言語モデルのダウンロードを始める。進み具合と結果は、設定画面に知らせる。
#[tauri::command]
fn download_neural_model(app: AppHandle) {
    neural::download(&app, sync_neural);
}

/// 言語モデルの補助プロセスを、設定とモデルの有無に合わせて起動する、または止める。
/// 補助プロセスの答えは入力先に反映するので、メインスレッドで扱う。
#[cfg(target_os = "macos")]
fn sync_neural(app: &AppHandle) {
    if let Err(error) = app.run_on_main_thread(imk::sync_chooser) {
        eprintln!("kayoiji: could not apply the settings: {error}");
    }
}

#[cfg(not(target_os = "macos"))]
fn sync_neural(_app: &AppHandle) {}

/// 変換の先頭の候補を言語モデルで選び直す設定が有効で、モデルがあれば、そのファイル。
#[cfg(target_os = "macos")]
pub(crate) fn neural_model(app: &AppHandle) -> Option<PathBuf> {
    let state = app.state::<AppState>();
    let enabled = state.settings.lock().expect("settings lock").neural_conversion;
    // 設定が無効なら、ファイルも調べない。
    enabled.then(|| state.neural.installed()).flatten().map(PathBuf::from)
}

/// 設定画面の内容を保存する。`learning` は入力メニューからも変わるので、画面が持っている値では書き換えない
/// (`set_learning`)。
#[tauri::command]
fn update_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    let learning = app.state::<AppState>().settings.lock().expect("settings lock").learning;
    store_settings(&app, Settings { learning, ..settings })
}

/// 確定した変換を学習に記録するかどうかを変える。
///
/// 保存できなくても、動いている間は効かせる。止めたつもりの利用者の入力を、記録し続けない。
#[tauri::command]
fn set_learning(app: AppHandle, enabled: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let settings = {
        let mut settings = state.settings.lock().expect("settings lock");
        settings.learning = enabled;
        settings.clone()
    };
    state.engine.lock().expect("engine lock").set_config(settings.engine_config());
    store_settings(&app, settings)
}

/// 設定を保存して、エンジンに反映する。
fn store_settings(app: &AppHandle, settings: Settings) -> Result<(), String> {
    let state = app.state::<AppState>();
    settings.validate()?;
    settings.save(&state.settings_path).map_err(|error| error.to_string())?;
    let config = settings.engine_config();
    *state.settings.lock().expect("settings lock") = settings;
    state.engine.lock().expect("engine lock").set_config(config);
    sync_neural(app);
    // 開いている設定画面に反映する。設定は保存できているので、知らせるのに失敗しても、保存の失敗にはしない。
    if let Err(error) = app.emit_to(SETTINGS_WINDOW, SETTINGS_EVENT, ()) {
        eprintln!("kayoiji: could not notify the settings window: {error}");
    }
    Ok(())
}

/// 確定した変換を学習に記録する設定かどうか。
#[cfg(target_os = "macos")]
pub(crate) fn learning_enabled(app: &AppHandle) -> bool {
    app.state::<AppState>().settings.lock().expect("settings lock").learning
}

/// 学習に記録するかどうかを切り替える。入力メニューから呼ぶ。
#[cfg(target_os = "macos")]
pub(crate) fn toggle_learning(app: &AppHandle) -> Result<(), String> {
    set_learning(app.clone(), !learning_enabled(app))
}

pub(crate) fn textpad_shortcut(app: &AppHandle) -> Option<Shortcut> {
    app.state::<AppState>()
        .settings
        .lock()
        .expect("settings lock")
        .textpad_shortcut()
        .ok()
}

/// 入力中の文字列の字種を変えるキー。
#[cfg(target_os = "macos")]
pub(crate) fn conversion_shortcuts(app: &AppHandle) -> Vec<(Shortcut, Key)> {
    let state = app.state::<AppState>();
    let settings = state.settings.lock().expect("settings lock");
    settings.conversion_shortcuts().unwrap_or_default()
}

/// セキュア入力で日本語入力に切り替えられない間、画面に知らせる設定かどうか。
#[cfg(target_os = "macos")]
pub(crate) fn secure_input_notice_enabled(app: &AppHandle) -> bool {
    app.state::<AppState>().settings.lock().expect("settings lock").secure_input_notice
}

fn data_dir(app: &App) -> tauri::Result<PathBuf> {
    match std::env::var_os(DATA_DIR_VARIABLE) {
        Some(directory) => Ok(PathBuf::from(directory)),
        None => app.path().resolve("data", BaseDirectory::Resource),
    }
}

pub(crate) fn show_settings_window(app: &AppHandle) -> tauri::Result<()> {
    let window = match app.get_webview_window(SETTINGS_WINDOW) {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, SETTINGS_WINDOW, WebviewUrl::App("settings".into()))
            .title("Kayoiji")
            .inner_size(600.0, 620.0)
            .build()?,
    };
    window.show()?;
    window.set_focus()
}

pub(crate) fn show_about_window(app: &AppHandle) -> tauri::Result<()> {
    let window = match app.get_webview_window(ABOUT_WINDOW) {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, ABOUT_WINDOW, WebviewUrl::App("about".into()))
            .title("About Kayoiji")
            .inner_size(340.0, 240.0)
            .resizable(false)
            .minimizable(false)
            .maximizable(false)
            .build()?,
    };
    window.show()?;
    window.set_focus()
}

pub(crate) fn show_licenses_window(app: &AppHandle) -> tauri::Result<()> {
    let window = match app.get_webview_window(LICENSES_WINDOW) {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, LICENSES_WINDOW, WebviewUrl::App("licenses".into()))
            .title("Third-Party Licenses")
            .inner_size(640.0, 560.0)
            .minimizable(false)
            .build()?,
    };
    window.show()?;
    window.set_focus()
}

fn setup(app: &mut App) -> Result<(), Box<dyn Error>> {
    // 入力メソッドは Dock にもアプリ切り替えにも出さない。
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    let config_dir = app.path().app_config_dir()?;
    let settings_path = config_dir.join("settings.toml");
    let data_directory = app.path().app_data_dir()?;
    let learning_path = data_directory.join("learning.json");

    // 利用者のファイルが読めなくても、入力メソッドは起動させる。起動しないと、選んでも何も打てなくなる。
    // 読めなかったファイルは既定の内容で代用して、設定画面に理由を出す。
    let mut startup_warnings = Vec::new();
    let settings = Settings::load(&settings_path).unwrap_or_else(|error| {
        startup_warnings.push(format!("{}: {error}", settings_path.display()));
        Settings::default()
    });
    let (learning, learning_error) = Learning::load_or_set_aside(&learning_path);
    startup_warnings.extend(learning_error.map(|error| format!("{}: {error}", learning_path.display())));
    for warning in &startup_warnings {
        eprintln!("kayoiji: {warning}");
    }

    let mut engine = open_engine(&data_dir(app)?, learning, settings.engine_config())?;
    let user_dictionary = data_directory.join(USER_DICTIONARY_FILE);
    engine.watch_user_dictionary(user_dictionary.clone());
    let unreadable = engine.take_error().map(|error| error.to_string());
    let skipped = engine
        .user_dictionary_problems()
        .iter()
        .map(|problem| format!("{} の {} 行目: {}", user_dictionary.display(), problem.line, problem.reason));
    for warning in unreadable.into_iter().chain(skipped) {
        eprintln!("kayoiji: {warning}");
        startup_warnings.push(warning);
    }
    let view = engine.view();
    let engine = Arc::new(Mutex::new(engine));

    app.manage(Overlay::new(view));
    #[cfg(target_os = "macos")]
    app.manage(secure_input::Notice::default());
    overlay::create(app.handle())?;

    #[cfg(target_os = "macos")]
    let input_method_running = imk::start(app.handle().clone(), Arc::clone(&engine));
    #[cfg(not(target_os = "macos"))]
    let input_method_running = false;

    app.manage(AppState {
        engine,
        neural: neural::Model::new(&data_directory.join("models")),
        settings: Mutex::new(settings),
        settings_path,
        input_method_running,
        startup_warnings,
    });
    // 入力メソッドとして起動されていない時 (開発時など) は、設定画面を開く。
    if input_method_running {
        sync_neural(app.handle());
        #[cfg(target_os = "macos")]
        secure_input::watch(app.handle().clone());
    } else {
        show_settings_window(app.handle())?;
    }
    Ok(())
}

pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(app_menu::without_quit);
    builder
        .setup(setup)
        .invoke_handler(tauri::generate_handler![
            app_status,
            update_settings,
            set_learning,
            download_neural_model,
            forget_learning,
            third_party_notices,
            show_third_party_licenses,
            #[cfg(target_os = "macos")]
            secure_input::secure_input_notice_ready,
            #[cfg(target_os = "macos")]
            secure_input::secure_input_notice_drawn,
            #[cfg(target_os = "macos")]
            updates::update_status,
            overlay::current_view,
            overlay::overlay_resize,
            #[cfg(target_os = "macos")]
            overlay::overlay_retype_clause
        ])
        .build(tauri::generate_context!())
        .expect("error while building the Kayoiji application")
        .run(|_app, event| {
            // 設定ウインドウを閉じても、入力メソッドとして動き続ける。
            if let RunEvent::ExitRequested { api, code: None, .. } = event {
                api.prevent_exit();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 配布物に入るクレートの `Cargo.toml` (アプリと、そのワークスペース内の依存)。
    /// テキストパッドの補助プロセスも、Kayoiji.app に入れて配る。
    const SHIPPED_MANIFESTS: [&str; 5] = [
        "Cargo.toml",
        "../crates/kayoiji-core/Cargo.toml",
        "../crates/kayoiji-neural/Cargo.toml",
        "../crates/kayoiji-zenz/Cargo.toml",
        "../textpad/src-tauri/Cargo.toml",
    ];

    #[test]
    fn third_party_notices_list_every_direct_dependency() {
        // Arrange
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let notices = std::fs::read_to_string(root.join("../THIRD-PARTY-NOTICES.txt")).expect("notices");
        let workspace: toml::Table =
            toml::from_str(&std::fs::read_to_string(root.join("../Cargo.toml")).expect("manifest")).expect("toml");
        let members: Vec<&str> = workspace["workspace"]["dependencies"]
            .as_table()
            .expect("workspace dependencies")
            .iter()
            .filter(|(_, spec)| spec.get("path").is_some())
            .map(|(name, _)| name.as_str())
            .collect();

        // Act
        let mut missing = Vec::new();
        for manifest in SHIPPED_MANIFESTS {
            let manifest: toml::Table =
                toml::from_str(&std::fs::read_to_string(root.join(manifest)).expect("manifest")).expect("toml");
            let tables = std::iter::once(manifest.get("dependencies")).chain(
                manifest
                    .get("target")
                    .and_then(|targets| targets.as_table())
                    .into_iter()
                    .flat_map(|targets| targets.values().map(|target| target.get("dependencies"))),
            );
            for name in tables.flatten().filter_map(|table| table.as_table()).flat_map(|table| table.keys()) {
                if !members.contains(&name.as_str()) && !notices.contains(&format!("\n  {name} ")) {
                    missing.push(name.clone());
                }
            }
        }

        // Assert: 足りなければ `pnpm notices` で作り直す。
        assert!(missing.is_empty(), "not in THIRD-PARTY-NOTICES.txt: {missing:?}");
    }

    #[test]
    fn the_build_time_is_embedded_as_seconds() {
        // 2026-01-01 00:00:00 UTC。ミリ秒や 0 が埋め込まれていれば、ここで分かる。
        let earliest = 1_767_225_600;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the clock is after 1970")
            .as_secs();

        let built_at = built_at();

        assert!((earliest..=now).contains(&built_at), "built_at = {built_at}");
    }

    #[cfg(unix)]
    #[test]
    fn the_time_zone_has_a_short_name_without_spaces() {
        // Act
        let zone = zone_abbreviation(1_800_000_000);

        // Assert: どの略称かはマシンによるが、長い名前 ("Japan Standard Time") ではないこと。
        let zone = zone.expect("the C library names the local time zone");
        assert!(!zone.is_empty() && !zone.contains(char::is_whitespace), "{zone}");
    }
}
