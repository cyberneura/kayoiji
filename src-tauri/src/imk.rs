//! macOS の InputMethodKit との接続。
//!
//! このプロセスの中で `IMKServer` を動かす。入力先のアプリケーションごとに、OS が
//! `KayoijiInputController` のインスタンスを作って打鍵を渡してくる。

use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kayoiji_check::review::{Event, Review, Reviewer};
use kayoiji_core::suggest::Suggestions;
use kayoiji_neural::chooser::{self, Chooser};
use kayoiji_check::spelling::{self, Guesses, Spelling};
use kayoiji_core::engine::{Composition, Engine, EngineConfig, InputMode, Key, Mode, Output, View};
use kayoiji_core::textpad;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{define_class, msg_send, sel, AllocAnyThread, ClassType, MainThreadMarker};
use objc2_app_kit::{
    NSControlStateValueOn, NSEvent, NSEventMask, NSEventModifierFlags,
    NSEventType, NSMarkedClauseSegmentAttributeName, NSMenu, NSMenuItem, NSRunningApplication, NSScreen,
    NSUnderlineStyle, NSUnderlineStyleAttributeName, NSWorkspace,
};
use objc2_foundation::{
    ns_string, NSAttributedString, NSBundle, NSMutableAttributedString, NSNotFound, NSNumber, NSRange, NSRect,
    NSString,
};
use objc2_input_method_kit::{IMKInputController, IMKServer};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::input_source;
use crate::keys::{self, translate, KeyPress};
use crate::overlay::{self, Rect};

/// Info.plist で、入力メソッドの接続名を指定するキー。
const CONNECTION_NAME_KEY: &str = "InputMethodConnectionName";
/// Info.plist の `ComponentInputModeDict` に書いた、入力モードの ID。メニューバーのアイコンは入力モードごとに決まる。
/// 入力ソースの一覧に Kayoiji が 1 つだけ並ぶように、有効にするのは設定に合う側の 1 つだけにする
/// (`sync_input_mode`)。直接入力に OS の入力モードは無く、OS の英字のキーボード配列に任せる。
const JAPANESE_MODE_ID: &str = "com.cyberneura.inputmethod.Kayoiji.Japanese";
const AUTO_MODE_ID: &str = "com.cyberneura.inputmethod.Kayoiji.Auto";
/// `setValue:forTag:client:` で、入力モードの切り替えを表すタグ (`kTextServiceInputModePropertyTag`、'imod')。
const INPUT_MODE_TAG: isize = 0x696D_6F64;
/// OS が入力モードを切り替えた直後に届く「かな」キーを、切り替えの一部とみなす時間。
/// 自動切り替えでこのキーを打鍵として扱うと、切り替えた直後に「次の入力を日本語にする」指定が入ってしまう。
/// ただし、OS が選んだのが設定と違う側のモードなら、このキーで設定の側のモードに入り直す。
const MODE_SWITCH_SETTLE: Duration = Duration::from_millis(300);
/// 英文チェックの補助プロセスの名前。アプリの実行ファイルと同じ場所に同梱する。
const REVIEW_HELPER: &str = "english-check";
/// 変換の先頭の候補を言語モデルで選び直す補助プロセス。
const CHOOSER_HELPER: &str = "kayoiji-zenz";
/// 補助プロセスが終わった時に、起動し直す回数の上限。モデルを読み込めない時に、起動し続けないようにする。
const CHOOSER_RESTARTS: u32 = 3;
/// 言語モデルに渡す、読みの直前にある文章の長さ (UTF-16 の単位)。モデルが使うのは末尾の 40 文字まで。
const CONTEXT_UNITS: usize = 80;
/// 英文チェックで、打鍵がこの時間止まったら、綴りの訂正候補を作り、言語モデルに訂正文と訳を頼む。
const CHECK_DELAY: Duration = Duration::from_millis(500);
/// 綴りの訂正候補を数語ずつ作る間隔。
const LOOKUP_INTERVAL: Duration = Duration::from_millis(30);
/// 綴りの検査の結果を、候補ウインドウに届けるイベント。
const SPELLING_EVENT: &str = "english-spelling";
/// 言語モデルの訂正文と訳を、候補ウインドウに届けるイベント。
const REVIEW_EVENT: &str = "english-review";
/// 言語モデルが答えられなかったことを、候補ウインドウに届けるイベント。
const REVIEW_FAILED_EVENT: &str = "english-review-failed";

/// 英文チェックで受け取っている英文に対する、綴りの検査の結果と言語モデルの答え。
#[derive(Default)]
struct EnglishCheck {
    /// 英文が変わるたびに増える番号。前の英文に対する依頼や答えを見分ける。
    id: u64,
    spelling: Option<Spelling>,
    review: Option<Review>,
}

impl EnglishCheck {
    /// Tab で英文と置き換える訂正案。言語モデルの訂正文があればそれ、無ければ綴りだけを直した文。
    /// モデルが直す所は無いと答えたら、スペルチェッカーだけが誤りとみなした単語 (固有名詞など) を
    /// 置き換えない。
    fn suggestion(&self) -> Option<String> {
        match &self.review {
            Some(review) if review.unchanged => None,
            Some(review) => Some(review.corrected.clone()),
            None => self.spelling.as_ref().and_then(|spelling| spelling.corrected.clone()),
        }
    }
}

/// 候補ウインドウに届ける、綴りの検査の結果。
#[derive(Clone, Serialize)]
struct SpellingReport {
    spelling: Option<Spelling>,
    /// 言語モデルが使えるかどうか。使えなければ、訂正文と訳は届かない。
    review_available: bool,
}

struct Runtime {
    app: AppHandle,
    engine: Arc<Mutex<Engine>>,
    /// 打鍵の時刻の基準。
    started: Instant,
    /// 打鍵を受け取っている入力先。打鍵の間隔が空いた時の確定に使う。
    client: Option<Retained<AnyObject>>,
    /// 入力先に未確定文字列を表示しているかどうか。
    has_preedit: bool,
    last_view: View,
    /// OS が最後に入力モードを切り替えた時刻。
    mode_switched_at: Option<Instant>,
    /// 入力先の切り替えなどで、未確定文字列をまとめて確定した回数。
    commit_count: u64,
    check: EnglishCheck,
    /// 英文チェックの訂正文と訳を作る補助プロセス。起動できていなければ `None`。
    reviewer: Option<Reviewer>,
    /// 変換の先頭の候補を言語モデルで選び直す補助プロセスと、起動するたびに変わる番号。設定が無効な時と、
    /// モデルが無い時は `None`。番号は、前の補助プロセスから遅れて届いた知らせを見分けるのに使う。
    chooser: Option<(u64, Chooser)>,
    chooser_starts: u64,
    /// 補助プロセスが終わって、起動し直した回数。
    chooser_restarts: u32,
    suggestions: Suggestions,
    /// 入力中の読みの直前にある文章。入力先から読むのは、未確定文字列を出し始めた時の 1 回だけ。
    context: Option<String>,
    /// テキストパッドを開いた時の入力先。閉じた時に戻る先と、流し込む先。
    textpad: Option<TextpadTarget>,
    /// 保持していないと、OS からの接続を受けられなくなる。
    _server: Retained<IMKServer>,
}

impl Runtime {
    /// 変換の先頭の候補を選び直すのをやめる。補助プロセスは、破棄すると終わる。
    fn stop_chooser(&mut self) {
        self.chooser = None;
        self.suggestions.clear();
        self.engine.lock().expect("engine lock").set_advised(false);
    }
}

struct TextpadTarget {
    /// 開くたびに変わる番号。前に開いた時の返事やタイマーが、今の流し込みを横取りしないようにする。
    session: u64,
    app: Option<Retained<NSRunningApplication>>,
    client: Retained<AnyObject>,
    /// テキストパッドを開いた後に、開いた時のアプリでつながり直した入力先。流し込む文章が届く前に
    /// つながり直すこともある。Electron のアプリは、つながり直した後は前の入力先で文字を受け付けない。
    reconnected: Option<Retained<AnyObject>>,
    /// 流し込む文章。入力先のアプリに戻って、入力先が入力メソッドにつながってから入れる。
    pending: Option<String>,
    /// 開いた時に入力中だった文字列。テキストパッドが返事をせずに終わったら、入力先に戻す。
    seed: String,
    /// 開いた時にエンジンから取り出した未確定文字列。エディターの準備ができて、エディターの入力先がつながったら、
    /// エンジンに戻してエディターに出し直す。出し直した後と、取り出すものが無かった時は `None`。
    carry: Option<Composition>,
    /// エディターが、開く指示のとおりの内容になった (`Reply::Ready`) 時刻。
    ready: Option<Instant>,
    /// 取り出した未確定文字列を、もうエディターに出し直さない。出し直す前に打鍵があった時に立てる。
    stale: bool,
    /// つながっている、テキストパッドのエディターの入力先。
    pad: Option<Retained<AnyObject>>,
    /// 未確定文字列をエディターに出し直してから、まだ打鍵していない。この間の Esc は、エディターを閉じる操作にする。
    untouched: bool,
    /// 開く指示を受け取った補助プロセスの世代。この世代が終わった時だけ、入力中だった文字列を戻す。
    helper: Option<u64>,
}

