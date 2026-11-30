//! チャットの AI (Claude Code、Codex、fm) を子プロセスとして起動し、標準入出力を画面と中継する。
//! 出力の中身は解釈しない。Astragal (Cyberneura、MIT) の `agent_process.rs` を元にしている。
//!
//! Claude Code と Codex は会話の間ずっと動かし、1 行の JSON をやり取りする。fm は 1 通ごとに起動し、
//! 会話の続きは fm が書く記録のファイルで引き継ぐ。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::WINDOW;

/// 終了を促してから強制終了に切り替えるまでの猶予。
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Claude Code に渡す設定。Bash をサンドボックスの中だけで動かし、使えない時は起動を断らせる。
/// サンドボックスの外でのやり直しも許さない。サンドボックスの中のコマンドも、読むだけのもの以外は許可を聞かせる。
///
/// 起動するフォルダー (`cwd`) にはテキストパッドの控えがある。サンドボックスは、既定では作業フォルダーへの
/// 書き込みを通す。利用者の設定の許可ルール (`permissions.allow`) も、そのまま効く。どちらでも控えを
/// 書き換えられないように、作業フォルダーへの書き込みを、サンドボックス (`denyWrite`) とファイルのツール
/// (`Edit` の deny。Write にも効く) の両方で禁じる。deny は許可ルールより優先される。
fn claude_settings(cwd: &Path) -> String {
    let cwd = cwd.to_string_lossy();
    serde_json::json!({
        "sandbox": {
            "enabled": true,
            "failIfUnavailable": true,
            "allowUnsandboxedCommands": false,
            "autoAllowBashIfSandboxed": false,
            "filesystem": { "denyWrite": [cwd] },
        },
        // 許可ルールのパスは、先頭の `//` が絶対パスを表す。
        "permissions": { "deny": [format!("Edit(/{cwd}/**)")] },
    })
    .to_string()
}

const EVENT_LINE: &str = "agent_event";
const EVENT_CHUNK: &str = "agent_chunk";
const EVENT_STDERR: &str = "agent_stderr";
const EVENT_EXIT: &str = "agent_exit";

/// 会話の間ずっと動かす AI。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
}

struct Process {
    child: Child,
    /// fm は、プロンプトを書いたら標準入力を閉じるので持たない。
    stdin: Option<Arc<Mutex<ChildStdin>>>,
}

#[derive(Default)]
struct Processes {
    map: HashMap<u32, Process>,
    /// これまでに受け付けた最大の ID。画面を読み込み直しても ID を使い回さないように、画面はこの次から番号を付ける。
    /// 使い回すと、前のプロセスの残りのイベントが新しい会話に混ざる。
    highest_id: u32,
    /// 全部を止めるたびに進める。読み込み直す前の画面が送った、処理待ちの起動の指示を断るため。
    generation: u64,
    /// 終了を待っているスレッド。アプリが終わる時に待って、強制終了まで済ませる。
    reaping: Vec<JoinHandle<()>>,
    /// 止めるように言われた ID。起動の指示と止める指示は別々に届くので、止める指示が先に着くことがある。
    /// 後から着いた起動を断らないと、画面が止めたつもりのプロセスが動き続ける。ID は使い回されない。
    stopped: HashSet<u32>,
}

struct Shared {
    /// AI を起動するディレクトリ。テキストパッドの控えがあるディレクトリ。
    cwd: PathBuf,
    /// fm の会話の記録を置くディレクトリ。
    transcripts: PathBuf,
    processes: Mutex<Processes>,
}

/// 起動した AI のプロセス。出力を読むスレッドと共有する。
#[derive(Clone)]
pub struct Agents(Arc<Shared>);

/// 子プロセスの出力と終了。画面には、同じ名前のイベントで渡す。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    /// 標準出力の 1 行 (JSON)。
    Line { id: u32, line: String },
    /// 標準出力の文章の続き。
    Chunk { id: u32, text: String },
    Stderr { id: u32, line: String },
    Exit { id: u32, code: Option<i32> },
}

type Sink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Clone, Serialize)]
struct Line {
    id: u32,
    line: String,
}

#[derive(Clone, Serialize)]
struct Chunk {
    id: u32,
    text: String,
}

#[derive(Clone, Serialize)]
struct Exit {
    id: u32,
    code: Option<i32>,
}

/// 出来事を、エディターのウインドウにイベントとして渡す。
fn window_sink(app: &AppHandle) -> Sink {
    let app = app.clone();
    Arc::new(move |event| {
        let _ = match event {
            Event::Line { id, line } => app.emit_to(WINDOW, EVENT_LINE, Line { id, line }),
            Event::Chunk { id, text } => app.emit_to(WINDOW, EVENT_CHUNK, Chunk { id, text }),
            Event::Stderr { id, line } => app.emit_to(WINDOW, EVENT_STDERR, Line { id, line }),
            Event::Exit { id, code } => app.emit_to(WINDOW, EVENT_EXIT, Exit { id, code }),
        };
    })
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reset {
    highest_id: u32,
    generation: u64,
    /// AI を起動するディレクトリ。画面に出す。
    cwd: String,
}

fn send_sigterm(child: &Child) {
    #[cfg(unix)]
    // SAFETY: 自分が起動して、まだ待ち終えていない子プロセスの ID に、シグナルを送るだけ。
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = child;
}

fn wait_exit(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            _ => return None,
        }
    }
}

