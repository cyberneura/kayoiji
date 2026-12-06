# Kayoiji

macOS の日本語入力メソッド。「かな」「英数」キーで切り替える日本語入力が既定で、オプションの自動切り替えを
有効にすると、日本語と英語をキーで切り替えずに入力できる。全体像は `README.md` を読むこと。

## 構成

- `crates/kayoiji-core`: OS に依存しないエンジン。判定 (`detector.rs`)、状態機械 (`engine.rs`)、
  かな漢字変換 (`converter.rs`)、辞書 (`dict.rs`)、判断データベース (`rules.rs`、`data/rules.toml`)
- `crates/kayoiji-check`: 英文チェックの部品。綴りの検査 (`spelling.rs`) と、言語モデルの補助プロセス
  (`helper/english-check.swift`) の呼び出し (`review.rs`)
- `crates/kayoiji-zenz`: 変換の先頭の候補を言語モデル (zenz) で選び直す補助プロセス。llama.cpp でモデルを動かす。
  モデルの読み込み・下書きの選び直し (`lib.rs`) と、標準入出力で依頼に答える実行ファイル (`main.rs`)
- `crates/kayoiji-neural`: 補助プロセス `kayoiji-zenz` を呼ぶ側 (`chooser.rs`)、やり取りの形式 (`protocol.rs`)、
  ダウンロードするモデルの取得元 (`model.rs`)。llama.cpp はリンクしない
- `crates/kayoiji-cli`: 辞書のビルド、動作確認 (`type`、`explain`)、精度の評価 (`evaluate`)
- `crates/kayoiji-windows`: Windows 版。TSF のテキストサービスの DLL。入力先のプロセスに読み込まれ、
  スレッドごとにエンジンを持つ。候補ウインドウは Win32 と GDI で描く (`tsf/window.rs`)。OS に依存しない
  キーの読み替え (`keys.rs`) と候補ウインドウの内容 (`panel.rs`) はどの OS でもテストする
- `src-tauri`: Tauri アプリ。`imk.rs` が InputMethodKit との接続、`overlay.rs` が候補ウインドウ、
  `secure_input.rs` がセキュア入力で日本語入力に切り替えられない間の知らせ
- `pad/src-tauri`: KayoijiPad。エンジンを入力メソッドとして入れずに試すための、テキストエリアだけのアプリ
- `textpad/src-tauri`: テキストパッドの補助アプリ。入力中に開くエディター (CodeMirror、`src/routes/textpad`) で、
  書いた文章を入力先へ流し込む。`Kayoiji.app/Contents/Helpers` に入れて配り (`tauri.conf.json` の
  `beforeBuildCommand` と `bundle.macOS.files`)、入力メソッドが常駐させる (`src-tauri/src/textpad.rs`)。
  エディターの横のチャットの AI (Claude Code、Codex、fm) を子プロセスとして起動し、出力を画面へ中継する (`agent.rs`)
- `src`: SvelteKit のフロントエンド (`/overlay`、`/settings`、KayoijiPad の `/pad`、テキストパッドの `/textpad`)。
  KayoijiPad のテキストの編集は `src/lib/pad.ts` にあり、`pad.test.ts` でテストする。
  テキストパッドのチャットは `src/lib/chat` にある。会話の状態と AI のプロセスの管理は `chat.svelte.ts`、
  AI ごとの通信の解釈は共有のエンジン `vendor/beckwell-ai-chat` (git submodule、import は `$ai-chat/<名前>.ts`)。
  Kayoiji の側にあるのは、プロトコルの選択と Codex への Kayoiji 固有のオプション (`agents.ts`)、コードブロックの
  挿入ボタン (`insert.ts`。`ChatLog.svelte` が `configureMarkdown` で渡す) だけ。エンジンを変える時は、
  エンジンのリポジトリで変えて push してから、ここの submodule を上げる

## コマンド

```sh
pnpm data                    # 辞書の元データを取得して data/build に辞書を作る
pnpm helper                  # 英文チェックと言語モデルの補助プロセスを data/build にビルドする (CMake が要る)。無いとアプリのクレートをビルドできない
cargo test --workspace
cargo clippy --workspace --all-targets
pnpm test                    # フロントエンドのユニットテスト (vitest)
pnpm check
pnpm pad                     # KayoijiPad を開発モードで起動する
./scripts/install-macos.sh   # ビルドして /Library/Input Methods にインストールする (管理者のパスワードを聞く)。インストール済みなら置き換える (j-menu の「Install locally」)
```