static TEXTPAD_SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// エディターの準備ができてから、取り出した未確定文字列をエディターに出し直せる時間。
///
/// エディターの入力先は、ウインドウが前面になった時につながる。これより遅れてつながるのは、利用者が入力ソースを
/// メニューで切り替えてから戻した時で、その間にエディターの内容は進んでいる。遅れた時は出し直さず、閉じる時に
/// 文字列として入れる。出し直す前に打鍵があった時も、出し直さない (`expire_textpad_carry`)。
const TEXTPAD_DELIVERY_WINDOW: Duration = Duration::from_secs(2);

/// テキストパッドから戻った入力先がつながるのを待つ時間。過ぎたら、開いた時の入力先に流し込む。
const TEXTPAD_INSERT_WAIT: Duration = Duration::from_millis(600);

thread_local! {
    // InputMethodKit のコールバックは、すべてメインスレッドで呼ばれる。
    static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: `IMKInputController` はサブクラス化を前提としたクラス。インスタンス変数は持たない。
    #[unsafe(super(IMKInputController))]
    #[name = "KayoijiInputController"]
    struct InputController;

    impl InputController {
        #[unsafe(method(recognizedEvents:))]
        fn recognized_events(&self, _client: Option<&AnyObject>) -> usize {
            NSEventMask::KeyDown.0 as usize
        }

        #[unsafe(method(handleEvent:client:))]
        fn handle_event(&self, event: Option<&NSEvent>, client: Option<&AnyObject>) -> bool {
            match (event, client) {
                (Some(event), Some(client)) => handle_key(event, client),
                _ => false,
            }
        }

        /// 入力先が切り替わる時や、未確定文字列の外をクリックした時に呼ばれる。
        #[unsafe(method(commitComposition:))]
        fn commit_composition(&self, client: Option<&AnyObject>) {
            commit_all(client);
        }

        /// 入力先が、この入力メソッドにつながった時に呼ばれる。
        #[unsafe(method(activateServer:))]
        fn activate_server(&self, client: Option<&AnyObject>) {
            if let Some(client) = client {
                let session = RUNTIME.with(|runtime| {
                    runtime.borrow().as_ref()?.textpad.as_ref().map(|target| target.session)
                });
                if let Some(session) = session {
                    if is_textpad(client) {
                        textpad_connected(client, session);
                    } else {
                        insert_textpad_text(Some(client), session);
                    }
                }
            }
        }

        #[unsafe(method(deactivateServer:))]
        fn deactivate_server(&self, client: Option<&AnyObject>) {
            if let Some(client) = client {
                forget_reconnected(client);
            }
            commit_all(client);
        }

        /// 入力メニューや「英数」「かな」キーで、OS が入力モードを切り替えた時に呼ばれる。
        #[unsafe(method(setValue:forTag:client:))]
        fn set_value(&self, _value: Option<&AnyObject>, tag: isize, client: Option<&AnyObject>) {
            if tag == INPUT_MODE_TAG {
                mode_selected(client);
            }
        }

        #[unsafe(method_id(menu))]
        fn menu(&self) -> Option<Retained<NSMenu>> {
            input_menu()
        }

        #[unsafe(method(showPreferences:))]
        fn show_preferences(&self, _sender: Option<&AnyObject>) {
            show_window(crate::show_settings_window);
        }

        #[unsafe(method(showAbout:))]
        fn show_about(&self, _sender: Option<&AnyObject>) {
            show_window(crate::show_about_window);
        }

        #[unsafe(method(toggleAutoSwitch:))]
        fn toggle_auto_switch(&self, _sender: Option<&AnyObject>) {
            let Some(app) = app_handle() else {
                return;
            };
            // 入力メソッドを選んでから 1 度も打鍵していないと、入力先をまだ覚えていない。
            // 覚えていないと、切り替えた入力モードを OS に伝えられず、アイコンが変わらない。
            // SAFETY: `client` は IMKInputController のメソッドで、今の入力先か nil を返す。
            let client: Option<Retained<AnyObject>> = unsafe { msg_send![self, client] };
            RUNTIME.with(|runtime| {
                if let Some(runtime) = runtime.borrow_mut().as_mut() {
                    runtime.client = runtime.client.take().or(client);
                }
            });
            if let Err(error) = crate::toggle_auto_switch(&app) {
                eprintln!("kayoiji: could not save the settings: {error}");
            }
        }
    }
);

fn app_handle() -> Option<AppHandle> {
    RUNTIME.with(|runtime| runtime.borrow().as_ref().map(|runtime| runtime.app.clone()))
}

/// 入力メニュー (メニューバーの入力ソースのメニュー) に足す項目。
/// InputMethodKit は、項目のアクションをコントローラーへ届ける。
fn input_menu() -> Option<Retained<NSMenu>> {
    let mtm = MainThreadMarker::new()?;
    let app = app_handle()?;
    let menu = NSMenu::new(mtm);
    let auto_switch = menu_item(mtm, ns_string!("英語と日本語を自動で切り替える"), sel!(toggleAutoSwitch:));
    if crate::auto_switch_enabled(&app) {
        auto_switch.setState(NSControlStateValueOn);
    }
    menu.addItem(&auto_switch);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&menu_item(mtm, ns_string!("Kayoiji の設定…"), sel!(showPreferences:)));
    menu.addItem(&menu_item(mtm, ns_string!("About Kayoiji"), sel!(showAbout:)));
    Some(menu)
}

fn menu_item(mtm: MainThreadMarker, title: &NSString, action: Sel) -> Retained<NSMenuItem> {
    // SAFETY: `action` は、どれも `InputController` に定義したメソッドのセレクター。
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), title, Some(action), ns_string!("")) }
}

fn show_window(show: fn(&AppHandle) -> tauri::Result<()>) {
    let Some(app) = app_handle() else {
        return;
    };
    if let Err(error) = show(&app) {
        eprintln!("kayoiji: window: {error}");
    }
}

/// 設定をエンジンに反映する。入力モードが変わる時は、入力中の文字列を入力先に確定する。
/// メインスレッドで呼ぶ。
pub fn set_config(engine: &Mutex<Engine>, config: EngineConfig) {
    let (output, view) = {
        let mut engine = engine.lock().expect("engine lock");
        let output = engine.set_config(config);
        (output, engine.view())
    };
    // OS の入力モードを替えると、入力先が外れる (`commit_all`) ことがある。その前に確定しておく。
    let client = RUNTIME.with(|runtime| runtime.borrow().as_ref().and_then(|runtime| runtime.client.clone()));
    if let Some(client) = client {
        apply(&client, output);
        refresh_overlay(&client, view);
    }
    sync_input_mode();
}

/// 入力メソッドのサーバーを起動する。入力メソッドのバンドルとして起動されていなければ `false` を返す。
pub fn start(app: AppHandle, engine: Arc<Mutex<Engine>>) -> bool {
    let bundle = NSBundle::mainBundle();
    let connection = bundle
        .objectForInfoDictionaryKey(&NSString::from_str(CONNECTION_NAME_KEY))
        .and_then(|value| value.downcast::<NSString>().ok());
    let (Some(connection), Some(identifier)) = (connection, bundle.bundleIdentifier()) else {
        return false;
    };
    // Info.plist のクラス名から探せるように、サーバーを作る前にクラスを登録する。
    let _ = InputController::class();
    // SAFETY: 接続名とバンドル ID は、どちらも実在する文字列。
    let server = unsafe {
        IMKServer::initWithName_bundleIdentifier(IMKServer::alloc(), Some(&connection), Some(&identifier))
    };
    let Some(server) = server else {
        return false;
    };
    let last_view = engine.lock().expect("engine lock").view();
    RUNTIME.with(|runtime| {
        *runtime.borrow_mut() = Some(Runtime {
            app,
            engine,
            started: Instant::now(),
            client: None,
            has_preedit: false,
            last_view,
            mode_switched_at: None,
            commit_count: 0,
            check: EnglishCheck::default(),
            reviewer: None,
            chooser: None,
            chooser_starts: 0,
            chooser_restarts: 0,
            suggestions: Suggestions::default(),
            context: None,
            textpad: None,
            _server: server,
        });
    });
    start_reviewer();
    sync_input_mode();
    true
}

/// OS の入力モードを、設定に合わせる。日本語入力と自動切り替えのうち、「かな」キーで入る側だけを
/// 有効にする。メニューバーのアイコンが、その側のものになる。
///
/// 自動切り替えの入力モードは追加の画面に出さないので、有効にしても有効にならない。自動切り替えでアイコンが
/// 通 になるのは、前の版で利用者が追加した自動切り替えが、まだ有効なままの時だけ。有効にできなければ
/// 日本語入力を残す (`keep_one_mode_enabled`) ので、入力できなくなることはない。
fn sync_input_mode() {
    let auto = RUNTIME.with(|runtime| {
        let runtime = runtime.borrow();
        let engine = runtime.as_ref()?.engine.lock().expect("engine lock");
        Some(engine.kana_key_mode() == InputMode::Auto)
    });
    match auto {
        Some(true) => input_source::keep_one_mode_enabled(AUTO_MODE_ID, JAPANESE_MODE_ID),
        Some(false) => input_source::keep_one_mode_enabled(JAPANESE_MODE_ID, AUTO_MODE_ID),
        None => {}
    }
}