/// SIGTERM を送った後の子プロセスを片付ける。猶予の間に終わらなければ SIGKILL する。
/// SIGKILL では、Claude Code が実行中のツールのコマンドを止められず、そのコマンドが残る。
/// アプリの終了がこの関数を待つので、どの待ちにも上限を付ける。
fn reap(mut child: Child) {
    if wait_exit(&mut child, EXIT_TIMEOUT).is_some() {
        return;
    }
    let _ = child.kill();
    if wait_exit(&mut child, EXIT_TIMEOUT).is_some() {
        return;
    }
    thread::spawn(move || {
        let _ = child.wait();
    });
}

/// 一覧から外したプロセスを終わらせる。終了は、呼び出し元を待たせないように別のスレッドで待つ。
fn terminate(processes: &mut Processes, process: Process) {
    send_sigterm(&process.child);
    processes.reaping.retain(|handle| !handle.is_finished());
    processes.reaping.push(thread::spawn(move || reap(process.child)));
}

fn stop_all(processes: &mut Processes) {
    processes.generation += 1;
    let drained: Vec<Process> = processes.map.drain().map(|(_, process)| process).collect();
    for process in drained {
        terminate(processes, process);
    }
}

impl Agents {
    pub fn new(cwd: PathBuf) -> Self {
        Self(Arc::new(Shared {
            cwd,
            transcripts: std::env::temp_dir().join(format!("kayoiji-textpad-chat-{}", std::process::id())),
            processes: Mutex::new(Processes::default()),
        }))
    }

    fn transcript(&self, conversation: u32) -> PathBuf {
        self.0.transcripts.join(format!("{conversation}.json"))
    }

    /// AI を起動するフォルダーの、リンクを解いたパス。無ければ作る。
    fn working_directory(&self) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.0.cwd)
            .and_then(|()| fs::canonicalize(&self.0.cwd))
            .map_err(|error| format!("作業フォルダーを開けませんでした: {error}"))
    }

    /// fm に 1 通を送るコマンド。その会話の記録があれば、続きにする。
    fn fm_command(&self, conversation: u32, instructions: &str) -> Result<Command, String> {
        fs::create_dir_all(&self.0.transcripts)
            .map_err(|error| format!("会話の記録を置く場所を作れませんでした: {error}"))?;
        let transcript = self.transcript(conversation);
        let mut command = Command::new("fm");
        command
            .args(fm_arguments(&transcript, transcript.exists(), instructions))
            .current_dir(&self.0.cwd);
        Ok(command)
    }

    /// アプリが終わる時に呼ぶ。終了を待つスレッドを残したまま終わると、SIGKILL まで進まない。
    pub fn stop_all_and_wait(&self) {
        let handles = {
            let mut processes = self.0.processes.lock().expect("agent lock");
            stop_all(&mut processes);
            std::mem::take(&mut processes.reaping)
        };
        for handle in handles {
            let _ = handle.join();
        }
        let _ = fs::remove_dir_all(&self.0.transcripts);
    }

    /// 動いているプロセスを全部止めて、会話の記録も消す。
    fn reset(&self) -> Reset {
        let mut processes = self.0.processes.lock().expect("agent lock");
        stop_all(&mut processes);
        let _ = fs::remove_dir_all(&self.0.transcripts);
        Reset {
            highest_id: processes.highest_id,
            generation: processes.generation,
            cwd: self.0.cwd.to_string_lossy().into_owned(),
        }
    }

    fn write(&self, id: u32, line: &str) -> Result<(), String> {
        let stdin = {
            let processes = self.0.processes.lock().expect("agent lock");
            processes
                .map
                .get(&id)
                .and_then(|process| process.stdin.as_ref().map(Arc::clone))
                .ok_or(format!("agent process {id} not found"))?
        };
        let mut stdin = stdin.lock().expect("stdin lock");
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|error| format!("AI に送れませんでした: {error}"))
    }

    /// ここで止めたプロセスには、終わった知らせを送らない。止めた側 (画面) が自分で状態を直す。
    /// 読み込み直す前の画面が送った止める指示 (`generation` が古い) は捨てる。捨てないと、読み込み直した
    /// 画面が同じ番号で起動したプロセスに当たる。
    fn stop(&self, id: u32, generation: u64) {
        let mut processes = self.0.processes.lock().expect("agent lock");
        if generation != processes.generation {
            return;
        }
        processes.stopped.insert(id);
        // 起動する前に止めた ID も、使った ID に数える。数えないと、画面を読み込み直した後にその ID が
        // もう一度使われて、起動を断ってしまう。
        processes.highest_id = processes.highest_id.max(id);
        if let Some(process) = processes.map.remove(&id) {
            terminate(&mut processes, process);
        }
    }
}

/// 画面が初めに呼ぶ。読み込み直す前の画面が起動したプロセスが残っていれば終わらせる。
#[tauri::command]
pub async fn agent_reset(app: AppHandle) -> Result<Reset, String> {
    Ok(app.state::<Agents>().reset())
}

/// 読み取りの切れ目で分かれた UTF-8 の文字を、次の読み取りとつないでから渡す。
#[derive(Default)]
struct Utf8Chunks {
    pending: Vec<u8>,
}

impl Utf8Chunks {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let complete = match std::str::from_utf8(&self.pending) {
            Ok(_) => self.pending.len(),
            // 末尾が文字の途中で切れている。続きを待つ。
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            // 途中に不正なバイトがある。待っても直らないので、置き換えて渡す。
            Err(_) => self.pending.len(),
        };
        let text = String::from_utf8_lossy(&self.pending[..complete]).into_owned();
        self.pending.drain(..complete);
        text
    }
}