## 開発の決まり

- エンジンの挙動を変えたら、`engine.rs` のテストに打鍵の列 (`Simulator::run`) で場面を足す。
  テストは小さな辞書 (`converter::tests::sample_dictionary`) で動くので、実辞書は要らない
- エンジンの既定は日本語入力 (`EngineConfig::auto_switch` が false)。判定を通る場面のテストは `simulator()`
  (自動切り替え)、日本語入力のテストは `simulator_with(false)` で書く。`kayoiji-cli` はいつも自動切り替えで動く
- 入力ソースの一覧に並ぶのも、メニューバーのアイコンが決まるのも、OS の入力モード (`Info.plist` の
  `ComponentInputModeDict`) の単位。一覧に Kayoiji を 1 つだけ並べたままアイコンを切り替えるために、
  Google 日本語入力と同じ形にしてある
  - 直接入力は Kayoiji の中のモードにしない。エンジンが直接入力になったら、`imk.rs` が OS の英字の
    キーボード配列を選ぶ (`input_source::select_ascii_layout`)。待ち時間は入れない。「かな」で OS が
    Kayoiji を選び直すと、`mode_selected` がエンジンを「かな」で入るモードにする
  - 入力モードは日本語入力 (`あ`) と自動切り替え (`通`) の 2 つで、設定 (`auto_switch`) に合う側だけを
    有効にする (`imk.rs` の `sync_input_mode`、`input_source::keep_one_mode_enabled`)。
    自動切り替えは入力ソースを追加する画面に出さない (`tsInputModeIsVisibleKey` が false)。
    隠した入力モードは、有効にしようとしても有効にならない (macOS 27 で確認) ので、自動切り替えでも
    アイコンは `あ` のまま。`keep_one_mode_enabled` は、有効にした側を一覧を取り直して確かめてから、もう片方を
    無効にする。入力モードを消さないのは、前の版で自動切り替えだけを有効にした利用者の入力ソースを残すため。`tsVisibleInputModeOrderedArrayKey` にも残す。インストールの
    `input-source enable` が、OS が入力モードを全部認識したかをこの配列で確かめる
  - 英文チェックに OS の入力モードは無い
- 「英数」を押すと OS の英字のキーボード配列に切り替わり、以後の打鍵は Kayoiji に届かない。「英数」を
  続けて押す操作は作れない。続けて押す操作は「かな」で作る (`DOUBLE_PRESS_MS`)
- 入力モードやアイコンを変えた版は、ログインし直すまで、システム設定の一覧やメニューバーに前の内容が残る
  ことがある。OS が持っている内容は、`TISCreateInputSourceList` を読むだけの Swift で確かめられる
  (入力ソースを登録・有効化・選択するコマンドは、利用者に断らずに実行しない)
- 入力メニューで Kayoiji がグレーアウトし、「かな」で入力先に表示できない文字が入る時は、OS が保存した入力ソース
  (`com.apple.HIToolbox` の `AppleEnabledInputSources`) と TIS の報告が食い違っていることがある。
  システム設定で Kayoiji を外して追加し直すと直る。`pnpm tauri build` はビルドした `target/` の `Kayoiji.app` を
  LaunchServices に登録するので、同じバンドル ID が 2 つ登録された状態になる (`lsregister -u` で外せる)
- 打鍵の文字は、Shift を反映した `characters` から取る (`imk.rs` の `key_press`)。
  `charactersIgnoringModifiers` は、入力メソッドに届く時には Shift も無視した小文字になっている
- メニューバーのアイコンは `scripts/make-menu-icon.swift` で作る
- 変換の学習は 2 種類ある。文節ごとに選んだ候補 (`Learning::conversions`) は、エンジンが候補の先頭に
  置くだけで、読みが文節と一致する時にしか効かない。区切り直して覚えた語 (`Learning::phrases`) は、
  変換器のラティスに入る (`Converter::learn_phrase`) ので、文の途中や助詞の前でも効く。
  変換の結果を変えるのは後者だけなので、覚える条件 (`Engine::learn_phrase`) やコスト (`PHRASE_COST`) を
  変えたら、実辞書で確かめる (`kayoiji-cli type` で区切り直して確定し、続けて別の読みを変換する)。
  テスト用の辞書と実辞書では、付属語の範囲が違う (実辞書は「路」のような接尾語も付属語)