/// 英文チェックの補助プロセスを起動する。起動できなくても、綴りの検査だけで英文チェックは使える。
/// 言語モデルが使えるかどうかは、起動した後に補助プロセスが知らせてくる。ここでは待たない。
fn start_reviewer() {
    let (Some(app), Ok(executable)) = (app_handle(), std::env::current_exe()) else {
        return;
    };
    let reviewer = Reviewer::start(&executable.with_file_name(REVIEW_HELPER), move |event| {
        let _ = app.run_on_main_thread(move || review_event(event));
    });
    RUNTIME.with(|runtime| {
        if let Some(runtime) = runtime.borrow_mut().as_mut() {
            runtime.reviewer = Some(reviewer);
        }
    });
}

/// 変換の先頭の候補を選び直す補助プロセスを、設定とモデルの有無に合わせて起動する、または止める。
/// メインスレッドで呼ぶ。起動できなくても、モデルを読み込めなくても、辞書だけの変換で動く。
pub fn sync_chooser() {
    let (Some(app), Ok(executable)) = (app_handle(), std::env::current_exe()) else {
        return;
    };
    let model = crate::neural_model(&app);
    let stopped = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        match (model, runtime.chooser.is_some()) {
            (Some(model), false) => {
                runtime.chooser_starts += 1;
                let generation = runtime.chooser_starts;
                let handle = app.clone();
                let chooser = Chooser::start(&executable.with_file_name(CHOOSER_HELPER), &model, move |event| {
                    let _ = handle.run_on_main_thread(move || chooser_event(generation, event));
                });
                runtime.chooser = Some((generation, chooser));
                None
            }
            (None, true) => {
                runtime.stop_chooser();
                Some(())
            }
            _ => None,
        }
    });
    if stopped.is_some() {
        crate::neural::set_running(&app, false);
    }
}

/// 補助プロセスからの知らせ。メインスレッドで呼ぶ。
fn chooser_event(generation: u64, event: chooser::Event) {
    let Some(app) = app_handle() else {
        return;
    };
    let current = RUNTIME.with(|runtime| {
        runtime.borrow().as_ref().and_then(|runtime| runtime.chooser.as_ref().map(|(current, _)| *current))
    });
    // 止めた、または起動し直した後に届いた、前の補助プロセスの知らせ。
    if current != Some(generation) {
        return;
    }
    match event {
        chooser::Event::Ready => {
            RUNTIME.with(|runtime| {
                if let Some(runtime) = runtime.borrow().as_ref() {
                    runtime.engine.lock().expect("engine lock").set_advised(true);
                }
            });
            crate::neural::set_running(&app, true);
        }
        chooser::Event::Chosen { id, surface } => {
            let replaced = RUNTIME.with(|runtime| {
                let mut runtime = runtime.borrow_mut();
                let runtime = runtime.as_mut()?;
                let now = runtime.started.elapsed().as_millis() as u64;
                let mut engine = runtime.engine.lock().expect("engine lock");
                let output = runtime.suggestions.answered(&mut engine, id, &surface, now)?;
                Some((runtime.client.clone()?, output, engine.view()))
            });
            if let Some((client, output, view)) = replaced {
                apply(&client, output);
                refresh_overlay(&client, view);
            }
        }
        chooser::Event::Unavailable(reason) => {
            eprintln!("kayoiji: the conversion model is not available: {reason}");
            let restarts = RUNTIME.with(|runtime| {
                let mut runtime = runtime.borrow_mut();
                let runtime = runtime.as_mut()?;
                runtime.stop_chooser();
                runtime.chooser_restarts += 1;
                Some(runtime.chooser_restarts)
            });
            crate::neural::set_running(&app, false);
            if restarts.is_some_and(|restarts| restarts <= CHOOSER_RESTARTS) {
                sync_chooser();
            }
        }
    }
}

/// 打鍵を入力先に反映した後に呼ぶ。かなを入力している間は、読みを言語モデルに渡しておく。
/// 変換を始めた時に答えが届いていなければ、届くのを待つ (`chooser_event`)。`pressed_at` は、打鍵を受け取った時刻。
fn suggest(client: &AnyObject, pressed_at: u64) {
    // 入力先を呼び出している間は RUNTIME を借用しない。
    let state = RUNTIME.with(|runtime| {
        let runtime = runtime.borrow();
        let runtime = runtime.as_ref()?;
        let available = runtime.chooser.as_ref().is_some_and(|(_, chooser)| chooser.is_available());
        (available && runtime.has_preedit).then_some((runtime.context.is_none(), runtime.commit_count))
    });
    let Some((needs_context, commit_count)) = state else {
        return;
    };
    let context = needs_context.then(|| context_before_preedit(client));
    let replaced = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        // 入力先が、文章を返す間に `commitComposition:` を呼び返した。読んだ文章は、確定する前のもの。
        if runtime.commit_count != commit_count {
            return None;
        }
        if let Some(context) = context {
            runtime.context = Some(context);
        }
        let now = runtime.started.elapsed().as_millis() as u64;
        let mut engine = runtime.engine.lock().expect("engine lock");
        let context = runtime.context.as_deref().unwrap_or_default();
        let advice = runtime.suggestions.after_key(&mut engine, context, pressed_at, now);
        if let (Some(ask), Some((_, chooser))) = (&advice.ask, &runtime.chooser) {
            chooser.request(ask.id, &ask.reading, &ask.context, &ask.conversions);
        }
        advice.output.map(|output| (output, engine.view()))
    });
    if let Some((output, view)) = replaced {
        apply(client, output);
        refresh_overlay(client, view);
    }
}

/// 未確定文字列の直前にある文章。入力先が返さなければ空。
fn context_before_preedit(client: &AnyObject) -> String {
    // SAFETY: `markedRange` と `selectedRange` は IMKTextInput のメソッドで、NSRange を返す。
    let marked: NSRange = unsafe { msg_send![client, markedRange] };
    let selected: NSRange = unsafe { msg_send![client, selectedRange] };
    let start = if marked.location == NSNotFound as usize { selected.location } else { marked.location };
    if start == NSNotFound as usize || start == 0 {
        return String::new();
    }
    let length = start.min(CONTEXT_UNITS);
    // SAFETY: `attributedSubstringFromRange:` は IMKTextInput のメソッドで、NSAttributedString か nil を返す。
    let before: Option<Retained<NSAttributedString>> =
        unsafe { msg_send![client, attributedSubstringFromRange: NSRange::new(start - length, length)] };
    let Some(before) = before else {
        return String::new();
    };
    // 範囲は UTF-16 の単位で切るので、絵文字などの途中から始まることがある。その文字列は UTF-8 にできないので、
    // UTF-16 のまま受け取って、半端な単位を置き換える。
    let text = before.string();
    let mut units = vec![0u16; text.length()];
    if !units.is_empty() {
        // SAFETY: `getCharacters:range:` は、範囲の長さだけの UTF-16 の単位をバッファに書く。バッファの長さは文字列と同じ。
        let _: () = unsafe { msg_send![&*text, getCharacters: units.as_mut_ptr(), range: NSRange::new(0, units.len())] };
    }
    last_line(&String::from_utf16_lossy(&units)).to_string()
}

/// 文章の最後の行。範囲の先頭で文字が途中から切れていれば、その文字を除く。
fn last_line(text: &str) -> &str {
    let line = text.rsplit(['\n', '\r']).next().unwrap_or_default();
    line.trim_start_matches(char::REPLACEMENT_CHARACTER)
}

/// 英文チェックで受け取っている英文が変わった時に、綴りを調べ直す。メインスレッドで呼ぶ。
///
/// ここでは、すでに調べた単語の訂正候補だけを付ける。新しい候補を作るのには 1 語あたり数十ミリ秒
/// かかるので、打鍵のたびには作らない。打鍵が止まったら、残りの候補を作り、訂正文と訳を頼む。
fn check_english(app: &AppHandle, text: &str) {
    let spelling = (!text.trim().is_empty()).then(|| spelling::check(text, Guesses::Known));
    let waits = spelling.is_some();
    let Some(id) = store_check(spelling.clone()) else {
        return;
    };
    report_spelling(app, spelling);
    if !waits {
        return;
    }
    let app = app.clone();
    let text = text.to_string();
    thread::spawn(move || {
        thread::sleep(CHECK_DELAY);
        let _ = app.clone().run_on_main_thread(move || complete_check(&app, id, &text, true));
    });
}

/// 英文が変わったことを記録して、新しい番号を返す。前の英文に対する依頼と答えは、番号が違うので捨てられる。
fn store_check(spelling: Option<Spelling>) -> Option<u64> {
    RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        runtime.check = EnglishCheck {
            id: runtime.check.id + 1,
            spelling,
            review: None,
        };
        Some(runtime.check.id)
    })
}

fn current_check_id() -> Option<u64> {
    RUNTIME.with(|runtime| runtime.borrow().as_ref().map(|runtime| runtime.check.id))
}

