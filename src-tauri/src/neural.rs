//! 変換の先頭の候補を選び直す言語モデルのファイル。アプリには同梱せず、利用者が設定画面からダウンロードする。
//!
//! 通信するのは、利用者が設定画面でダウンロードを頼んだ時だけ。入力している間は通信しない。

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime};

use kayoiji_neural::model;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};

/// モデルの状態が変わった時に、設定画面へ送る知らせ。
const MODEL_EVENT: &str = "neural-model";
/// ダウンロードの進み具合を知らせる間隔。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(300);
/// ダウンロードに使う、OS に付属のコマンド。
const CURL: &str = "/usr/bin/curl";
/// 受け取っている途中のファイルの名前の終わり。
const PART: &str = ".part";
/// これより前から残っている、受け取っている途中のファイルは消す。ダウンロードの途中でアプリが終わると残る。
/// ダウンロードは 1 時間で打ち切るので、それより長くする。
const STALE_PART: Duration = Duration::from_secs(2 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModelState {
    Missing,
    Downloading {
        /// 受け取ったバイト数。
        bytes: u64,
    },
    Ready,
    Failed {
        message: String,
    },
}

/// 設定画面に出す内容。
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub model: ModelState,
    /// 補助プロセスがモデルを読み込んで、変換の先頭の候補を選び直しているかどうか。
    pub running: bool,
    pub name: &'static str,
    pub license: &'static str,
    pub page: &'static str,
    /// モデルのファイルの大きさ (バイト)。
    pub size: u64,
    pub path: String,
}

enum Download {
    Idle,
    Running,
    Failed(String),
}

/// 取得するファイル。
struct Source {
    url: String,
    sha256: &'static str,
    bytes: u64,
}

pub struct Model {
    path: PathBuf,
    source: Source,
    download: Mutex<Download>,
    /// ダウンロードで受け取ったバイト数。ダウンロードするスレッドが書く。状態を読む側 (メインスレッドのこともある) が、
    /// ファイルを調べるスレッドを待たずに済むようにする。
    received: AtomicU64,
    running: AtomicBool,
}

impl Model {
    /// `directory` は、モデルを置くディレクトリ。
    pub fn new(directory: &Path) -> Self {
        let source = Source {
            url: model::URL.to_string(),
            sha256: model::SHA256,
            bytes: model::BYTES,
        };
        Self::from_source(directory, source)
    }

    fn from_source(directory: &Path, source: Source) -> Self {
        Self {
            path: directory.join(model::FILE),
            source,
            download: Mutex::new(Download::Idle),
            received: AtomicU64::new(0),
            running: AtomicBool::new(false),
        }
    }

    /// ダウンロードし終えたモデルのファイル。無ければ `None`。
    ///
    /// ファイルは、SHA-256 を確かめてからこの名前にする (`fetch`)。ここでは大きさだけを確かめる。
    pub fn installed(&self) -> Option<&Path> {
        let length = fs::metadata(&self.path).ok()?.len();
        (length == self.source.bytes).then_some(&self.path)
    }

    pub fn set_running(&self, running: bool) {
        self.running.store(running, Ordering::Relaxed);
    }

    pub fn status(&self) -> Status {
        // ファイルを調べるのは、ロックを取る前。ロックは、状態を読むメインスレッドも取る。
        let installed = self.installed().is_some();
        let model = match &*self.download.lock().expect("download lock") {
            Download::Running => ModelState::Downloading {
                bytes: self.received.load(Ordering::Relaxed),
            },
            _ if installed => ModelState::Ready,
            Download::Failed(message) => ModelState::Failed {
                message: message.clone(),
            },
            Download::Idle => ModelState::Missing,
        };
        Status {
            model,
            running: self.running.load(Ordering::Relaxed),
            name: model::NAME,
            license: model::LICENSE,
            page: model::PAGE,
            size: self.source.bytes,
            path: self.path.display().to_string(),
        }
    }

