//! 補助プロセス (`kayoiji-zenz`) に、辞書の変換の中から言語モデルで 1 つ選ばせる。
//!
//! 補助プロセスとのやり取りは、すべて専用のスレッドで行う。入力メソッドのメインスレッドは、補助プロセスの起動も、
//! 依頼の書き込みも、答えも待たない。答えが来なければ、辞書だけの変換がそのまま使われる。

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use kayoiji_core::converter::Conversion;

use crate::protocol::{Answer, Candidate, Hello, Request};

/// 補助プロセスから届く知らせ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// モデルを読み込み終えて、依頼に答えられるようになった。
    Ready,
    /// 依頼 `id` の読みに、モデルが選んだ表記。
    Chosen { id: u64, surface: String },
    /// モデルが使えない、または補助プロセスが終わった。これ以降、答えは届かない。
    Unavailable(String),
}

/// 補助プロセスの状態。起動は `Chooser` のスレッドで行うので、`Chooser` を破棄する時に、まだ起動中のことがある。
enum Process {
    Starting,
    Running(Child),
    Stopped,
}

/// 補助プロセス。破棄すると、プロセスを終わらせる (終わるのは待たない)。
pub struct Chooser {
    process: Arc<Mutex<Process>>,
    requests: Mutex<Sender<Request>>,
    /// 補助プロセスが、モデルを読み込んだと知らせてきたかどうか。
    available: Arc<AtomicBool>,
}

impl Chooser {
    /// 補助プロセスを起動して、`model` のファイルを読み込ませる。知らせは、別のスレッドから `on_event` に届く。
    ///
    /// プロセスを作るのも、モデルの読み込みを待つのも、別のスレッドで行う。ここでは待たない。
    pub fn start(helper: &Path, model: &Path, on_event: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let process = Arc::new(Mutex::new(Process::Starting));
        let available = Arc::new(AtomicBool::new(false));
        let (requests, queue) = mpsc::channel();
        let (helper, model) = (helper.to_path_buf(), model.to_path_buf());
        let runner = (Arc::clone(&process), Arc::clone(&available));
        thread::spawn(move || {
            let (process, available) = runner;
            run_helper(&helper, &model, &process, queue, &available, &on_event);
        });
        Self {
            process,
            requests: Mutex::new(requests),
            available,
        }
    }

    pub fn is_available(&self) -> bool {
        self.available.load(Ordering::Relaxed)
    }

    /// 読み全体の変換 `conversions` から、モデルに 1 つ選ばせる。待たずに戻る。答えは `start` に渡した関数に届く。
    /// 処理中に届いた依頼のうち、答えが返るのは最後の 1 つだけなので、読みが変わるたびに頼んでよい。
    pub fn request(&self, id: u64, reading: &str, context: &str, conversions: &[Conversion]) {
        let request = Request {
            id,
            reading: reading.to_string(),
            context: context.to_string(),
            candidates: conversions
                .iter()
                .map(|conversion| Candidate {
                    surface: conversion.surface.clone(),
                    cost: conversion.cost,
                })
                .collect(),
        };
        // 書き込むスレッドが終わっていたら、補助プロセスも終わっている。`Event::Unavailable` で知らせてある。
        let _ = self.requests.lock().expect("requests lock").send(request);
    }
}