fn report_spelling(app: &AppHandle, spelling: Option<Spelling>) {
    let review_available = RUNTIME.with(|runtime| {
        let runtime = runtime.borrow();
        runtime
            .as_ref()
            .and_then(|runtime| runtime.reviewer.as_ref())
            .is_some_and(Reviewer::is_available)
    });
    let report = SpellingReport {
        spelling,
        review_available,
    };
    if let Err(error) = app.emit_to(overlay::LABEL, SPELLING_EVENT, report) {
        eprintln!("kayoiji: candidate window: {error}");
    }
}

/// 打鍵が止まった。待っている間に英文が変わっていなければ、残りの訂正候補を作り、訂正文と訳を頼む。
///
/// 訂正候補は 1 回に数語ずつ作り、残りがあれば間を置いて続ける。その間に届いた打鍵を先に処理するため。
/// 訂正文と訳を頼むのは最初の 1 回 (`ask_review`) だけ。
fn complete_check(app: &AppHandle, id: u64, text: &str, ask_review: bool) {
    if current_check_id() != Some(id) {
        return;
    }
    let spelling = spelling::check(text, Guesses::Lookup);
    let pending = spelling.pending;
    RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let Some(runtime) = runtime.as_mut() else {
            return;
        };
        runtime.check.spelling = Some(spelling.clone());
        if let Some(reviewer) = runtime.reviewer.as_ref().filter(|_| ask_review) {
            reviewer.request(id, text);
        }
    });
    report_spelling(app, Some(spelling));
    if !pending {
        return;
    }
    let app = app.clone();
    let text = text.to_string();
    thread::spawn(move || {
        thread::sleep(LOOKUP_INTERVAL);
        let _ = app.clone().run_on_main_thread(move || complete_check(&app, id, &text, false));
    });
}

/// 補助プロセスからの知らせ。メインスレッドで呼ぶ。答えを待つ間に英文が変わっていたら捨てる。
fn review_event(event: Event) {
    let (id, review) = match event {
        Event::Review(review) => (Some(review.id), Some(review)),
        Event::Failed { id } => (Some(id), None),
        Event::Unavailable(reason) => {
            eprintln!("kayoiji: the language model is not available: {reason}");
            (None, None)
        }
    };
    let app = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        if id.is_some_and(|id| id != runtime.check.id) {
            return None;
        }
        runtime.check.review = review.clone();
        Some(runtime.app.clone())
    });
    let Some(app) = app else {
        return;
    };
    let sent = match review {
        Some(review) => app.emit_to(overlay::LABEL, REVIEW_EVENT, review),
        // 答えが来ないと分かったら、候補ウインドウが待ち続けないように知らせる。
        None => app.emit_to(overlay::LABEL, REVIEW_FAILED_EVENT, ()),
    };
    if let Err(error) = sent {
        eprintln!("kayoiji: candidate window: {error}");
    }
}

fn key_press(event: &NSEvent) -> KeyPress {
    let flags = event.modifierFlags();
    let shift = flags.contains(NSEventModifierFlags::Shift);
    let modified = flags.intersects(
        NSEventModifierFlags::Control | NSEventModifierFlags::Option | NSEventModifierFlags::Command,
    );
    // Control などを押した打鍵は、キーの元の文字で見分ける (Ctrl+J)。それ以外は、Shift を反映した
    // 文字を使う。Shift + 数字の記号などは、こちらにしか入っていない。
    let first = |characters: Option<Retained<NSString>>| {
        characters.and_then(|characters| characters.to_string().chars().next())
    };
    let character = if modified {
        first(event.charactersIgnoringModifiers())
    } else {
        first(event.characters()).or_else(|| first(event.charactersIgnoringModifiers()))
    };
    KeyPress {
        key_code: event.keyCode(),
        character: character.map(|character| crate::keys::with_shift(character, shift)),
        shift,
        control: flags.contains(NSEventModifierFlags::Control),
        option: flags.contains(NSEventModifierFlags::Option),
        command: flags.contains(NSEventModifierFlags::Command),
        repeat: event.isARepeat(),
    }
}

fn handle_key(event: &NSEvent, client: &AnyObject) -> bool {
    if event.r#type() != NSEventType::KeyDown {
        return false;
    }
    let press = key_press(event);
    // 入力先を呼び出している間は RUNTIME を借用しない。入力先からの呼び出しが
    // このコントローラーへ戻ってくることがある。
    let prepared = RUNTIME.with(|runtime| {
        let runtime = runtime.borrow();
        let mut engine = runtime.as_ref()?.engine.lock().expect("engine lock");
        // この先には、エンジンに渡さずに戻る打鍵がある。どの打鍵でも、言語モデルの答えで変換を置き換えられる時間を終わらせる。
        engine.touch();
        let key = translate(press, engine.view().mode);
        let reread = if key == Key::ForceJapanese {
            engine.reread_target()
        } else {
            String::new()
        };
        Some((key, reread))
    });
    let Some((key, reread)) = prepared else {
        return false;
    };
    if opens_textpad(press, client) {
        return true;
    }
    if closes_untouched_textpad(key, client) {
        return false;
    }
    expire_textpad_carry();
    // エンジンには渡さないが、入力先にも通さない。通すと、このキーで空白を入力する入力先がある。
    if key == Key::Henkan && settles_mode_switch() {
        return true;
    }
    // 確定済みの単語の読み直しは、その単語がキャレットの直前にある時だけ行う。無ければエンジンに
    // 渡さずに、キーを入力先へ通す。渡してしまうと、単語を日本語として覚えた上に、未確定文字列が
    // その時の選択範囲を置き換える。
    if !reread.is_empty() && reread_range(client, &reread).is_none() {
        return false;
    }
    let handled = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        // SAFETY: `client` は、この呼び出しの間有効な入力先のオブジェクト。
        runtime.client = unsafe { Retained::retain(client as *const AnyObject as *mut AnyObject) };
        let now = runtime.started.elapsed().as_millis() as u64;
        let mut engine = runtime.engine.lock().expect("engine lock");
        let mode_before = engine.input_mode();
        // 英文チェックの Tab は、受け取っている英文を訂正案に置き換える。
        let checking = mode_before == InputMode::English && !engine.preedit().is_empty();
        let correction = (key == Key::Tab && checking)
            .then(|| runtime.check.suggestion())
            .flatten();
        let mut output = match correction {
            Some(text) => engine.replace_english(&text),
            None => engine.handle(key, now),
        };
        // この打鍵で変換を始めていて、言語モデルの答えがもう届いていれば、入力先に出す前に置き換える。
        if let (Some(_), Some(context)) = (&runtime.chooser, &runtime.context) {
            if let Some(replaced) = runtime.suggestions.replace_at_start(&mut engine, context) {
                output = Output {
                    preedit: replaced.preedit,
                    focus: replaced.focus,
                    clauses: replaced.clauses,
                    ..output
                };
            }
        }
        if let Some(error) = engine.take_error() {
            eprintln!("kayoiji: could not save what was learned: {error}");
        }
        let deadline = engine.timeout_deadline().map(|deadline| deadline.saturating_sub(now));
        // 直接入力のまま押した「英数」でも選び直す。前に英字のキーボード配列を選べなかった時のやり直しになる。
        let left_for_direct =
            engine.input_mode() == InputMode::Direct && (mode_before != InputMode::Direct || key == Key::Muhenkan);
        Some((output, engine.view(), deadline, left_for_direct, now))
    });
    let Some((output, view, deadline, left_for_direct, pressed_at)) = handled else {
        return false;
    };
    let consumed = output.consumed;
    apply(client, output);
    refresh_overlay(client, view);
    suggest(client, pressed_at);
    if let Some(delay) = deadline {
        schedule_timeout(Duration::from_millis(delay + 1));
    }
    if left_for_direct {
        // 直接入力は、OS の英字のキーボード配列に任せる。メニューバーのアイコンが英字のものになる。
        input_source::select_ascii_layout();
    }
    consumed
}

