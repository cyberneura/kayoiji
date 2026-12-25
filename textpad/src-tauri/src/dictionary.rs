//! 単語登録のウインドウ (`src/routes/dictionary`)。利用者が登録した語のファイルを書き換える。
//!
//! 入力メソッドは、次に入力を始める時にファイルを読み直す (`kayoiji_core::user_dictionary`)。知らせは送らない。
//! 書き換えるたびにファイルを読み直すので、開いている間にほかのエディターで書き換えた内容も残る。

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use kayoiji_core::user_dictionary::{decode, load, parse, to_tsv, Document, Problem, UserWord};
use serde::Serialize;
use tauri::ipc::{InvokeBody, Request};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

const WINDOW: &str = "dictionary";
/// 開いているウインドウに、開き直したことを知らせるイベント。
const OPEN_EVENT: &str = "dictionary-open";
/// 取り込むファイルの大きさの上限。辞書ではない大きなファイルを選んだ時に、読み終わるまで固まらないようにする。
const IMPORT_MAX_BYTES: usize = kayoiji_core::user_dictionary::FILE_MAX_BYTES;

pub struct Dictionary {
    path: PathBuf,
    /// 開く時に表記の欄に入れる文字列。画面が 1 度だけ取り出す。
    surface: Mutex<String>,
    /// 閉じた時に前面に戻すアプリ。
    target_pid: Mutex<Option<i32>>,
}

impl Dictionary {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            surface: Mutex::new(String::new()),
            target_pid: Mutex::new(None),
        }
    }
}

#[derive(Serialize)]
pub struct Listing {
    words: Vec<UserWord>,
    problems: Vec<Problem>,
    path: String,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Import {
    added: usize,
    known: usize,
    treated_as_noun: usize,
    problems: Vec<Problem>,
}

/// ウインドウを開く。`surface` は表記の欄に入れる文字列。`target_pid` は閉じた時に前面に戻すアプリで、
/// テキストパッドから開いた時は `None` (テキストパッドに戻る)。
pub fn open(app: &AppHandle, surface: String, target_pid: Option<i32>) -> tauri::Result<()> {
    let state = app.state::<Dictionary>();
    *state.surface.lock().expect("surface lock") = surface;
    // 開いているウインドウを入力メニューから開き直した時は、前面のアプリがこのプロセスになっている。
    let target_pid = target_pid.filter(|&pid| pid != std::process::id() as i32);
    let window = match app.get_webview_window(WINDOW) {
        Some(window) => {
            app.emit_to(WINDOW, OPEN_EVENT, ())?;
            if target_pid.is_some() || !window.is_visible()? {
                *state.target_pid.lock().expect("target lock") = target_pid;
            }
            window
        }
        None => {
            *state.target_pid.lock().expect("target lock") = target_pid;
            create_window(app)?
        }
    };
    // エディターは常に手前に出ているので、合わせないと後ろに隠れる。
    window.set_always_on_top(editor(app).is_some())?;
    window.show()?;
    window.set_focus()
}

/// 表示しているテキストパッドのエディター。
fn editor(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(crate::WINDOW).filter(|window| window.is_visible().unwrap_or(false))
}

fn create_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App("dictionary".into()))
        .title("Kayoiji 単語登録")
        .inner_size(760.0, 560.0)
        .min_inner_size(560.0, 360.0)
        .center()
        .visible(false)
        .build()?;
    let handle = app.clone();
    window.on_window_event(move |event| {
        // ウインドウは、次に開く時のために残す。
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(error) = close(&handle) {
                eprintln!("kayoiji-textpad: {error}");
            }
        }
    });
    Ok(window)
}

fn close(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(WINDOW) {
        window.hide()?;
    }
    let target_pid = app.state::<Dictionary>().target_pid.lock().expect("target lock").take();
    #[cfg(target_os = "macos")]
    if let Some(pid) = target_pid {
        crate::activate(pid);
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = target_pid;
    editor(app).map_or(Ok(()), |editor| editor.set_focus())
}

/// テキストパッドから開く。
#[tauri::command]
pub async fn dictionary_open(app: AppHandle, surface: String) -> Result<(), String> {
    // 同期のコマンドの中でウインドウを作ると、OS によっては止まる。
    let handle = app.clone();
    let (opened, result) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = opened.send(open(&handle, surface, None).map_err(|error| error.to_string()));
    })
    .map_err(|error| error.to_string())?;
    result.recv().map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn dictionary_surface(state: State<'_, Dictionary>) -> String {
    std::mem::take(&mut state.surface.lock().expect("surface lock"))
}

#[tauri::command]
pub fn dictionary_list(state: State<'_, Dictionary>) -> Result<Listing, String> {
    let parsed = load(&state.path).map_err(|error| error.to_string())?;
    Ok(Listing {
        words: parsed.words,
        problems: parsed.problems,
        path: state.path.display().to_string(),
    })
}