    /// 受け取っている途中のファイル。同じ場所を使うプロセスが同時にダウンロードしても取り合わないように、
    /// プロセスごとに別の名前にする (入力メソッドと、開発中に起動した設定画面)。
    fn part(&self) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(format!(".{}{PART}", std::process::id()));
        PathBuf::from(name)
    }

    /// 前のダウンロードが残した、受け取っている途中のファイルを消す。
    fn remove_stale_parts(&self) {
        let Some(entries) = self.path.parent().and_then(|directory| fs::read_dir(directory).ok()) else {
            return;
        };
        let prefix = format!("{}.", model::FILE);
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // 同じディレクトリに利用者が置いたファイルには、手を付けない。`part` が作る名前 (間がプロセスの番号) だけを消す。
            let is_part = name
                .strip_prefix(&prefix)
                .and_then(|rest| rest.strip_suffix(PART))
                .is_some_and(|process| !process.is_empty() && process.bytes().all(|byte| byte.is_ascii_digit()));
            let age = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok());
            if is_part && age.is_some_and(|age| age > STALE_PART) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// ダウンロードを始める印を付ける。すでに始まっていれば false。
    fn begin(&self) -> bool {
        let mut download = self.download.lock().expect("download lock");
        if matches!(*download, Download::Running) {
            return false;
        }
        self.received.store(0, Ordering::Relaxed);
        *download = Download::Running;
        true
    }

    fn finish(&self, result: io::Result<()>) {
        *self.download.lock().expect("download lock") = match result {
            Ok(()) => Download::Idle,
            Err(error) => Download::Failed(error.to_string()),
        };
    }

    /// モデルを取得して、SHA-256 が合えば置く。合わなければ、受け取ったファイルを消す。
    fn fetch(&self, on_progress: &dyn Fn()) -> io::Result<()> {
        let part = self.part();
        if let Some(parent) = part.parent() {
            fs::create_dir_all(parent)?;
        }
        self.remove_stale_parts();
        // 転送が止まったまま待ち続けないように、30 秒間 1KB/秒を下回ったら打ち切る。
        let mut child = Command::new(CURL)
            .args(["--fail", "--silent", "--show-error", "--location"])
            .args(["--retry", "3", "--connect-timeout", "20"])
            .args(["--speed-limit", "1024", "--speed-time", "30", "--max-time", "3600"])
            .arg("--output")
            .arg(&part)
            .arg(&self.source.url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            self.received.store(fs::metadata(&part).map_or(0, |metadata| metadata.len()), Ordering::Relaxed);
            on_progress();
            thread::sleep(PROGRESS_INTERVAL);
        };
        if !status.success() {
            let mut message = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut message);
            }
            let _ = fs::remove_file(&part);
            return Err(io::Error::other(format!("the download failed: {}", message.trim())));
        }
        if sha256(&part)? != self.source.sha256 {
            let _ = fs::remove_file(&part);
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the downloaded file does not match the expected SHA-256"));
        }
        fs::rename(&part, &self.path)
    }
}

fn sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn notify(app: &AppHandle) {
    let status = app.state::<crate::AppState>().neural.status();
    if let Err(error) = app.emit_to(crate::SETTINGS_WINDOW, MODEL_EVENT, status) {
        eprintln!("kayoiji: could not notify the settings window: {error}");
    }
}

/// モデルのダウンロードを始める。待たずに戻る。進み具合と結果は、設定画面に知らせる。
/// 終わったら `on_ready` を呼ぶ。
pub fn download(app: &AppHandle, on_ready: impl FnOnce(&AppHandle) + Send + 'static) {
    if !app.state::<crate::AppState>().neural.begin() {
        return;
    }
    notify(app);
    let app = app.clone();
    thread::spawn(move || {
        let state = app.state::<crate::AppState>();
        let result = state.neural.fetch(&|| notify(&app));
        let succeeded = result.is_ok();
        if let Err(error) = &result {
            eprintln!("kayoiji: could not download the model: {error}");
        }
        state.neural.finish(result);
        notify(&app);
        if succeeded {
            on_ready(&app);
        }
    });
}