- キーの動作を変えたら、その動作を説明している 3 か所を合わせる。`README.md` のキー操作の表、
  設定画面の表 (`src/routes/settings`)、候補ウインドウの案内 (`src/routes/overlay`)
- 判定のしきい値や規則を変えたら、`kayoiji-cli evaluate` を実行して、変更前後の数値を比べる。
  個別の単語は `kayoiji-cli explain <単語>` で値を見る
- エンジンの挙動は、まず KayoijiPad (`pnpm pad`) で確認する。OS の入力ソースが英字の時だけ内蔵のエンジンが動く
- 入力メソッドは OS が起動する。`pnpm tauri dev` では入力を試せないので、入力メソッドとしての確認は
  `./scripts/install-macos.sh` で入れ直して行う。入れ直すと利用者の入力環境が変わるので、
  利用者に断ってから行う
- 入力メソッドのプロセスの中に、文字を入力させるウインドウを作らない。そのウインドウでの打鍵が同じプロセスの
  入力メソッドへの問い合わせになり、メインスレッドが自分の返事を待って止まる。テキストパッドを別のプロセスにしたのはこのため
- InputMethodKit のコールバックはメインスレッドで呼ばれる。入力先 (`client`) のメソッドを呼ぶ間は、
  `imk.rs` の `RUNTIME` を借用しない (入力先からの呼び出しが戻ってくることがある)
- KayoijiPad を開発モードで起動している間は、Rust のソースを保存するたびにアプリが再起動する。
  利用者が試している間は、Rust のソースを変えない
- 学習 (`learning.json`) は、同じファイルに書くプロセスが複数ありうる (Windows では入力先のプロセスごと、macOS でも
  入力メソッドと KayoijiPad)。保存はロック (`learning.json.lock`) を取ってから読み直し、そのプロセスの変更
  (`learning.rs` の `Change`) を重ねて書く。変更の種類を足す時は、2 度適用しても結果が変わらないようにする
- 入力メソッドが起動しないと、選んでも何も打てなくなる。起動を止めてよいのは辞書が開けない時だけで、
  利用者のファイル (`rules.toml`、`settings.toml`、`learning.json`) が読めない時は既定の内容で起動する
- 入力先の確定済みの文字列を書き換える処理 (Ctrl+J の読み直し) は、書き換える前に入力先の内容と照合する。
  クリックでのキャレットの移動は、入力メソッドに通知されない
- `scripts/install-macos.sh` の入れ替えの部分を変えたら、`scripts/test-install-macos.sh` で、失敗や中断の後に使える版が
  残ることを確かめる (`pnpm tauri build --bundles app` の後に実行する)。スクラッチのディレクトリと偽の道具で動かすので、
  入っている Kayoiji にも OS の入力ソースにも触らない。場面を足す時も、本物の `~/Library` や OS への登録に触らせない。
  管理者の権限で置く道 (`sudo`) は通らないので、そこは実際にインストールして確かめる
- 英文チェック (`InputMode::English`) は、エンジンが英文を受け取るだけで、綴りの検査 (`kayoiji-check` の
  `spelling`、OS のスペルチェッカー) と訂正文・訳 (`review`、補助プロセス `helper/english-check.swift`) は
  アプリ側 (`imk.rs`、KayoijiPad) がエンジンの外で作る。補助プロセスを変えたら、`pnpm helper` の後に
  `KAYOIJI_ENGLISH_CHECK="$PWD/data/build/english-check-<ターゲット名>" cargo test -p kayoiji-check -- --ignored` で
  実際の言語モデルを通して確かめる (テストの作業ディレクトリはクレートの場所なので、絶対パスで渡す)
- 言語モデル (Foundation Models) には、訂正と訳を別々の 1 行の問いで頼み、答えの長さを抑える。
  構造化出力 (`@Generable`) で 1 度に受け取ると、生成が止まらずに 10 秒以上かかることがあった