#[tauri::command]
pub fn dictionary_add(state: State<'_, Dictionary>, word: UserWord) -> Result<(), String> {
    change(&state.path, |document| document.add(word))
}

#[tauri::command]
pub fn dictionary_replace(state: State<'_, Dictionary>, original: UserWord, word: UserWord) -> Result<(), String> {
    change(&state.path, |document| document.replace(&original, word))
}

#[tauri::command]
pub fn dictionary_remove(state: State<'_, Dictionary>, word: UserWord) -> Result<(), String> {
    change(&state.path, |document| {
        document.remove(&word);
        Ok(())
    })
}

/// Google 日本語入力か Mozc の辞書ツールが書き出したファイルの中身を取り込む。
#[tauri::command]
pub fn dictionary_import(state: State<'_, Dictionary>, request: Request<'_>) -> Result<Import, String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("ファイルの中身が届いていない".to_string());
    };
    import(&state.path, bytes)
}

/// 登録した語を、Google 日本語入力の辞書ツールで取り込める形で、ダウンロードのフォルダーに書き出す。
/// 書いたファイルのパスを返す。
#[tauri::command]
pub fn dictionary_export(app: AppHandle, state: State<'_, Dictionary>) -> Result<String, String> {
    let directory = app.path().download_dir().map_err(|error| error.to_string())?;
    let path = export(&state.path, &directory).map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(&path).spawn();
    Ok(path.display().to_string())
}

fn change(path: &Path, edit: impl FnOnce(&mut Document) -> Result<(), String>) -> Result<(), String> {
    let mut document = Document::load(path).map_err(|error| error.to_string())?;
    edit(&mut document)?;
    document.save(path).map_err(|error| error.to_string())
}

fn import(path: &Path, bytes: &[u8]) -> Result<Import, String> {
    if bytes.len() > IMPORT_MAX_BYTES {
        return Err("ファイルが大きすぎる".to_string());
    }
    let parsed = parse(&decode(bytes).map_err(|error| error.to_string())?);
    let count = parsed.words.len();
    let mut added = 0;
    let mut document = Document::load(path).map_err(|error| error.to_string())?;
    if count > 0 {
        added = document.merge(parsed.words);
    }
    if added > 0 {
        document.save(path).map_err(|error| error.to_string())?;
    }
    Ok(Import {
        added,
        known: count - added,
        treated_as_noun: parsed.treated_as_noun,
        problems: parsed.problems,
    })
}

fn export(path: &Path, directory: &Path) -> io::Result<PathBuf> {
    let words = load(path)?.words;
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
    let exported = directory.join(format!("kayoiji-user-dictionary-{seconds}.txt"));
    // 同じ名前のファイルがあれば、上書きせずに失敗する。
    File::create_new(&exported)?.write_all(to_tsv(&words).as_bytes())?;
    Ok(exported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn directory(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("kayoiji-dictionary-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("directory");
        directory
    }

    #[test]
    fn an_imported_file_adds_only_new_words_and_reports_the_rest() {
        // Arrange
        let path = directory("import").join("user_dictionary.tsv");
        fs::write(&path, "# メモ\nねこ\t猫\t名詞\n").expect("written");

        // Act
        let imported = import(&path, "ねこ\t猫\t名詞\t\nあるく\t歩く\t動詞カ行五段\t\n壊れた行\n".as_bytes()).expect("imported");

        // Assert
        assert_eq!((imported.added, imported.known, imported.treated_as_noun), (1, 1, 1));
        assert_eq!(imported.problems[0].line, 3);
        assert_eq!(fs::read_to_string(&path).expect("read"), "# メモ\nねこ\t猫\t名詞\nあるく\t歩く\t名詞\t\n");
    }

    #[test]
    fn an_unreadable_dictionary_is_not_overwritten() {
        // Arrange: Shift_JIS で保存したファイル
        let path = directory("unreadable").join("user_dictionary.tsv");
        fs::write(&path, [0x82, 0xcb, 0x82, 0xb1]).expect("written");

        // Act
        let result = import(&path, "ねこ\t猫\t名詞\n".as_bytes());

        // Assert
        assert!(result.is_err());
        assert_eq!(fs::read(&path).expect("read"), [0x82, 0xcb, 0x82, 0xb1]);
    }

    #[test]
    fn exported_words_can_be_imported_again() {
        // Arrange
        let directory = directory("export");
        let path = directory.join("user_dictionary.tsv");
        fs::write(&path, "よつやなぎ\t四柳\t姓\t社長\n").expect("written");

        // Act
        let exported = export(&path, &directory).expect("exported");

        // Assert
        assert_eq!(fs::read_to_string(&exported).expect("read"), "よつやなぎ\t四柳\t人名\t社長\n");
        let other = directory.join("other.tsv");
        assert_eq!(import(&other, &fs::read(&exported).expect("read")).expect("imported").added, 1);
    }
}