/// 色などのエスケープシーケンスを落とす。fm も Codex も、端末でなくてもエラーに色を付ける。
fn strip_ansi(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            plain.push(c);
            continue;
        }
        if chars.next() == Some('[') {
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    plain
}

/// 行ごとに読む。不正な UTF-8 が 1 行混ざっただけで中継を止めないように、行ごとに置き換える。
fn for_each_line(reader: impl Read, mut on_line: impl FnMut(String)) {
    let mut reader = BufReader::new(reader);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&buffer);
        let line = line.trim_end_matches(['\n', '\r']);
        if !line.trim().is_empty() {
            on_line(line.to_string());
        }
    }
}

fn for_each_chunk(mut reader: impl Read, mut on_chunk: impl FnMut(String)) {
    let mut chunks = Utf8Chunks::default();
    let mut buffer = [0u8; 4096];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let text = chunks.push(&buffer[..read]);
                if !text.is_empty() {
                    on_chunk(text);
                }
            }
        }
    }
}

/// Claude Code を、1 行の JSON をやり取りする形で起動する引数。
///
/// `inherit` が false (既定) の時は、利用者の設定 (`--setting-sources ""`) も MCP サーバー (`--strict-mcp-config`) も
/// 読ませない。利用者の設定には、サンドボックスの外で動くものがある (MCP のツール、フック、サンドボックスから
/// 外したコマンド)。読ませると、`claude_settings` の書き込みの禁止はそれらに届かない。
fn claude_arguments(instructions: &str, cwd: &Path, model: &str, inherit: bool) -> Vec<String> {
    let settings = claude_settings(cwd);
    let mut arguments: Vec<String> = [
        "claude",
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        // ツールの許可は、標準入出力で画面に聞く。
        "--permission-prompt-tool",
        "stdio",
        "--settings",
        &settings,
        // 利用者の既定が auto などでも、許可を画面に聞かせる。
        "--permission-mode",
        "default",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    if !instructions.is_empty() {
        arguments.extend(["--append-system-prompt".to_string(), instructions.to_string()]);
    }
    // 空なら、Claude Code の既定のモデルに任せる。
    if !model.is_empty() {
        arguments.extend(["--model".to_string(), model.to_string()]);
    }
    if !inherit {
        arguments.extend(["--setting-sources", "", "--strict-mcp-config"].map(String::from));
    }
    arguments
}

/// 利用者のふだんの設定で動かさない時に切る、Codex の機能。app-server は、利用者の設定ファイルも許可ルール
/// (`~/.codex/rules`) も必ず読む (読ませない方法が無い)。Codex は、許可ルールに合うコマンドを、読むだけの
/// サンドボックスでも外で実行する (0.171 で、`git switch -c` が通るのを確かめた)。そのため、コマンドを実行する
/// 道具そのものを切る。フック、プラグイン、アプリ連携、ブラウザーやコンピューターの操作、サブエージェントも、
/// サンドボックスの外で動くので切る。
/// 知らない名前を渡すと Codex は起動を断る (名前が変わった版では、緩む側ではなく、起動しない側に倒れる)。
const CODEX_ISOLATED_FEATURES: [&str; 12] = [
    "shell_tool",
    "unified_exec",
    "code_mode_host",
    "hooks",
    "plugins",
    "remote_plugin",
    "apps",
    "browser_use",
    "computer_use",
    "in_app_browser",
    "multi_agent",
    "multi_agent_v2",
];

/// Codex のサンドボックス・指示・モデルは、起動した後の `thread/start` で画面が渡す。
/// `mcp_servers` は、利用者の設定を読ませない時に止める MCP サーバーの名前。
fn codex_arguments(inherit: bool, mcp_servers: &[String]) -> Vec<String> {
    let mut arguments: Vec<String> = ["codex", "app-server"].into_iter().map(String::from).collect();
    if inherit {
        return arguments;
    }
    for feature in CODEX_ISOLATED_FEATURES {
        arguments.extend(["--disable".to_string(), feature.to_string()]);
    }
    // 設定ファイルの `notify` のプログラムは、フックを切っても、ターンが終わるたびにサンドボックスの外で起動する。
    arguments.extend(["-c".to_string(), "notify=[]".to_string()]);
    // MCP サーバーは、機能を切っても、`mcp_servers={}` で上書きしても残る。名前ごとに止める。
    for server in mcp_servers {
        arguments.extend(["-c".to_string(), format!("mcp_servers.{server}.enabled=false")]);
    }
    arguments
}

/// Codex の設定ファイルに登録されている MCP サーバーの名前。設定ファイルが無ければ空。
/// 読めない時や、`-c` に書けない名前がある時は、止め損ねたまま起動しないようにエラーにする。
///
/// Codex が実際に読む設定は、ここで読むものと違うことがある (ログインシェルが `CODEX_HOME` を変える場合など)。
/// 止め損ねは、起動した後に画面の側が Codex に MCP サーバーの一覧を聞いて確かめる (`requireNoMcpTools`)。
fn codex_mcp_servers(config: &Path) -> Result<Vec<String>, String> {
    let text = match fs::read_to_string(config) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("Codex の設定を読めませんでした: {error}")),
    };
    let table: toml::Table = text.parse().map_err(|error| format!("Codex の設定を読めませんでした: {error}"))?;
    let Some(servers) = table.get("mcp_servers").and_then(toml::Value::as_table) else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    for name in servers.keys() {
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("Codex の MCP サーバー「{name}」を止められません。「ふだんの設定を使う」を選んでください"));
        }
        names.push(name.clone());
    }
    Ok(names)
}