- メインスレッドは補助プロセスを待たない。起動・依頼の書き込み・答えの読み取りは `Reviewer` の中のスレッドが行う。
  綴りの訂正候補を作る処理 (1 語あたり数十ミリ秒) も打鍵のたびには行わず、打鍵が止まってから行う (`Guesses::Lookup`)
- 変換の先頭の候補を言語モデル (zenz) で選び直す機能 (設定 `neural_conversion`、既定は無効) は、エンジンの外で作る。
  エンジンは材料を返し (`Engine::conversion_reading`、`Engine::conversions`)、選んだ結果を受け取る (`Engine::prefer_conversion`) だけ。
  いつ頼み、いつ置き換えるかは `kayoiji-core` の `suggest.rs`、補助プロセスとのやり取りは `imk.rs` の `suggest` と `chooser_event`
  - 変換を置き換えるのは、変換を始めてから打鍵が無い間だけ (`Converting::untouched`)。利用者が候補を選んだり
    区切り直したりした後の変換と、読んでいる途中の変換 (`LATE_ANSWER_MS` より後) は変えない。変換を変えずに戻るキー
    (日本語入力の「かな」) も打鍵に数えるので、`untouched` は `Engine::handle` の先頭で落とす。エンジンに渡さずに戻る打鍵も
    数えるように、`imk.rs` の `handle_key` は最初に `Engine::touch` を呼ぶ。置き換えてよい時間は、打鍵を受け取った時刻から数える
  - 答えが変換を始める前に届いていれば、入力先に出す前に置き換える (`Suggestions::replace_at_start`、`imk.rs` の `handle_key`)。
    辞書だけの変換を 1 度出してから置き換えない
  - 利用者が選んだ表記を、モデルに上書きさせない。`prefer_conversion` は、選んだ表記 (`Engine::chosen`) を文節の先頭に置き、
    その文節の区切りや、区切り直して覚えた語を変える変換を使わない。出たままの表記を確定した時にも学習に記録するので、
    候補を選び直して確定した読みには印を付ける (`Learning::record_pick`)。印の無い読みは、覚えている表記が 1 つだけで
    辞書の先頭と同じなら、選んだものとは扱わない
  - モデルを使っている間 (`Engine::set_advised`) と、モデルが選んだ変換 (`Converting::preferred`) では、候補を選び直した文節と
    区切り直した文節だけを覚える (`commit`)。出たままの表記まで覚えると、モデルが文に合わせて選んだ表記が、その読みに固定される
  - 覚えている答えは、学習が変わったら捨てる (`Engine::learning_revision`)。学習が変わると、同じ読みでも辞書の変換が変わる
  - llama.cpp は補助プロセス (`kayoiji-zenz`) にだけリンクする。入力メソッドのプロセスには入れない。落ちると何も打てなくなる
  - モデルはアプリに同梱しない。通信するのは、利用者が設定画面でダウンロードを頼んだ時だけ (`src-tauri/src/neural.rs`)。
    モデルを替える時は、`kayoiji-neural` の `model.rs` (URL、SHA-256、大きさ) と `scripts/fetch-zenz.sh` を合わせる
  - 入力先を呼ぶ処理 (読みの直前の文章を読む `context_before_preedit`) は、`RUNTIME` を借用せずに行う
- モデルの使い方や、モデルに許すコストの増加 (`kayoiji-zenz` の `MAX_COST_GAP`) を変えたら、`kayoiji-cli zenz` で
  変更前後の正解率を比べる (`pnpm data` と `scripts/fetch-zenz.sh` の後に
  `cargo run --release -p kayoiji-cli --features zenz -- zenz`)。llama.cpp をソースからビルドするので、feature は既定で無効
- `llama-cpp-2` を上げたら、`KAYOIJI_ZENZ_MODEL=<gguf の絶対パス> cargo test -p kayoiji-zenz -- --ignored` で、
  本家の llama.cpp で zenz を読み込むための読み替え (`kayoiji-zenz` の `TOKENIZER` と `END`) がまだ効くことを確かめる。
  補助プロセスから変換の置き換えまでは、`crates/kayoiji-neural/tests/real_helper.rs` の先頭に書いた手順で確かめる