/// 補助プロセスがモデルを使い始めた、または使うのをやめたことを記録して、設定画面に知らせる。
pub fn set_running(app: &AppHandle, running: bool) {
    app.state::<crate::AppState>().neural.set_running(running);
    notify(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("kayoiji-neural-model-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("directory");
        directory
    }

    #[test]
    fn a_file_of_another_size_is_not_an_installed_model() {
        // Arrange: 途中で切れたファイルが、モデルの名前で残っている。
        let directory = directory("size");
        let model = Model::new(&directory);
        fs::write(directory.join(model::FILE), b"truncated").expect("written");

        // Act / Assert
        assert_eq!(model.installed(), None);
        assert_eq!(model.status().model, ModelState::Missing);
    }

    #[test]
    fn a_second_download_does_not_start_while_one_is_running() {
        // Arrange
        let model = Model::new(&directory("twice"));

        // Act / Assert
        assert!(model.begin());
        assert!(!model.begin());
        assert_eq!(model.status().model, ModelState::Downloading { bytes: 0 });
        model.finish(Err(io::Error::other("offline")));
        assert_eq!(
            model.status().model,
            ModelState::Failed {
                message: "offline".to_string()
            }
        );
        assert!(model.begin());
    }

    /// このマシンのファイルを取得元にしたモデル。`sha256` は、取得元の内容 `abc` のものか、違うもの。
    fn local(name: &str, sha256: &'static str) -> Model {
        let directory = directory(name);
        let origin = directory.join("origin.gguf");
        fs::write(&origin, b"abc").expect("written");
        let source = Source {
            url: format!("file://{}", origin.display()),
            sha256,
            bytes: 3,
        };
        Model::from_source(&directory.join("models"), source)
    }

    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn a_fetched_file_with_the_expected_hash_becomes_the_model() {
        // Arrange
        let model = local("fetch", ABC_SHA256);
        assert!(model.begin());

        // Act
        let result = model.fetch(&|| {});
        model.finish(result);

        // Assert
        assert_eq!(model.status().model, ModelState::Ready);
        assert_eq!(fs::read(model.installed().expect("installed")).expect("read"), b"abc");
        assert!(!model.part().exists());
    }

    #[test]
    fn a_fetched_file_with_another_hash_is_removed() {
        // Arrange
        let model = local("mismatch", "0000000000000000000000000000000000000000000000000000000000000000");
        assert!(model.begin());

        // Act
        let result = model.fetch(&|| {});
        let kind = result.as_ref().expect_err("rejected").kind();
        model.finish(result);

        // Assert
        assert_eq!(kind, io::ErrorKind::InvalidData);
        assert_eq!(model.installed(), None);
        assert!(!model.part().exists());
        assert!(matches!(model.status().model, ModelState::Failed { .. }));
    }

    #[test]
    fn a_part_left_by_an_earlier_download_is_removed_but_a_recent_one_is_kept() {
        // Arrange: 3 時間前から残っているファイルと、ほかのプロセスが受け取っている途中のファイル。
        let model = local("stale", ABC_SHA256);
        let models = model.path.parent().expect("has parent").to_path_buf();
        fs::create_dir_all(&models).expect("directory");
        let stale = models.join(format!("{}.1{PART}", model::FILE));
        let recent = models.join(format!("{}.2{PART}", model::FILE));
        let other = models.join(format!("another-model.gguf{PART}"));
        let backup = models.join(format!("{}.backup{PART}", model::FILE));
        fs::write(&stale, b"left").expect("written");
        fs::write(&recent, b"running").expect("written");
        fs::write(&other, b"not ours").expect("written");
        fs::write(&backup, b"not ours").expect("written");
        let old = SystemTime::now() - Duration::from_secs(3 * 60 * 60);
        for path in [&stale, &other, &backup] {
            File::options().write(true).open(path).expect("open").set_modified(old).expect("modified");
        }

        // Act
        model.fetch(&|| {}).expect("fetched");

        // Assert: 利用者が置いたほかのファイルは、古くても消さない。
        assert!(!stale.exists());
        assert!(recent.exists());
        assert!(other.exists());
        assert!(backup.exists());
    }

    #[test]
    fn a_source_that_cannot_be_fetched_is_reported() {
        // Arrange
        let directory = directory("unreachable");
        let source = Source {
            url: format!("file://{}/nothing.gguf", directory.display()),
            sha256: ABC_SHA256,
            bytes: 3,
        };
        let model = Model::from_source(&directory.join("models"), source);

        // Act
        let error = model.fetch(&|| {}).expect_err("no such file");

        // Assert
        assert!(error.to_string().starts_with("the download failed"), "{error}");
        assert_eq!(model.installed(), None);
    }

    #[test]
    fn the_hash_is_written_in_lowercase_hex() {
        // Arrange
        let path = directory("hash").join("abc");
        fs::write(&path, b"abc").expect("written");

        // Act / Assert
        assert_eq!(sha256(&path).expect("read"), ABC_SHA256);
    }
}