/// 打鍵がテキストパッドを開くキーなら、入力中の文字列を持ってテキストパッドを開く。
fn opens_textpad(press: KeyPress, client: &AnyObject) -> bool {
    let Some(app) = app_handle() else {
        return false;
    };
    if !crate::textpad_shortcut(&app).is_some_and(|shortcut| keys::matches(press, &shortcut)) {
        return false;
    }
    // テキストパッドそのものの中では開き直さない。
    if is_textpad(client) {
        return false;
    }
    // 未確定文字列を消す前に、その位置を取る。エディターをそこに出す。
    let anchor = preedit_rect(client).map(|rect| textpad::Anchor {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    });
    // 前に送った文章の流し込みを待っている間に開き直したら、待っていた文章を先に入れる。
    // 入れないと、開き直した時に流し込みの対象が入れ替わって、その文章はどこにも入らない。
    flush_textpad_text();
    let taken = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        let mut engine = runtime.engine.lock().expect("engine lock");
        // かなの入力中と変換中は、状態ごと取り出して、エディターで続きから入力できるようにする。
        // 取り出した後のエンジンは空なので、エディターが開くまでの間の打鍵や入力先の切り替えは、普段どおりに動く。
        let carry = engine.take_composition();
        let seed = match &carry {
            Some(composition) => composition.text().to_string(),
            None => engine.commit_composition(),
        };
        let view = engine.view();
        drop(engine);
        // 前に開いた時に取り出した未確定文字列が、エディターに出し直されないまま残っていたら、今度のエディターの
        // 初めの内容に足す。前の入力先は、もう文字を受け付けないことがあるので、そこには戻さない。
        let inherited = runtime
            .textpad
            .as_mut()
            .and_then(|target| target.carry.take())
            .map(|composition| composition.text().to_string())
            .unwrap_or_default();
        let (initial, seed) = opening_texts(inherited, seed, carry.is_some());
        runtime.last_view = view.clone();
        // SAFETY: `client` は、この呼び出しの間有効な入力先のオブジェクト。
        let client = unsafe { Retained::retain(client as *const AnyObject as *mut AnyObject) }?;
        let target_app = NSWorkspace::sharedWorkspace().frontmostApplication();
        let target_pid = target_app.as_ref().map(|app| app.processIdentifier());
        let session = TEXTPAD_SESSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        runtime.textpad = Some(TextpadTarget {
            session,
            app: target_app,
            client,
            reconnected: None,
            pending: None,
            seed,
            // 未確定文字列として出し直すものは、エディターの初めの内容 (`initial`) にしない。両方に入れると 2 度入る。
            carry,
            ready: None,
            stale: false,
            pad: None,
            untouched: false,
            helper: None,
        });
        Some((initial, view, target_pid, session))
    });
    let Some((seed, view, target_pid, session)) = taken else {
        return false;
    };
    // 入力中の文字列はテキストパッドへ移すので、入力先には確定せずに消す。
    apply(
        client,
        Output {
            consumed: true,
            ..Output::default()
        },
    );
    if let Err(error) = overlay::hide(&app, view) {
        eprintln!("kayoiji: candidate window: {error}");
    }
    let request = textpad::Request::Open {
        session,
        seed,
        anchor,
        target_pid,
    };
    crate::textpad::open(&app, request, move |result| textpad_opened(session, result));
    true
}

/// 補助プロセスに開く指示を送り終えた。
fn textpad_opened(session: u64, result: std::io::Result<u64>) {
    match result {
        Ok(generation) => {
            let current = RUNTIME.with(|runtime| {
                let mut runtime = runtime.borrow_mut();
                let target = runtime.as_mut()?.textpad.as_mut().filter(|target| target.session == session)?;
                target.helper = Some(generation);
                Some(())
            });
            // 世代を覚える前に補助プロセスが終わっていたら、終わった知らせは対象を見つけられずに捨てられている。
            if current.is_some() && !crate::textpad::is_running(generation) {
                textpad_stopped(generation);
            }
        }
        Err(error) => {
            eprintln!("kayoiji: textpad: {error}");
            // 開けなかった。移すはずだった文字列を失わないように、開いた時の入力先にすぐ戻す。
            let restore = RUNTIME.with(|runtime| {
                let mut runtime = runtime.borrow_mut();
                let runtime = runtime.as_mut()?;
                let target = runtime.textpad.as_ref()?;
                if target.session != session || target.pending.is_some() {
                    return None;
                }
                let target = runtime.textpad.take()?;
                Some((target.seed, target.client))
            });
            if let Some((seed, client)) = restore.filter(|(seed, _)| !seed.is_empty()) {
                insert_text(&client, &seed);
            }
        }
    }
}

/// 流し込みを待っている文章があれば、すぐに入れる。つながり直した入力先が無ければ、開いた時の入力先に入れる。
fn flush_textpad_text() {
    let waiting = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        runtime.textpad.as_ref()?.pending.as_ref()?;
        let target = runtime.textpad.take()?;
        Some((target.pending?, target.reconnected.unwrap_or(target.client)))
    });
    if let Some((text, client)) = waiting {
        insert_text(&client, &text);
    }
}

/// テキストパッドの補助プロセスが終わった。返事を受け取らないままの流し込みの対象が残っていたら、
/// 開いた時に入力中だった文字列を、送った文章と同じ手順で入力先に戻す (つながり直した入力先を待つ)。
/// `generation` は終わった補助プロセスの世代。起動し直した補助プロセスで開いた対象には触らない。
pub fn textpad_stopped(generation: u64) {
    let orphaned = RUNTIME.with(|runtime| {
        let runtime = runtime.borrow();
        let target = runtime.as_ref()?.textpad.as_ref()?;
        (target.pending.is_none() && target.helper == Some(generation)).then_some(target.session)
    });
    if let Some(session) = orphaned {
        finish_textpad(session, None);
    }
}

/// テキストパッドの文章を入力先に入れる。変換の確定と同じく、未確定文字列を出してから、文章で置き換えて確定する。
///
/// 打鍵の処理の外から確定文字列だけを入れると、xterm.js のターミナル (Orca など) は、keydown の後の keyup を
/// 見ていない間、その文字を捨てる。テキストパッドを開くキーの keyup は、前面になったテキストパッドに届くので、
/// 戻った直後のターミナルはこの状態にある。未確定文字列の確定は、キーの状態に関係なく受け取る。
fn insert_text(client: &AnyObject, text: &str) {
    let marked = NSString::from_str(marked_part(text));
    let text = NSString::from_str(text);
    let not_found = NSRange::new(NSNotFound as usize, 0);
    let caret = NSRange::new(marked.length(), 0);
    // SAFETY: どちらも IMKTextInput のメソッド。文字列と範囲は呼び出しの間有効。
    let _: () =
        unsafe { msg_send![client, setMarkedText: &*marked, selectionRange: caret, replacementRange: not_found] };
    let _: () = unsafe { msg_send![client, insertText: &*text, replacementRange: not_found] };
}

/// 流し込む文章のうち、未確定文字列として先に出す部分。1 行目だけにする。
///
/// WebKit の入力欄は、改行を含む文字列を未確定文字列にできない。前の行を確定済みの文字として入れてしまい、
/// 続く確定で文章の全体が入ると、前の行が 2 度入る。1 行目が空の時は、未確定文字列が始まるように空白を出す。
fn marked_part(text: &str) -> &str {
    match text.lines().next() {
        Some(line) if !line.is_empty() => line,
        _ => " ",
    }
}

/// 入力先が、テキストパッドのエディターか。
fn is_textpad(client: &AnyObject) -> bool {
    // SAFETY: `bundleIdentifier` は IMKTextInput のメソッドで、NSString か nil を返す。
    let bundle: Option<Retained<NSString>> = unsafe { msg_send![client, bundleIdentifier] };
    bundle.is_some_and(|bundle| bundle.to_string() == textpad::HELPER_BUNDLE_ID)
}

/// テキストパッドのエディターの入力先が、入力メソッドにつながった。
fn textpad_connected(client: &AnyObject, session: u64) {
    RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let Some(target) = runtime.as_mut().and_then(|runtime| runtime.textpad.as_mut()) else {
            return;
        };
        if target.session == session {
            // SAFETY: `client` は、この呼び出しの間有効な入力先のオブジェクト。
            target.pad = unsafe { Retained::retain(client as *const AnyObject as *mut AnyObject) };
        }
    });
    deliver_to_textpad(session);
}

/// テキストパッドのエディターが、開く指示のとおりの内容になった。
pub fn textpad_ready(session: u64) {
    RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let Some(target) = runtime.as_mut().and_then(|runtime| runtime.textpad.as_mut()) else {
            return;
        };
        if target.session == session {
            target.ready = Some(Instant::now());
        }
    });
    deliver_to_textpad(session);
}

/// 開いた時に取り出した未確定文字列を、エンジンに戻して、エディターに出し直す。
///
/// 出し直すのは、エディターの準備ができて、エディターの入力先がつながった後。準備の前に出すと、エディターが内容を
/// 作り直す時に消える。出し直せない時 (取り出した後に何か入力した、入力モードが変わった、つながるのが遅れた) は、
/// 何もせずに持ち続ける。エディターを閉じる時に、文字列として入力先に入る (`finish_textpad`)。
fn deliver_to_textpad(session: u64) {
    let delivered = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        let target = runtime.textpad.as_mut()?;
        if target.session != session || target.stale || target.ready?.elapsed() > TEXTPAD_DELIVERY_WINDOW {
            return None;
        }
        let pad = target.pad.clone()?;
        let composition = target.carry.take()?;
        let mut engine = runtime.engine.lock().expect("engine lock");
        match engine.restore_composition(composition) {
            Ok(output) => {
                let view = engine.view();
                drop(engine);
                // 続きの打鍵と、打鍵の間隔のタイマーの相手を、エディターにする。
                runtime.client = Some(pad.clone());
                if let Some(target) = runtime.textpad.as_mut() {
                    target.untouched = true;
                }
                Some((pad, output, view))
            }
            Err(composition) => {
                drop(engine);
                runtime.textpad.as_mut()?.carry = Some(composition);
                None
            }
        }
    });
    let Some((pad, output, view)) = delivered else {
        return;
    };
    apply(&pad, output);
    refresh_overlay(&pad, view);
}