- 辞書の形式 (`dict.rs` の `MAGIC`) を変えたら、`pnpm data` で `data/build` を作り直す
- 辞書の元データ (`data/raw`) とビルドした辞書 (`data/build`) はコミットしない
- Windows 版 (`crates/kayoiji-windows/src/tsf`) は、macOS でも `cargo check -p kayoiji-windows --target x86_64-pc-windows-msvc`
  で型を検査できる (リンクはできない)。ビルドとテストは `.github/workflows/windows.yml` の Windows の runner で行う。
  TSF は編集セッションの途中でこちらのメソッドを呼び返すことがあるので、状態の `RefCell` を借りたまま TSF を呼ばない
- Windows 版のインストーラー (`installer/windows/kayoiji.nsi`) は、まだ無い名前の版ごとのフォルダー (同じ版を入れ直す時は
  `<版>-2`) に DLL と辞書を置いてから、登録し直す。入力方式の DLL は動いているアプリが読み込んだまま放さないので、
  同じ場所には上書きできない。前の版のフォルダーは、次のログオンの時に RunOnce で丸ごと消す。リリースでは
  `release.yml` の `build-windows` が作って Release に添付する。Windows 版の依存のライセンスは `THIRD-PARTY-NOTICES-windows.txt`
  (`pnpm notices` が作る。直接の依存が載っていないと `kayoiji-windows` のテストが落ちる)
- リリースは `.github/workflows/release.yml` が行う。main の版 (`Cargo.toml` の workspace、`package.json`、
  `src-tauri/tauri.conf.json`、`pad/src-tauri/tauri.conf.json`。4 か所をそろえる) がまだリリースしていない版なら、
  macOS 26 の runner で辞書と補助プロセスを作り、`Kayoiji.app` を Developer ID で署名・公証して zip を Release に添付する。
  Homebrew の Cask (`cyberneura/homebrew-tap` の `Casks/kayoiji.rb`) は、tap の側が 1 時間ごとに最新のリリースを読んで更新する
- 配布物に入る依存 (Rust のクレート、WebView に入る npm のパッケージ) を足したり上げたりしたら、`pnpm notices` で
  `THIRD-PARTY-NOTICES.txt` を作り直してコミットする。直接の依存が載っていないと、`src-tauri` のテストが落ちる。
  WebView に入る npm のパッケージを足した時は、`scripts/generate-third-party-notices.sh` の `BUNDLED_PACKAGES` にも足す。
  辞書やデータの出典を変えたら `THIRD-PARTY-NOTICES.md` を直し、`pnpm notices` を実行する
- 絵文字のデータは emoji-explorer (`https://emoji.ytyng.com/`) から取得する。ビルド (`kayoiji-core` の
  `emoji::Source`) で、肌の色の違いを基本の絵文字の下にまとめた一覧 (`emoji.json`) と、キーワードから
  基本の絵文字を引く辞書 (`emoji.dict`) を作る。索引には U+FE0F の無い形や一覧に無い記号が混ざるので、
  一覧の絵文字に読み替えてから使う。漢字のキーワードには、Mozc の辞書で読みを足す。
  `data/build` に絵文字のデータが無ければ、エンジンは絵文字を出さずに動く
- テキストパッドのチャットは、AI を控えのフォルダーで起動する。控えを書き換えさせないために、Claude Code は
  サンドボックスと `--permission-mode default` (利用者の既定が auto でも、許可を画面に聞く) で動かし、控えのフォルダーへの
  書き込みを `sandbox.filesystem.denyWrite` と `Edit` の deny で禁じる (`agent.rs` の `claude_settings`)。利用者の設定の
  許可ルール (`permissions.allow`) は、モードだけでは守れない。Codex は `read-only` のサンドボックスで、
  承認の方針を `never` にして動かす (`chat.svelte.ts` の `CODEX_THREAD`)。`on-request` にすると、画面で承認したコマンドが
  サンドボックスの外で動いて、控えも書き換えられる。ここを緩めない。