impl Drop for Chooser {
    fn drop(&mut self) {
        let process = std::mem::replace(&mut *self.process.lock().expect("process lock"), Process::Stopped);
        if let Process::Running(mut child) = process {
            // 破棄するのは入力メソッドのメインスレッド。プロセスが終わるのを、そこでは待たない。
            thread::spawn(move || {
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }
}

/// 補助プロセスを起動し、終わるまで答えを読む。`Chooser` のスレッドで呼ぶ。
fn run_helper(
    helper: &Path,
    model: &Path,
    process: &Mutex<Process>,
    queue: Receiver<Request>,
    available: &AtomicBool,
    on_event: &dyn Fn(Event),
) {
    let spawned = Command::new(helper)
        .arg(model)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => return on_event(Event::Unavailable(format!("the helper could not be started: {error}"))),
    };
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = BufReader::new(child.stdout.take().expect("stdout is piped"));
    {
        let mut process = process.lock().expect("process lock");
        // 起動している間に `Chooser` が破棄された。
        if matches!(*process, Process::Stopped) {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        *process = Process::Running(child);
    }
    thread::spawn(move || write_requests(stdin, queue));
    read_answers(stdout, available, on_event);
}

/// 依頼を補助プロセスに書く。補助プロセスが読まなくなると書き込みは止まるが、止まるのはこのスレッドだけ。
fn write_requests(mut stdin: ChildStdin, queue: Receiver<Request>) {
    while let Ok(mut request) = queue.recv() {
        // 溜まっている依頼は、最後の 1 つだけを書く。前の依頼は、打鍵が進む前の読みに対するもの。
        while let Ok(newer) = queue.try_recv() {
            request = newer;
        }
        let mut line = serde_json::to_string(&request).expect("a request serializes");
        line.push('\n');
        if stdin.write_all(line.as_bytes()).and_then(|()| stdin.flush()).is_err() {
            return;
        }
    }
}

/// 補助プロセスの出力を読む。最初の行はモデルが使えるかどうかで、その後は依頼への答え。
fn read_answers(stdout: impl BufRead, available: &AtomicBool, on_event: &dyn Fn(Event)) {
    let mut lines = stdout.lines().map_while(Result::ok);
    let hello: Option<Hello> = lines.next().and_then(|line| serde_json::from_str(&line).ok());
    match hello {
        Some(hello) if hello.available => {
            available.store(true, Ordering::Relaxed);
            on_event(Event::Ready);
        }
        Some(hello) => return on_event(Event::Unavailable(hello.reason)),
        None => return on_event(Event::Unavailable("the helper did not start".to_string())),
    }
    for line in lines {
        if let Some(event) = parse_answer(&line) {
            on_event(event);
        }
    }
    // 行が尽きたのは、補助プロセスが終わったから。
    available.store(false, Ordering::Relaxed);
    on_event(Event::Unavailable("the helper stopped".to_string()));
}

/// 補助プロセスの 1 行を読む。読めない行と、モデルが選べなかったという答えは捨てる。
/// 捨てた依頼の読みは、辞書だけの変換のままになる。
fn parse_answer(line: &str) -> Option<Event> {
    let answer: Answer = serde_json::from_str(line).ok()?;
    if answer.error.is_some() || answer.surface.is_empty() {
        return None;
    }
    Some(Event::Chosen {
        id: answer.id,
        surface: answer.surface,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(5);

    /// 補助プロセスの代わりに動かすシェルスクリプトを作る。
    fn helper(name: &str, script: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("kayoiji-neural-{}-{name}.sh", std::process::id()));
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable");
        path
    }

    /// 補助プロセスからの知らせを、順に受け取れるようにして起動する。
    fn started(name: &str, script: &str) -> (Chooser, mpsc::Receiver<Event>) {
        let (sender, receiver) = mpsc::channel();
        let chooser = Chooser::start(&helper(name, script), Path::new("model.gguf"), move |event| {
            let _ = sender.send(event);
        });
        (chooser, receiver)
    }

    fn conversions() -> Vec<Conversion> {
        vec![
            Conversion {
                surface: "今日は晴れ".to_string(),
                cost: 9000,
            },
            Conversion {
                surface: "京は腫れ".to_string(),
                cost: 13000,
            },
        ]
    }

    #[test]
    fn the_request_is_written_as_one_line_and_the_answer_arrives() {
        // Arrange: モデルのパスと、読んだ依頼を、そのまま答えの表記に入れて返す。
        let script = r#"echo '{"available":true}'
read line
case "$1 $line" in
  'model.gguf {"id":7,"reading":"きょうははれ","context":"あしたも","candidates":[{"surface":"今日は晴れ","cost":9000},{"surface":"京は腫れ","cost":13000}]}')
    echo '{"id":7,"surface":"京は腫れ"}' ;;
  *) echo '{"id":7,"surface":"unexpected request"}' ;;
esac
read line"#;
        let (chooser, events) = started("answer", script);

        // Act
        chooser.request(7, "きょうははれ", "あしたも", &conversions());

        // Assert
        assert_eq!(events.recv_timeout(WAIT).expect("a report"), Event::Ready);
        assert_eq!(
            events.recv_timeout(WAIT).expect("an answer"),
            Event::Chosen {
                id: 7,
                surface: "京は腫れ".to_string()
            }
        );
        assert!(chooser.is_available());
    }

    #[test]
    fn a_model_that_cannot_be_loaded_is_reported_with_its_reason() {
        // Arrange
        let script = r#"echo '{"available":false,"reason":"the model could not be loaded"}'"#;

        // Act
        let (chooser, events) = started("unavailable", script);

        // Assert
        let event = events.recv_timeout(WAIT).expect("a report");
        assert_eq!(event, Event::Unavailable("the model could not be loaded".to_string()));
        assert!(!chooser.is_available());
    }

    #[test]
    fn a_helper_that_stops_is_reported() {
        // Arrange: 使えると知らせた後、すぐに終わる。
        let script = r#"echo '{"available":true}'"#;

        // Act
        let (chooser, events) = started("stops", script);

        // Assert
        assert_eq!(events.recv_timeout(WAIT).expect("a report"), Event::Ready);
        assert_eq!(events.recv_timeout(WAIT).expect("a report"), Event::Unavailable("the helper stopped".to_string()));
        assert!(!chooser.is_available());
    }

    #[test]
    fn a_helper_that_cannot_be_started_is_reported() {
        // Arrange
        let (sender, events) = mpsc::channel();

        // Act
        let _chooser = Chooser::start(Path::new("/nonexistent/kayoiji-zenz"), Path::new("model.gguf"), move |event| {
            let _ = sender.send(event);
        });

        // Assert
        let Event::Unavailable(reason) = events.recv_timeout(WAIT).expect("a report") else {
            panic!("the helper cannot have started");
        };
        assert!(reason.starts_with("the helper could not be started"), "{reason}");
    }

    #[test]
    fn answers_that_carry_an_error_or_cannot_be_read_are_dropped() {
        assert_eq!(parse_answer(r#"{"id":3,"error":"too long"}"#), None);
        assert_eq!(parse_answer(r#"{"id":3,"surface":""}"#), None);
        assert_eq!(parse_answer("not json"), None);
        assert_eq!(
            parse_answer(r#"{"id":3,"surface":"橋"}"#),
            Some(Event::Chosen {
                id: 3,
                surface: "橋".to_string()
            })
        );
    }
}