/// 取り出した未確定文字列を、エディターに出し直す前に打鍵があった。もう出し直さない。
///
/// 出し直す前の打鍵は、利用者が入力モードを切り替えたか、別の文字を打ち始めたことを表す。その後で出し直すと、
/// エディターの内容が進んだ所や、送る文章を画面が読み取った後に出て、送った文章にも入力先にも入らないことがある。
/// 出し直さなかった分は、閉じる時に文字列として入力先に入る。
fn expire_textpad_carry() {
    RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        if let Some(target) = runtime.as_mut().and_then(|runtime| runtime.textpad.as_mut()) {
            target.stale |= target.carry.is_some();
        }
    });
}

/// エディターに出し直した未確定文字列に触らないまま押した Esc か。そうなら、未確定文字列を消して、キーをエディターに通す。
///
/// 通した Esc で、エディターは送らずに閉じて、元の文字列が入力先に戻る。エンジンに渡すと、Esc は未確定文字列の
/// 取り消しに使われて、閉じるのにもう 1 度押すことになる。自動切り替えでは、取り消した読みを英語として覚えてしまう。
fn closes_untouched_textpad(key: Key, client: &AnyObject) -> bool {
    let untouched = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let target = runtime.as_mut()?.textpad.as_mut()?;
        // 出し直した後の最初の打鍵で、印を外す。
        std::mem::take(&mut target.untouched).then_some(())
    });
    if untouched.is_none() || key != Key::Escape || !is_textpad(client) {
        return false;
    }
    let cleared = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        let mut engine = runtime.engine.lock().expect("engine lock");
        engine.reset();
        let view = engine.view();
        drop(engine);
        runtime.last_view = view.clone();
        Some((runtime.app.clone(), view))
    });
    let Some((app, view)) = cleared else {
        return false;
    };
    apply(
        client,
        Output {
            consumed: true,
            ..Output::default()
        },
    );
    if let Err(error) = overlay::hide(&app, view) {
        eprintln!("kayoiji: candidate window: {error}");
    }
    true
}

/// テキストパッドを開く時の、エディターの初めの内容と、送らずに閉じた時に入力先へ戻す文字列。
///
/// `inherited` は、前に開いた時に取り出して、エディターに出し直せなかった文字列。`seed` は、今入力中だった文字列。
/// `carried` は、`seed` を未確定文字列として後で出し直すか。出し直すものは、初めの内容に入れない。両方に入れると 2 度入る。
fn opening_texts(inherited: String, seed: String, carried: bool) -> (String, String) {
    let initial = if carried {
        inherited.clone()
    } else {
        inherited.clone() + &seed
    };
    (initial, inherited + &seed)
}

/// テキストパッドが閉じた時に、入力先に入れる文字列。
///
/// `sent` は送った文章。`undelivered` は、エディターに出し直せなかった未確定文字列で、エディターの内容に入っていないので、
/// 送った文章の前に足す。送らずに閉じた時は、開く前に入力中だった文字列 (`seed`) を戻す。
fn closing_text(sent: Option<String>, undelivered: Option<String>, seed: &str) -> Option<String> {
    match sent {
        Some(sent) => Some(undelivered.unwrap_or_default() + &sent),
        None => Some(seed.to_string()).filter(|seed| !seed.is_empty()),
    }
}

/// エンジンの未確定文字列が、テキストパッドのエディターのもので、外れた入力先 (`leaving`) がエディターではないか。
///
/// エディターに出し直した未確定文字列は、エディターのもの。開いた時の入力先が外れた知らせは、出し直した後に
/// 届くことがある。その知らせで確定すると、元の入力先に入った上に、閉じた時にもう一度戻る。
fn belongs_to_pad<T: ?Sized>(pad: Option<&T>, current: Option<&T>, leaving: Option<&T>) -> bool {
    let Some(pad) = pad else {
        return false;
    };
    current.is_some_and(|current| std::ptr::eq(pad, current)) && leaving.is_some_and(|leaving| !std::ptr::eq(pad, leaving))
}

/// 入力先が入力メソッドから外れた。テキストパッドの流し込み先として覚えていたなら忘れる。
/// 外れた入力先は、アプリによっては文字を受け付けない。
fn forget_reconnected(client: &AnyObject) {
    RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let Some(target) = runtime.as_mut().and_then(|runtime| runtime.textpad.as_mut()) else {
            return;
        };
        if target
            .reconnected
            .as_ref()
            .is_some_and(|reconnected| std::ptr::eq(&**reconnected, client))
        {
            target.reconnected = None;
        }
        if target.pad.as_ref().is_some_and(|pad| std::ptr::eq(&**pad, client)) {
            target.pad = None;
        }
    });
}

/// テキストパッドが閉じた。開いた時のアプリへは、テキストパッドが前面を譲って戻している。
/// `text` があれば、そのアプリの入力先に流し込む。
pub fn finish_textpad(session: u64, text: Option<String>) {
    let finished = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        if runtime.textpad.as_ref()?.session != session {
            return None;
        }
        // エディターで入力中だった未確定文字列は、送った文章に入っているか、閉じて捨てたもの。エンジンに残すと、
        // 戻った入力先での次の打鍵が、その続きになる。エディターの入力先が外れる知らせは、これより後に届くことがある。
        let composing_in_pad = match (&runtime.textpad.as_ref()?.pad, &runtime.client) {
            (Some(pad), Some(client)) => std::ptr::eq(&**pad, &**client),
            _ => false,
        };
        let view = composing_in_pad.then(|| {
            let mut engine = runtime.engine.lock().expect("engine lock");
            engine.reset();
            engine.view()
        });
        if let Some(view) = &view {
            runtime.client = None;
            runtime.has_preedit = false;
            runtime.last_view = view.clone();
        }
        let target = runtime.textpad.as_mut()?;
        target.pad = None;
        let undelivered = target.carry.take().map(|composition| composition.text().to_string());
        let waiting = match closing_text(text, undelivered, &target.seed) {
            Some(text) => {
                target.pending = Some(text);
                Some(target.reconnected.clone())
            }
            None => {
                runtime.textpad = None;
                None
            }
        };
        Some((runtime.app.clone(), view, waiting))
    });
    let Some((app, view, waiting)) = finished else {
        return;
    };
    if let Some(view) = view {
        if let Err(error) = overlay::hide(&app, view) {
            eprintln!("kayoiji: candidate window: {error}");
        }
    }
    let Some(reconnected) = waiting else {
        return;
    };
    if let Some(client) = reconnected {
        insert_textpad_text(Some(&client), session);
        return;
    }
    thread::spawn(move || {
        thread::sleep(TEXTPAD_INSERT_WAIT);
        let _ = app.run_on_main_thread(move || insert_textpad_text(None, session));
    });
}

/// 流し込む文章があれば、入力先に入れる。`client` が無ければ、テキストパッドを開いた時の入力先に入れる。
/// 戻ったアプリでは、入力先が入力メソッドにつながり直す (`activateServer:`) ので、その入力先を使う。
/// 開いた時の入力先は、アプリによっては、つながり直した後は文字を受け付けない。
fn insert_textpad_text(client: Option<&AnyObject>, session: u64) {
    // テキストパッドそのものの入力先は、開いている間につながる。そこには流し込まない。
    if client.is_some_and(is_textpad) {
        return;
    }
    // SAFETY: `bundleIdentifier` は IMKTextInput のメソッドで、NSString か nil を返す。
    let bundle: Option<Retained<NSString>> = client.and_then(|client| unsafe { msg_send![client, bundleIdentifier] });
    let taken = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        let target = runtime.textpad.as_mut()?;
        if target.session != session {
            return None;
        }
        // 別のアプリの入力先には入れない。開いた時のアプリが分からなければ、どのアプリの入力先かを
        // 確かめられないので、つながり直した入力先は使わない。待つ時間が過ぎたら、開いた時の入力先に入れる。
        let target_bundle = target.app.as_ref().and_then(|app| app.bundleIdentifier());
        if client.is_some() && (target_bundle.is_none() || bundle != target_bundle) {
            return None;
        }
        if target.pending.is_none() {
            // 文章がまだ届いていない。届いた時に使えるように、つながり直した入力先を覚えておく。
            if let Some(client) = client {
                // SAFETY: `client` は、この呼び出しの間有効な入力先のオブジェクト。
                target.reconnected = unsafe { Retained::retain(client as *const AnyObject as *mut AnyObject) };
            }
            return None;
        }
        let target = runtime.textpad.take()?;
        Some((target.pending?, target.client))
    });
    let Some((text, saved)) = taken else {
        return;
    };
    insert_text(client.unwrap_or(&saved), &text);
}