- チャットの Claude Code と Codex は、既定では、利用者の CLI の設定のうちサンドボックスの外で動くものを使わせずに
  起動する (`Chat.inherit` が false。`agent.rs` の `claude_arguments` と `codex_arguments`)。Claude Code は設定を読ませない。
  Codex の app-server は設定ファイルも許可ルールも必ず読むので、機能を切る。利用者の設定には、サンドボックスの外で動くものがある
  (MCP のツール、フック、Claude Code の `sandbox.excludedCommands`、Codex の `~/.codex/rules` の許可ルール)。
  Codex は、許可ルールに合うコマンドを `read-only` + `never` でも外で実行する。app-server には許可ルールを読ませない
  方法が無いので、コマンドを実行する機能ごと切る (`CODEX_ISOLATED_FEATURES`)。設定ファイルの `notify` のプログラムも
  毎ターン外で起動するので、`-c notify=[]` で消す。MCP サーバーは、機能を切っても残るので、設定ファイルから名前を読んで
  1 つずつ止め、起動した後に `mcpServerStatus/list` でツールを持つサーバーが残っていないことを確かめる (エンジンの `codex.ts` の
  `requireNoMcpTools`)。Codex を上げた時は、隔離の引数で起動して、モデルに渡る道具にシェルや MCP が無いことを確かめる。起動の引数を変えたら、実際の CLI で、広い許可ルール
  (`--allowedTools 'Bash(touch:*)' Write Edit`) を付けても控えのフォルダーに書けないことと、読むコマンドが通ることを確かめる。
  Codex の `read-only` は `/tmp` の下には書けるので、確かめるフォルダーはホームの下に作る
- チャットの AI のプロセスは、作り直すと番号 (ID) が変わる。前のプロセスから遅れて届いた出力や非同期の戻りに、
  今の会話を書き換えさせない (`chat.svelte.ts` の `live()`、Rust の側の世代)。`cargo test -p kayoiji-textpad -- --ignored` は、
  利用者のログインシェルと実際の `fm` を通す
- テキストパッドを開く時に入力中だった未確定文字列 (かなの入力中、変換中) は、エンジンから状態ごと取り出して
  (`Engine::take_composition`)、エディターで続きから入力できるように戻す (`Engine::restore_composition`)
  - 取り出した後のエンジンは空にする。エディターが開くまでの間に、エンジンに未確定文字列を持たせたままにしない。
    持たせたままにすると、その間の打鍵・入力先の切り替え・設定の変更が、その文字列をほかの入力先に確定する
  - 補助アプリは、画面がエディターの内容を作り終えてからウインドウを表示して、`Reply::Ready` を返す。入力メソッドは、
    Ready が届いて、エディターの入力先がつながった後で戻す (`imk.rs` の `deliver_to_textpad`)。先に出すと、
    エディターが内容を作り直す時に消える
  - 戻せなかった時 (出し直す前に打鍵があった、入力モードが変わった、エディターの入力先がつながらなかった、
    つながるのが準備の 2 秒より後になった) は、取り出したものを持ち続けて、閉じる時に文字列として入力先に入れる
    (`finish_textpad`)。送った時は文章の前に足し、送らずに閉じた時は元の文字列を戻す。出し直す前に開き直した時は、
    今度のエディターの初めの内容に足す
  - 取り出した文字列は、エディターの初めの内容 (`Request::Open` の `seed`) に入れない。両方に入れると 2 度入る。
    `seed` に入るのは、取り出さなかった文字列と、前に開いた時に出し直せなかった文字列 (`opening_texts`)
  - エディターに出し直した未確定文字列は、エディター以外の入力先が外れた知らせでは確定しない (`belongs_to_pad`)。
    開いた時の入力先が外れた知らせは、出し直した後に届くことがある
  - 出し直した後、何も打鍵しないまま押した Esc は、エンジンに渡さずにエディターへ通す (`closes_untouched_textpad`)。
    エディターは送らずに閉じて、元の文字列が入力先に戻る
- テキストパッドを開くたびに、チャットは閉じた状態から始める。広げたウインドウは、位置を決める前に Rust の側が戻す
  (`textpad/src-tauri/src/lib.rs` の `shrink_without_chat`)
- 絵文字モード (`Engine::emoji_search`、`emoji_search.rs`) の検索語は、未確定文字列にせず候補ウインドウにだけ出す。
  未確定文字列にすると、入力先の切り替えなどで検索語が確定されてしまう