/// Codex の設定ファイルの場所。
fn codex_config() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")))
        .unwrap_or_default()
        .join("config.toml")
}

fn fm_arguments(transcript: &Path, resume: bool, instructions: &str) -> Vec<String> {
    let transcript = transcript.to_string_lossy().into_owned();
    // プロンプトは標準入力で渡す。引数のプロンプトと標準入力を併用すると、fm は標準入力を黙って捨てる。
    let mut arguments = vec!["respond".to_string(), "--save-transcript".to_string(), transcript.clone()];
    if resume {
        arguments.extend(["--resume".to_string(), transcript]);
    } else if !instructions.is_empty() {
        arguments.extend(["--instructions".to_string(), instructions.to_string()]);
    }
    arguments
}

/// 利用者のログインシェル。
fn login_shell() -> PathBuf {
    std::env::var_os("SHELL").map_or_else(|| PathBuf::from("/bin/zsh"), PathBuf::from)
}

/// Claude Code と Codex は node で動く。入力メソッドから起動されたこのアプリの PATH には、利用者が入れた
/// コマンドの場所が無いので、ログインシェル越しに起動して利用者の PATH で探させる。シェルの設定ファイルが
/// 何か出力しても JSON に混ざらないように、標準入出力を退避してから読み込ませる。コマンドと引数は `"$@"` で
/// 渡すので、シェルには解釈させない。
///
/// 下のスクリプトは sh の書き方なので、それで動かないシェル (fish など) の時は zsh を使う。直接起動すると、
/// このアプリの PATH では必ず見つからない。
fn login_shell_command(shell: &Path, cwd: &Path, arguments: &[String]) -> Command {
    let known = matches!(shell.file_name().and_then(|name| name.to_str()), Some("zsh" | "bash" | "ksh" | "sh"));
    let shell = if known { shell } else { Path::new("/bin/zsh") };
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            concat!(
                "exec 3>&1 4>&2 5<&0 1>/dev/null 2>/dev/null </dev/null; ",
                "s=$1; shift; ",
                "if \"$s\" -lic ': >&3' </dev/null; then f=-lic; else f=-lc; fi; ",
                "exec \"$s\" \"$f\" 'cd -- \"$1\" 2>&4 || exit 1; shift; exec \"$@\" 0<&5 1>&3 2>&4 3>&- 4>&- 5<&-' kayoiji \"$@\""
            ),
            "kayoiji",
        ])
        .arg(shell)
        .arg(cwd)
        .args(arguments)
        .current_dir(cwd);
    command
}

enum Output {
    /// 1 行の JSON。標準エラーも、届いた時に画面へ渡す。
    Lines,
    /// 答えの文章そのまま。標準エラーは、失敗で終わった時だけ画面へ渡す。
    Text,
}

impl Agents {
    /// 子プロセスを起動して一覧に入れ、出力の中継を始める。`input` があれば、標準入力に書いて閉じる。
    fn launch(
        &self,
        id: u32,
        generation: u64,
        mut command: Command,
        output: Output,
        input: Option<String>,
        sink: Sink,
    ) -> Result<(), String> {
        let state = &self.0;
        fs::create_dir_all(&state.cwd).map_err(|error| format!("作業フォルダーを作れませんでした: {error}"))?;
        // 世代を確かめてから一覧に入れるまで、ロックを持ち続ける。起動してから入れるまでの間に全部を止める処理が
        // 走ると、一覧に無いそのプロセスを止められない。
        let (stdin, stdout, stderr) = {
            let mut processes = state.processes.lock().expect("agent lock");
            if generation != processes.generation {
                return Err("チャットは始め直されました".into());
            }
            if processes.map.contains_key(&id) {
                return Err(format!("agent process {id} already exists"));
            }
            if processes.stopped.contains(&id) {
                return Err("起動する前に止められました".into());
            }
            processes.highest_id = processes.highest_id.max(id);
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|error| format!("AI を起動できませんでした: {error}"))?;
            let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
            else {
                send_sigterm(&child);
                reap(child);
                return Err("AI の標準入出力を開けませんでした".into());
            };
            let stdin = Arc::new(Mutex::new(stdin));
            processes.map.insert(
                id,
                Process {
                    child,
                    stdin: input.is_none().then(|| Arc::clone(&stdin)),
                },
            );
            (stdin, stdout, stderr)
        };

        if let Some(input) = input {
            // 書き終えたら閉じる (`stdin` を手放す)。閉じないと、fm は入力の終わりを待ち続ける。
            thread::spawn(move || {
                let mut stdin = stdin.lock().expect("stdin lock");
                let _ = stdin.write_all(input.as_bytes());
            });
        }

        let live = matches!(output, Output::Lines);
        let report = Arc::clone(&sink);
        let errors = thread::spawn(move || {
            let mut kept = Vec::new();
            for_each_line(stderr, |line| {
                if live {
                    report(Event::Stderr {
                        id,
                        line: strip_ansi(&line),
                    });
                } else {
                    kept.push(line);
                }
            });
            kept
        });