/// 今届いた「かな」キーが、OS が済ませた入力モードの切り替えの一部かどうか。
///
/// OS は、日本語入力と自動切り替えのどちらが設定されているかを知らない。「かな」キーで OS が選んだのが
/// 設定と違う側のモードなら、切り替えはまだ済んでいない。エンジンに渡して、設定の側のモードに入り直す。
fn settles_mode_switch() -> bool {
    RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let Some(runtime) = runtime.as_mut() else {
            return false;
        };
        let just_switched = runtime
            .mode_switched_at
            .is_some_and(|switched| switched.elapsed() < MODE_SWITCH_SETTLE);
        let mut engine = runtime.engine.lock().expect("engine lock");
        let settles = just_switched && engine.input_mode() == engine.kana_key_mode();
        if settles {
            // 切り替えの一部とみなすのは、切り替えの後の最初の「かな」だけ。続けて押した 2 度目まで
            // 吸い込むと、2 度押しがエンジンに届かない。
            runtime.mode_switched_at = None;
            // エンジンに渡さない打鍵も、「かな」の 2 度押しの 1 度目には数える。数えないと、英字の
            // キーボード配列から英文チェックに入るのに、「かな」を 3 度押すことになる。
            engine.mark_henkan(runtime.started.elapsed().as_millis() as u64);
        }
        settles
    })
}

/// 読み直す単語がキャレットの直前にあれば、その範囲を返す。選択範囲がある時は `None`。
///
/// 単語を確定した後に利用者がクリックでキャレットを動かしても、入力メソッドには通知されない。
/// 文字数だけで消すと別の文字列を消してしまうので、直前の文字列が一致する時だけ置き換える。
/// 直前の文字列を返さない入力先では、確定済みの単語の読み直しはできない。
fn reread_range(client: &AnyObject, reread: &str) -> Option<NSRange> {
    let length = reread.encode_utf16().count();
    // SAFETY: `selectedRange` は IMKTextInput のメソッドで、NSRange を返す。
    let selected: NSRange = unsafe { msg_send![client, selectedRange] };
    if selected.location == NSNotFound as usize || selected.length != 0 || selected.location < length {
        return None;
    }
    let range = NSRange::new(selected.location - length, length);
    // SAFETY: `attributedSubstringFromRange:` は IMKTextInput のメソッドで、NSAttributedString か nil を返す。
    let before: Option<Retained<NSAttributedString>> =
        unsafe { msg_send![client, attributedSubstringFromRange: range] };
    (before?.string().to_string() == reread).then_some(range)
}

/// エンジンの出力を入力先へ反映する。
fn apply(client: &AnyObject, output: Output) {
    let state = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        let had_preedit = std::mem::replace(&mut runtime.has_preedit, !output.preedit.is_empty());
        // 確定すると、読みの直前にある文章が変わる。未確定文字列が無くなった後は、キャレットが動いているかもしれない。
        if !output.commit.is_empty() || output.preedit.is_empty() {
            runtime.context = None;
        }
        Some((had_preedit, runtime.commit_count))
    });
    let Some((had_preedit, commit_count)) = state else {
        return;
    };
    let not_found = NSRange::new(NSNotFound as usize, 0);
    let mut replacement = not_found;
    if !output.reread.is_empty() {
        replacement = reread_range(client, &output.reread).unwrap_or(not_found);
    }
    if !output.commit.is_empty() {
        let text = NSString::from_str(&output.commit);
        // SAFETY: `insertText:replacementRange:` は IMKTextInput のメソッド。文字列は呼び出しの間有効。
        let _: () = unsafe { msg_send![client, insertText: &*text, replacementRange: replacement] };
        replacement = not_found;
        // 入力先が確定の最中に `commitComposition:` を呼び返すと、その中でエンジンの未確定文字列は
        // 確定されて無くなる。ここで古い未確定文字列を表示すると、エンジンと食い違ったまま残る。
        let committed_inside = RUNTIME.with(|runtime| {
            runtime
                .borrow()
                .as_ref()
                .is_none_or(|runtime| runtime.commit_count != commit_count)
        });
        if committed_inside {
            return;
        }
    }
    // 確定すると未確定文字列は消える。何も確定せずに空になった時は、明示的に消す。
    let must_clear = had_preedit && output.commit.is_empty();
    if output.preedit.is_empty() && !must_clear && replacement.location == NSNotFound as usize {
        return;
    }
    let text = NSString::from_str(&output.preedit);
    let utf16_len =
        |skip: usize, take: usize| -> usize { output.preedit.chars().skip(skip).take(take).map(char::len_utf16).sum() };
    // 変換中は、候補を選んでいる文節を選択範囲として示す。それ以外は末尾にキャレットを置く。
    let selection = match output.focus {
        Some((start, length)) => NSRange::new(utf16_len(0, start), utf16_len(start, length)),
        None => NSRange::new(text.length(), 0),
    };
    let attributed = marked_clauses(&text, &output, utf16_len);
    let marked: &AnyObject = match &attributed {
        Some(attributed) => attributed,
        None => &text,
    };
    // SAFETY: `setMarkedText:selectionRange:replacementRange:` は IMKTextInput のメソッド。
    // 文字列と範囲は呼び出しの間有効。
    let _: () = unsafe {
        msg_send![
            client,
            setMarkedText: marked,
            selectionRange: selection,
            replacementRange: replacement
        ]
    };
}

/// 入力先に渡す未確定文字列。変換中は文節ごとに下線を引き、候補を選んでいる文節を太い下線にする。
/// 選択範囲だけでは、候補を選んでいる文節を描き分けない入力先がある。
fn marked_clauses(
    text: &NSString,
    output: &Output,
    utf16_len: impl Fn(usize, usize) -> usize,
) -> Option<Retained<NSMutableAttributedString>> {
    if output.clauses.is_empty() {
        return None;
    }
    let attributed = NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), text);
    let mut start = 0;
    for (index, &length) in output.clauses.iter().enumerate() {
        let range = NSRange::new(utf16_len(0, start), utf16_len(start, length));
        let focused = output.focus.is_some_and(|(focus, _)| focus == start);
        let style = if focused {
            NSUnderlineStyle::Thick
        } else {
            NSUnderlineStyle::Single
        };
        // SAFETY: 下線の値は NSUnderlineStyle の NSNumber、文節の値は文節の番号の NSNumber。
        // 範囲は文字列の中にある。
        unsafe {
            attributed.addAttribute_value_range(
                NSUnderlineStyleAttributeName,
                &NSNumber::new_isize(style.0),
                range,
            );
            attributed.addAttribute_value_range(
                NSMarkedClauseSegmentAttributeName,
                &NSNumber::new_usize(index),
                range,
            );
        }
        start += length;
    }
    Some(attributed)
}

/// 未確定文字列の先頭の位置を、左上を原点とする座標で返す。
fn preedit_rect(client: &AnyObject) -> Option<Rect> {
    let mtm = MainThreadMarker::new()?;
    let mut rect = NSRect::ZERO;
    // SAFETY: `attributesForCharacterIndex:lineHeightRectangle:` は IMKTextInput のメソッド。
    // `rect` は呼び出しの間有効で、戻り値の辞書は使わない。
    let _: Option<Retained<AnyObject>> =
        unsafe { msg_send![client, attributesForCharacterIndex: 0usize, lineHeightRectangle: &mut rect] };
    if rect.size.height <= 0.0 {
        return None;
    }
    // AppKit の座標は、主画面の左下が原点で上向き。
    let primary_height = NSScreen::screens(mtm).firstObject()?.frame().size.height;
    Some(Rect {
        x: rect.origin.x,
        y: primary_height - rect.origin.y - rect.size.height,
        width: rect.size.width,
        height: rect.size.height,
    })
}

fn refresh_overlay(client: &AnyObject, view: View) {
    let app = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        if runtime.last_view == view {
            return None;
        }
        runtime.last_view = view.clone();
        Some(runtime.app.clone())
    });
    let Some(app) = app else {
        return;
    };
    let anchor = if overlay::is_hidden(&view) {
        None
    } else {
        preedit_rect(client)
    };
    // 英文チェックを抜けた時も呼ぶ。空の英文として記録し直すと、前の英文への依頼と答えが捨てられる。
    let english = if view.mode == Mode::Checking {
        view.reading.clone()
    } else {
        String::new()
    };
    if let Err(error) = overlay::update(&app, view, anchor) {
        eprintln!("kayoiji: candidate window: {error}");
    }
    check_english(&app, &english);
}

/// 表示中の未確定文字列を、そのまま確定する。
fn commit_all(client: Option<&AnyObject>) {
    let committed = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        let pad = runtime.textpad.as_ref().and_then(|target| target.pad.as_deref());
        if belongs_to_pad(pad, runtime.client.as_deref(), client) {
            return None;
        }
        runtime.client = None;
        // 入力先が替わる。前の入力先の文章を、次の入力先の読みの直前にある文章として使わない。
        runtime.context = None;
        runtime.commit_count += 1;
        // 確定した英文に対する訂正案を残さない。残すと、次の Tab がその訂正案に使われて消える。
        runtime.check = EnglishCheck {
            id: runtime.check.id + 1,
            ..EnglishCheck::default()
        };
        let mut engine = runtime.engine.lock().expect("engine lock");
        let commit = engine.commit_composition();
        Some((commit, engine.view(), runtime.app.clone()))
    });
    let Some((commit, view, app)) = committed else {
        return;
    };
    if let Some(client) = client {
        apply(
            client,
            Output {
                consumed: true,
                reread: String::new(),
                commit,
                preedit: String::new(),
                focus: None,
                clauses: Vec::new(),
            },
        );
    }
    RUNTIME.with(|runtime| {
        if let Some(runtime) = runtime.borrow_mut().as_mut() {
            runtime.last_view = view.clone();
        }
    });
    if let Err(error) = overlay::hide(&app, view) {
        eprintln!("kayoiji: candidate window: {error}");
    }
}