- コードコメントは日本語で、コードから読み取れない理由だけを書く
- OS は、`/Library/Input Methods` にある入力メソッドだけを、セキュア入力 (Secure Event Input) の間も使える入力ソースとして扱う。
  HIToolbox の `islGetInputSourceIsSecureCandidate` が、OS に付属の入力ソースでなければ、バンドルのパスが
  `/Library/Input Methods/` で始まるかを見る (macOS 27 を逆アセンブルして確認)。使える入力ソースの一覧は、非公開の
  `TISCreateSecureKeyboardInputSourceList` で読める。インストールのスクリプトも Homebrew の Cask も、この場所に入れる
  - ユーザーごとの `~/Library/Input Methods` に入れると、ほかのプロセスがセキュア入力をオンにしている間 (パスワード欄に
    フォーカスを残して裏に回ったアプリ、認可のダイアログ) にフォーカスが入った入力欄から外されて、セキュア入力の間も使える
    ほかの入力ソース (ほかに無ければ英字のキーボード配列) になる。「かな」を押すと入力ソースは Kayoiji になるが、打鍵は
    入力メソッドに届かない。オフに戻っても、その入力欄にフォーカスを入れ直すまで続く。
    知らせ (`secure_input.rs`) は、`/Library/Input Methods` の外で動いている時にだけ出す
  - 置き場所を移した後も、移す前から動いているアプリは、起動し直すまで前の置き場所の扱いを続ける (セキュア入力がオンの間に
    前面にすると、英字のキーボード配列になる。Finder・システム設定・Electron のアプリで確認。移した後に起動したアプリでは
    Kayoiji のままで、英字になった後に「かな」を押せば打鍵が届く)。移す前から動いているアプリの中で打鍵が届くかは、
    確かめていない。ログインし直すと全部のアプリが起動し直す。移す前から動いているアプリは、入力メソッドを前の置き場所から
    起動しようとするので、入力メソッドのプロセスが止まると起動し直せず、選んでも何も打てなくなる (移した後に起動したアプリからは
    起動できる)。インストールのスクリプトは、入れ替えた版を起動しておく
  - 入力モードを ASCII を打てる扱いにしない (`Info.plist` の `tsInputModeCharacterRepertoireKey` に `Latn` を入れない)。
    パスワード欄は入力ソースを ASCII を打てるものに絞るので、Apple・Google・azooKey の日本語入力と同じ形にそろえてある。
    この形で、パスワード欄では OS が英字に切り替えて、出た時に戻すことを確かめた。日本語の入力メソッドを 2 つ有効に
    している間は、パスワード欄から出ても戻らないことがある (Google 日本語入力と並べた時に確認。理由は調べていない)
  - 確かめる時は、打鍵を CGEventPost で流して、入力欄が未確定文字列を持つかを見る。入力ソースの表示 (TIS) だけでは分からない。
    セキュア入力がオンでも、フォーカスが動くまでは打鍵が届く。`cargo test -p kayoiji -- --ignored secure_input` は、
    OS の記録の読み方だけを確かめる (一瞬、実際にオンにする)
  - 知らせに出す pid (`kCGSSessionSecureInputPID`) は、オンにしたプロセスではなく、オンになった時に前面にあったアプリ。
    IORegistry の値はそのまま残り、`CGSessionCopyCurrentDictionary` の値は今の前面のアプリに変わっていく。知らせるのは、
    その pid が今の前面のアプリと違う間。`IsSecureEventInputEnabled` はスレッドセーフではないので、メインスレッドでだけ呼ぶ
  - セキュア入力がオンのままになる原因: Chromium 156 から 158 までを使うアプリは、パスワード欄にフォーカスを置いたまま
    裏に回ると解除しない (159 で修正。`--disable-features=RWHVMacHasFocusReturnsFalseForNonKeyWindow` で起きなくなるが、
    自動入力の候補が前面のウインドウに重なる問題への対策も切れる)。Playwright の `chrome-headless-shell` は、ページの
    パスワード欄にフォーカスがある間、オンにする (159 でも起きた。Google Chrome の `--headless=new` では起きなかった)。
    ほかのプロセスのセキュア入力を外から解除する API は無い
- `cargo fmt` を掛けない。既存のソースは rustfmt の整形に合わせていない (1 行は 120 文字まで) ので、掛けると関係の無い行が大きく変わる