        let state = Arc::clone(&self.0);
        thread::spawn(move || {
            match output {
                Output::Lines => for_each_line(stdout, |line| sink(Event::Line { id, line })),
                Output::Text => for_each_chunk(stdout, |text| sink(Event::Chunk { id, text })),
            }
            // 標準出力が閉じても、プロセスが動いていることがある。終わったのを確かめるまで一覧に残して止められる
            // ようにし、猶予を過ぎたらここから終わらせる。
            let deadline = Instant::now() + EXIT_TIMEOUT;
            let code = loop {
                let mut processes = state.processes.lock().expect("agent lock");
                // 一覧に無ければ、止めた側が片付けている。終わった知らせも送らない。
                let Some(process) = processes.map.get_mut(&id) else {
                    return;
                };
                match process.child.try_wait() {
                    Ok(Some(status)) => {
                        processes.map.remove(&id);
                        break status.code();
                    }
                    Ok(None) if Instant::now() < deadline => {}
                    _ => {
                        if let Some(process) = processes.map.remove(&id) {
                            terminate(&mut processes, process);
                        }
                        break None;
                    }
                }
                drop(processes);
                thread::sleep(Duration::from_millis(50));
            };
            // 貯めた標準エラーを渡すのは、文章のやり取りが失敗で終わった時だけ。JSON のやり取りでは届いた時に
            // 渡してあるので、標準エラーが閉じるのを待たない (孫プロセスが持ったままだと、閉じない)。
            if !live && code != Some(0) {
                for line in errors.join().unwrap_or_default() {
                    sink(Event::Stderr {
                        id,
                        line: strip_ansi(&line),
                    });
                }
            }
            sink(Event::Exit { id, code });
        });
        Ok(())
    }
}

/// Claude Code か Codex を起動する。`instructions` は Claude Code のシステムプロンプトに足し、
/// `model` は Claude Code のモデルにする (Codex には、どちらも画面が `thread/start` で渡す)。
/// `inherit` が false (既定) の時は、利用者の CLI の設定を読ませずに起動する。
#[tauri::command]
pub async fn agent_start(
    app: AppHandle,
    id: u32,
    generation: u64,
    agent: Agent,
    instructions: String,
    model: String,
    inherit: bool,
) -> Result<(), String> {
    let agents = app.state::<Agents>();
    let arguments = match agent {
        // 設定に書くのは実際のパス。リンクを通したパスでは、サンドボックスの禁止が当たらない。
        Agent::Claude => claude_arguments(&instructions, &agents.working_directory()?, model.trim(), inherit),
        Agent::Codex if inherit => codex_arguments(true, &[]),
        Agent::Codex => codex_arguments(false, &codex_mcp_servers(&codex_config())?),
    };
    let command = login_shell_command(&login_shell(), &agents.0.cwd, &arguments);
    agents.launch(id, generation, command, Output::Lines, None, window_sink(&app))
}

/// fm に 1 通を送る。答えは `agent_chunk` で届き、終わると `agent_exit` が届く。
/// `conversation` が同じ間は、前の会話の続きになる。
#[tauri::command]
pub async fn agent_respond(
    app: AppHandle,
    id: u32,
    generation: u64,
    conversation: u32,
    prompt: String,
    instructions: String,
) -> Result<(), String> {
    let agents = app.state::<Agents>();
    let command = agents.fm_command(conversation, &instructions)?;
    agents.launch(id, generation, command, Output::Text, Some(prompt), window_sink(&app))
}

/// JSON 1 行を標準入力に書く。JSON は画面が組み立てる。
#[tauri::command]
pub async fn agent_write(app: AppHandle, id: u32, line: String) -> Result<(), String> {
    app.state::<Agents>().write(id, &line)
}