/// OS が切り替えた入力モードを、エンジンに反映する。
fn mode_selected(client: Option<&AnyObject>) {
    let switched = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        let mut engine = runtime.engine.lock().expect("engine lock");
        // 有効な入力モードは 1 つなので、この通知は「この入力メソッドが選ばれた」か「入力先が替わった」を表す。
        // 直接入力のまま選ばれた時 (「英数」で英字のキーボード配列に切り替え、「かな」で戻って来た時) は、
        // 「かな」で入るモードにする。それ以外のモードは、そのまま続ける。
        if engine.input_mode() != InputMode::Direct {
            return None;
        }
        runtime.mode_switched_at = Some(Instant::now());
        let mode = engine.kana_key_mode();
        Some((engine.set_input_mode(mode), engine.view()))
    });
    let (Some((output, view)), Some(client)) = (switched, client) else {
        return;
    };
    apply(client, output);
    refresh_overlay(client, view);
}

/// 打鍵の間隔が空いたら、判定中の単語を英語として確定する。
fn schedule_timeout(delay: Duration) {
    let app = RUNTIME.with(|runtime| runtime.borrow().as_ref().map(|runtime| runtime.app.clone()));
    let Some(app) = app else {
        return;
    };
    thread::spawn(move || {
        thread::sleep(delay);
        let _ = app.run_on_main_thread(fire_timeout);
    });
}

fn fire_timeout() {
    let fired = RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let runtime = runtime.as_mut()?;
        let client = runtime.client.clone()?;
        let now = runtime.started.elapsed().as_millis() as u64;
        let mut engine = runtime.engine.lock().expect("engine lock");
        // 予約した後に打鍵があれば、期限は先へ延びている。その打鍵が予約した分に任せる。
        if engine.timeout_deadline().is_none_or(|deadline| now <= deadline) {
            return None;
        }
        Some((client, engine.handle_timeout(now)))
    });
    if let Some((client, output)) = fired {
        apply(&client, output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_carried_composition_is_left_out_of_the_initial_editor_content() {
        // Arrange
        let text = |text: &str| text.to_string();
        let cases = [
            // (前の回の未配達, 今の文字列, 出し直すか) → (初めの内容, 閉じた時に戻す文字列)
            ((text(""), text("しけん"), true), (text(""), text("しけん"))),
            ((text(""), text("しけん"), false), (text("しけん"), text("しけん"))),
            ((text("まえ"), text("しけん"), true), (text("まえ"), text("まえしけん"))),
            ((text("まえ"), text("しけん"), false), (text("まえしけん"), text("まえしけん"))),
            ((text(""), text(""), false), (text(""), text(""))),
        ];
        for ((inherited, seed, carried), expected) in cases {
            // Act
            let texts = opening_texts(inherited.clone(), seed.clone(), carried);
            // Assert
            assert_eq!(texts, expected, "{inherited:?} {seed:?} {carried}");
        }
    }

    #[test]
    fn closing_never_drops_the_text_typed_before_opening() {
        // Arrange
        let some = |text: &str| Some(text.to_string());
        let cases = [
            // (送った文章, 未配達, 開く前の文字列) → 入力先に入れる文字列
            ((some("本文"), None, "しけん"), some("本文")),
            ((some("本文"), some("しけん"), "しけん"), some("しけん本文")),
            ((some(""), some("しけん"), "しけん"), some("しけん")),
            ((None, None, "しけん"), some("しけん")),
            ((None, some("しけん"), "しけん"), some("しけん")),
            ((None, None, ""), None),
        ];
        for ((sent, undelivered, seed), expected) in cases {
            // Act
            let text = closing_text(sent.clone(), undelivered.clone(), seed);
            // Assert
            assert_eq!(text, expected, "{sent:?} {undelivered:?} {seed:?}");
        }
    }

    #[test]
    fn a_composition_shown_in_the_pad_is_not_committed_when_another_client_leaves() {
        // Arrange
        let (pad, origin) = (1, 2);

        // Act / Assert: エディターで入力中に、開いた時の入力先が外れた知らせが遅れて届いた。
        assert!(belongs_to_pad(Some(&pad), Some(&pad), Some(&origin)));
        // エディター自身が外れた時と、エディターでの確定は、確定する。
        assert!(!belongs_to_pad(Some(&pad), Some(&pad), Some(&pad)));
        assert!(!belongs_to_pad(Some(&pad), Some(&pad), None));
        // エディターで入力していない時 (未確定文字列は、ほかの入力先のもの) は、普段どおりに確定する。
        assert!(!belongs_to_pad(Some(&pad), Some(&origin), Some(&origin)));
        assert!(!belongs_to_pad(Some(&pad), None, Some(&origin)));
        assert!(!belongs_to_pad(None, Some(&origin), Some(&origin)));
    }

    #[test]
    fn the_context_for_the_model_is_the_last_line_before_the_preedit() {
        assert_eq!(last_line("前の段落。\n今日は"), "今日は");
        assert_eq!(last_line("今日は\n"), "");
        assert_eq!(last_line("\u{FFFD}日は晴れ"), "日は晴れ");
        assert_eq!(last_line(""), "");
    }

    #[test]
    fn only_the_first_line_is_shown_as_marked_text() {
        // Arrange
        let cases = [
            ("ls -la", "ls -la"),
            ("1 行目\n2 行目\n", "1 行目"),
            ("1 行目\r\n2 行目", "1 行目"),
            ("\n2 行目", " "),
            ("", " "),
        ];
        for (text, expected) in cases {
            // Act
            let marked = marked_part(text);
            // Assert
            assert_eq!(marked, expected, "{text:?}");
            assert!(!marked.contains(['\n', '\r']));
        }
    }

    #[test]
    fn the_info_plist_declares_the_two_input_modes() {
        // Arrange
        let info_plist = include_str!("../Info.plist");

        // Act
        let modes = info_plist.matches("<key>tsInputModeScriptKey</key>").count();
        let declared = |identifier: &str| {
            info_plist
                .split_once(&format!("<key>{identifier}</key>"))
                .and_then(|(_, mode)| mode.split_once("<key>TISInputSourceID</key>"))
                .and_then(|(_, rest)| rest.split_once("<string>"))
                .and_then(|(_, rest)| rest.split_once("</string>"))
                .map(|(source_id, _)| source_id.to_string())
        };

        // Assert
        // 入力モードは、アイコンの違う日本語入力と自動切り替えの 2 つ。ID が食い違うと、有効にする側を
        // 入れ替えられない。
        assert_eq!(modes, 2);
        assert_eq!(declared(JAPANESE_MODE_ID).as_deref(), Some(JAPANESE_MODE_ID));
        assert_eq!(declared(AUTO_MODE_ID).as_deref(), Some(AUTO_MODE_ID));
    }

    #[test]
    fn only_the_japanese_mode_is_offered_in_the_list_to_add() {
        // Arrange
        let info_plist = include_str!("../Info.plist");

        // Act
        let visible = |identifier: &str| {
            info_plist
                .split_once(&format!("<key>{identifier}</key>"))
                .and_then(|(_, mode)| mode.split_once("<key>tsInputModeIsVisibleKey</key>"))
                .map(|(_, rest)| rest.trim_start().starts_with("<true/>"))
        };

        // Assert
        // 自動切り替えは設定で選ぶもので、利用者が一覧から直接足すものではない。
        assert_eq!(visible(JAPANESE_MODE_ID), Some(true));
        assert_eq!(visible(AUTO_MODE_ID), Some(false));
    }

    fn review(corrected: &str, unchanged: bool) -> Review {
        Review {
            id: 1,
            corrected: corrected.to_string(),
            unchanged,
            translation: String::new(),
        }
    }

    fn spelling_fix(corrected: &str) -> Spelling {
        Spelling {
            misspellings: Vec::new(),
            corrected: Some(corrected.to_string()),
            pending: false,
        }
    }

    #[test]
    fn the_spelling_fix_is_suggested_until_the_language_model_answers() {
        let check = EnglishCheck {
            spelling: Some(spelling_fix("Please send me the file")),
            ..EnglishCheck::default()
        };
        assert_eq!(check.suggestion().as_deref(), Some("Please send me the file"));
    }

    #[test]
    fn the_correction_of_the_language_model_is_preferred() {
        let check = EnglishCheck {
            spelling: Some(spelling_fix("I has a pen")),
            review: Some(review("I have a pen.", false)),
            ..EnglishCheck::default()
        };
        assert_eq!(check.suggestion().as_deref(), Some("I have a pen."));
    }

    #[test]
    fn nothing_is_suggested_when_the_language_model_finds_nothing_to_fix() {
        // 固有名詞のように、スペルチェッカーだけが誤りとみなした単語を置き換えない。
        let check = EnglishCheck {
            spelling: Some(spelling_fix("Kayoiji is nice")),
            review: Some(review("Kayoji is nice", true)),
            ..EnglishCheck::default()
        };
        assert_eq!(check.suggestion(), None);
    }

}