#[tauri::command]
pub async fn agent_stop(app: AppHandle, id: u32, generation: u64) -> Result<(), String> {
    app.state::<Agents>().stop(id, generation);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_runs_sandboxed_and_asks_for_permissions() {
        // Arrange / Act
        let arguments =
            claude_arguments("指示", Path::new("/Users/me/Application Support/textpad"), "claude-sonnet-5-5", false);
        let default_model = claude_arguments("指示", Path::new("/tmp"), "", false);

        // Assert
        let settings = arguments
            .windows(2)
            .find(|pair| pair[0] == "--settings")
            .map(|pair| serde_json::from_str::<serde_json::Value>(&pair[1]).expect("settings are JSON"))
            .expect("settings are passed");
        assert_eq!(settings["sandbox"]["enabled"], true);
        assert_eq!(settings["sandbox"]["failIfUnavailable"], true);
        assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
        assert_eq!(settings["sandbox"]["autoAllowBashIfSandboxed"], false);
        // 控えのフォルダーは、利用者の許可ルールがあっても書き換えられない。
        assert_eq!(
            settings["sandbox"]["filesystem"]["denyWrite"],
            serde_json::json!(["/Users/me/Application Support/textpad"])
        );
        assert_eq!(
            settings["permissions"]["deny"],
            serde_json::json!(["Edit(//Users/me/Application Support/textpad/**)"])
        );
        assert!(arguments.windows(2).any(|pair| pair == ["--permission-prompt-tool", "stdio"]));
        assert!(arguments.windows(2).any(|pair| pair == ["--permission-mode", "default"]));
        assert!(arguments.windows(2).any(|pair| pair == ["--append-system-prompt", "指示"]));
        assert!(arguments.windows(2).any(|pair| pair == ["--model", "claude-sonnet-5-5"]));
        assert!(!default_model.iter().any(|argument| argument == "--model"));
        assert!(!arguments.iter().any(|argument| argument.contains("dangerously")));
    }

    #[test]
    fn claude_reads_the_users_settings_and_mcp_servers_only_when_asked_to() {
        let has = |arguments: &[String], flag: &str| arguments.iter().any(|argument| argument == flag);

        let isolated = claude_arguments("", Path::new("/tmp"), "", false);
        let inherited = claude_arguments("", Path::new("/tmp"), "", true);

        assert!(isolated.windows(2).any(|pair| pair == ["--setting-sources", ""]));
        assert!(has(&isolated, "--strict-mcp-config"));
        assert!(!has(&inherited, "--setting-sources") && !has(&inherited, "--strict-mcp-config"));
        // どちらでも、控えのフォルダーへの書き込みの禁止は渡す。
        assert!(has(&isolated, "--settings") && has(&inherited, "--settings"));
    }

    #[test]
    fn codex_runs_no_commands_and_no_mcp_servers_unless_the_users_settings_are_asked_for() {
        // Arrange
        let servers = vec!["node_repl".to_string(), "memento-mcp".to_string()];

        // Act
        let isolated = codex_arguments(false, &servers);
        let inherited = codex_arguments(true, &servers);

        // Assert
        for feature in ["shell_tool", "unified_exec", "code_mode_host", "hooks", "plugins", "multi_agent_v2"] {
            assert!(isolated.windows(2).any(|pair| pair == ["--disable", feature]), "{feature}");
        }
        assert!(isolated.windows(2).any(|pair| pair == ["-c", "notify=[]"]));
        assert!(isolated.windows(2).any(|pair| pair == ["-c", "mcp_servers.node_repl.enabled=false"]));
        assert!(isolated.windows(2).any(|pair| pair == ["-c", "mcp_servers.memento-mcp.enabled=false"]));
        assert_eq!(inherited, ["codex", "app-server"]);
    }

    #[test]
    fn the_mcp_servers_of_codex_are_read_from_its_config() {
        // Arrange
        let dir = std::env::temp_dir().join(format!("kayoiji-textpad-codex-config-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("directory");
        let config = dir.join("config.toml");
        fs::write(
            &config,
            "model = \"gpt\"\n[mcp_servers.node_repl]\ncommand = \"node\"\n[mcp_servers.node_repl.env]\nA = \"1\"\n[mcp_servers.memento-mcp]\ncommand = \"x\"\n",
        )
        .expect("written");
        let odd = dir.join("odd.toml");
        fs::write(&odd, "[mcp_servers.\"a b\"]\ncommand = \"x\"\n").expect("written");
        let broken = dir.join("broken.toml");
        fs::write(&broken, "[mcp_servers").expect("written");

        // Act / Assert
        let mut names = codex_mcp_servers(&config).expect("parsed");
        names.sort();
        assert_eq!(names, ["memento-mcp", "node_repl"]);
        assert_eq!(codex_mcp_servers(&dir.join("missing.toml")), Ok(Vec::new()));
        // 止められない名前や読めない設定では、止め損ねたまま起動しない。
        assert!(codex_mcp_servers(&odd).is_err());
        assert!(codex_mcp_servers(&broken).is_err());
    }

    #[test]
    fn fm_takes_instructions_only_when_the_conversation_starts() {
        let transcript = Path::new("/tmp/chat/3.json");

        let first = fm_arguments(transcript, false, "指示");
        let later = fm_arguments(transcript, true, "指示");

        assert_eq!(first, ["respond", "--save-transcript", "/tmp/chat/3.json", "--instructions", "指示"]);
        assert_eq!(later, ["respond", "--save-transcript", "/tmp/chat/3.json", "--resume", "/tmp/chat/3.json"]);
    }

    #[test]
    fn a_character_split_between_reads_is_joined() {
        // Arrange
        let bytes = "猫は静か".as_bytes();
        let mut chunks = Utf8Chunks::default();

        // Act: 「は」の途中 (4 バイト目) で切る。
        let first = chunks.push(&bytes[..4]);
        let second = chunks.push(&bytes[4..]);

        // Assert
        assert_eq!(first, "猫");
        assert_eq!(second, "は静か");
    }

    #[test]
    fn invalid_bytes_do_not_hold_back_the_text_after_them() {
        let mut chunks = Utf8Chunks::default();

        let text = chunks.push(b"a\xffb");

        assert_eq!(text, "a\u{fffd}b");
    }

    #[test]
    fn colors_are_removed_from_error_lines() {
        assert_eq!(strip_ansi("\u{1b}[38;2;255;107;128mfailed\u{1b}[0m"), "failed");
    }

    #[test]
    fn the_agent_starts_through_the_login_shell_without_shell_parsing() {
        // Arrange
        let arguments = vec!["claude".to_string(), "a b; rm -rf /".to_string()];

        // Act
        let command = login_shell_command(Path::new("/bin/zsh"), Path::new("/tmp/work dir"), &arguments);

        // Assert: 引数はシェルの文字列に埋め込まれず、位置引数のまま渡る。
        let passed: Vec<String> = command.get_args().map(|argument| argument.to_string_lossy().into_owned()).collect();
        assert_eq!(&passed[passed.len() - 3..], ["/tmp/work dir", "claude", "a b; rm -rf /"]);
        assert!(!passed[1].contains("rm -rf"));
    }

    /// 出来事を集める受け口。
    fn collector() -> (Sink, Arc<Mutex<Vec<Event>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let collected = Arc::clone(&events);
        let sink: Sink = Arc::new(move |event| collected.lock().expect("events lock").push(event));
        (sink, events)
    }

    /// 条件に合う出来事が届くまで待って、それまでに届いた出来事を返す。
    fn wait_for(events: &Arc<Mutex<Vec<Event>>>, found: impl Fn(&Event) -> bool) -> Vec<Event> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let seen = events.lock().expect("events lock").clone();
            if seen.iter().any(&found) {
                return seen;
            }
            assert!(Instant::now() < deadline, "the event did not arrive: {seen:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn exited(event: &Event) -> bool {
        matches!(event, Event::Exit { .. })
    }

    fn agents(name: &str) -> (Agents, PathBuf) {
        let dir = std::env::temp_dir().join(format!("kayoiji-textpad-agent-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        (Agents::new(dir.clone()), dir)
    }

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_line_written_to_the_process_comes_back_as_an_event() {
        // Arrange: 書かれた行をそのまま返すプロセスを、ログインシェル越しに起動する。
        let (agents, dir) = agents("lines");
        let (sink, events) = collector();
        let command = login_shell_command(Path::new("/bin/sh"), &dir, &["cat".to_string()]);
        agents.launch(1, 0, command, Output::Lines, None, sink).expect("launched");

        // Act
        agents.write(1, r#"{"type":"user"}"#).expect("written");
        let seen = wait_for(&events, |event| matches!(event, Event::Line { .. }));
        agents.stop(1, 0);

        // Assert
        assert_eq!(
            seen,
            [Event::Line {
                id: 1,
                line: r#"{"type":"user"}"#.to_string()
            }]
        );
        assert!(agents.write(1, "{}").is_err(), "a stopped process takes no more input");
        agents.stop_all_and_wait();
        assert!(!events.lock().expect("events lock").iter().any(exited), "a stopped process reports no exit");
    }

    #[test]
    fn the_process_starts_in_the_working_directory() {
        let (agents, dir) = agents("cwd");
        let (sink, events) = collector();
        let command = login_shell_command(Path::new("/bin/sh"), &dir, &["pwd".to_string()]);

        agents.launch(1, 0, command, Output::Lines, None, sink).expect("launched");
        let seen = wait_for(&events, exited);

        // シェルの設定ファイルの出力は混ざらず、コマンドの出力だけが届く。
        let [Event::Line { line, .. }, Event::Exit { code: Some(0), .. }] = seen.as_slice() else {
            panic!("unexpected events: {seen:?}");
        };
        assert_eq!(
            fs::canonicalize(line).expect("printed directory"),
            fs::canonicalize(&dir).expect("working directory")
        );
    }

    #[test]
    fn text_output_is_passed_on_and_errors_are_reported_when_the_process_fails() {
        // Arrange: 標準入力をそのまま答えとして書き、エラーを書いて失敗するプロセス。
        let (agents, _) = agents("text-failure");
        let (sink, events) = collector();
        let command = shell("cat; echo 'model unavailable' >&2; exit 3");

        // Act
        agents
            .launch(1, 0, command, Output::Text, Some("猫は静か".to_string()), sink)
            .expect("launched");
        let seen = wait_for(&events, exited);

        // Assert: 入力を閉じるので cat が終わり、エラーは終了の知らせより先に届く。
        assert_eq!(
            seen,
            [
                Event::Chunk {
                    id: 1,
                    text: "猫は静か".to_string()
                },
                Event::Stderr {
                    id: 1,
                    line: "model unavailable".to_string()
                },
                Event::Exit { id: 1, code: Some(3) },
            ]
        );
    }

    #[test]
    fn stderr_of_a_successful_text_run_is_not_shown() {
        let (agents, _) = agents("text-success");
        let (sink, events) = collector();
        let command = shell("printf answer; echo 'Transcript saved' >&2");

        agents.launch(1, 0, command, Output::Text, Some(String::new()), sink).expect("launched");
        let seen = wait_for(&events, exited);

        assert_eq!(
            seen,
            [
                Event::Chunk {
                    id: 1,
                    text: "answer".to_string()
                },
                Event::Exit { id: 1, code: Some(0) },
            ]
        );
    }

    #[test]
    fn a_start_that_arrives_after_its_stop_is_refused() {
        // Arrange: 起動の指示より先に、止める指示が着く。
        let (agents, _) = agents("stop-first");
        let (sink, events) = collector();
        agents.stop(1, 0);
        let counted = agents.0.processes.lock().expect("agent lock").highest_id;

        // Act
        let late = agents.launch(1, 0, shell("echo started"), Output::Lines, None, Arc::clone(&sink));
        let other = agents.launch(2, 0, shell("echo started"), Output::Lines, None, sink);

        // Assert: 止めた番号は起動せず、ほかの番号は起動する。止めた番号も、使った番号に数える。
        assert!(late.is_err());
        assert!(other.is_ok());
        assert_eq!(counted, 1);
        let seen = wait_for(&events, exited);
        assert!(seen.iter().all(|event| !matches!(event, Event::Line { id: 1, .. })), "{seen:?}");
    }

    #[test]
    fn an_unknown_login_shell_is_replaced_by_zsh() {
        let arguments = vec!["claude".to_string()];

        let command = login_shell_command(Path::new("/opt/homebrew/bin/fish"), Path::new("/tmp"), &arguments);

        let passed: Vec<String> = command.get_args().map(|argument| argument.to_string_lossy().into_owned()).collect();
        assert_eq!(&passed[passed.len() - 3..], ["/bin/zsh", "/tmp", "claude"]);
    }

    #[test]
    fn colors_are_removed_from_the_errors_of_a_json_process() {
        let (agents, _) = agents("stderr-colors");
        let (sink, events) = collector();
        let command = shell("printf '\\033[31mERROR\\033[0m tool disabled\\n' >&2");

        agents.launch(1, 0, command, Output::Lines, None, sink).expect("launched");
        let seen = wait_for(&events, exited);

        assert_eq!(
            seen.first(),
            Some(&Event::Stderr {
                id: 1,
                line: "ERROR tool disabled".to_string()
            })
        );
    }

    #[test]
    fn a_json_process_reports_its_exit_while_a_grandchild_keeps_stderr_open() {
        // Arrange: 標準エラーを持ったままの孫プロセスを残して、失敗で終わる。標準出力は孫に渡さない。
        let (agents, _) = agents("grandchild");
        let (sink, events) = collector();
        let command = shell("(sleep 5 >/dev/null) & exit 3");

        // Act
        let started = Instant::now();
        agents.launch(1, 0, command, Output::Lines, None, sink).expect("launched");
        let seen = wait_for(&events, exited);

        // Assert: 孫が終わるのを待たずに、終了が届く。
        assert_eq!(seen, [Event::Exit { id: 1, code: Some(3) }]);
        assert!(started.elapsed() < Duration::from_secs(4));
        agents.stop_all_and_wait();
    }

    #[test]
    fn a_start_requested_before_a_reset_is_refused() {
        // Arrange
        let (agents, _) = agents("reset");
        let (sink, events) = collector();
        agents
            .launch(1, 0, shell("sleep 30"), Output::Lines, None, Arc::clone(&sink))
            .expect("launched");

        // Act: 画面の読み込み直し。前の画面が送った起動の指示が、後から届く。
        let reset = agents.reset();
        let late = agents.launch(2, 0, shell("sleep 30"), Output::Lines, None, sink);

        // Assert
        assert_eq!((reset.highest_id, reset.generation), (1, 1));
        assert!(late.is_err());
        agents.stop_all_and_wait();
        assert!(events.lock().expect("events lock").is_empty());
    }

    #[test]
    fn a_stop_sent_before_a_reset_does_not_reach_a_process_started_after_it() {
        // Arrange: 画面の読み込み直しの後に起動したプロセス。
        let (agents, _) = agents("stale-stop");
        let (sink, _) = collector();
        let generation = agents.reset().generation;
        agents
            .launch(1, generation, shell("cat"), Output::Lines, None, sink)
            .expect("launched");

        // Act: 読み込み直す前の画面が送った止める指示が、遅れて届く。
        agents.stop(1, generation - 1);
        let after_stale_stop = agents.write(1, "{}");
        agents.stop(1, generation);
        let after_stop = agents.write(1, "{}");

        // Assert
        assert!(after_stale_stop.is_ok());
        assert!(after_stop.is_err());
        agents.stop_all_and_wait();
    }

    #[test]
    fn quitting_does_not_wait_for_a_process_that_ignores_the_request_to_stop() {
        let (agents, _) = agents("quit");
        let (sink, _) = collector();
        agents
            .launch(1, 0, shell("trap '' TERM; sleep 30"), Output::Lines, None, sink)
            .expect("launched");
        // trap が効くまで待つ。
        thread::sleep(Duration::from_millis(300));

        let started = Instant::now();
        agents.stop_all_and_wait();

        assert!(started.elapsed() < EXIT_TIMEOUT * 2 + Duration::from_secs(1));
    }

    /// 利用者のログインシェル越しでも、設定ファイルの出力が混ざらないことを、実際のシェルで確かめる。
    #[test]
    #[ignore = "reads the login shell's startup files"]
    fn the_real_login_shell_adds_nothing_to_the_output() {
        let (agents, dir) = agents("login-shell");
        let (sink, events) = collector();
        let command = login_shell_command(&login_shell(), &dir, &["pwd".to_string()]);

        agents.launch(1, 0, command, Output::Lines, None, sink).expect("launched");
        let seen = wait_for(&events, exited);

        assert!(
            matches!(seen.as_slice(), [Event::Line { .. }, Event::Exit { code: Some(0), .. }]),
            "unexpected events: {seen:?}"
        );
    }

    /// 実際の fm で、2 通目が 1 通目の続きになることを確かめる。
    #[test]
    #[ignore = "runs Apple's on-device model through the fm command"]
    fn fm_continues_the_conversation_from_its_transcript() {
        // Arrange
        let (agents, _) = agents("fm");
        let answer = |id: u32, prompt: &str| {
            let (sink, events) = collector();
            let command = agents.fm_command(7, "Answer with the single word only.").expect("command");
            agents
                .launch(id, 0, command, Output::Text, Some(prompt.to_string()), sink)
                .expect("launched");
            let seen = wait_for(&events, exited);
            assert_eq!(seen.last(), Some(&Event::Exit { id, code: Some(0) }), "{seen:?}");
            seen.iter()
                .filter_map(|event| match event {
                    Event::Chunk { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>()
        };

        // Act
        let first = answer(1, "Remember this code word: zebra. Reply with OK.");
        let second = answer(2, "What was the code word?");

        // Assert
        assert!(!first.trim().is_empty());
        assert!(second.to_lowercase().contains("zebra"), "second answer: {second}");
        agents.stop_all_and_wait();
        assert!(!agents.transcript(7).exists(), "the transcript is removed on quit");
    }
}
