<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { getCurrentWebview } from '@tauri-apps/api/webview';
  import { onMount, tick } from 'svelte';
  import { defaultKeymap, history, historyKeymap, indentWithTab, isolateHistory } from '@codemirror/commands';
  import { markdown } from '@codemirror/lang-markdown';
  import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
  import { highlightSelectionMatches, searchKeymap } from '@codemirror/search';
  import { EditorState, type Extension } from '@codemirror/state';
  import { EditorView, drawSelection, highlightActiveLine, keymap, placeholder } from '@codemirror/view';
  import { tags } from '@lezer/highlight';
  import { Chat, DEFAULT_MODELS, isProvider, type ModelProvider } from '$lib/chat/chat.svelte';
  import ChatPane from '$lib/chat/ChatPane.svelte';
  import type { InsertMode } from '$lib/chat/insert';
  import { droppedPathsText, dropTarget, isOnChat } from '$lib/drop';
  import { formatJst } from '$lib/time';
  import type { TextpadEntry, TextpadSession } from '$lib/types';

  /** 書き換えてから控えを書くまでの時間。 */
  const BACKUP_DELAY_MS = 500;
  /** 選んだ AI を覚えておく、localStorage のキー。 */
  const PROVIDER_KEY = 'kayoiji.textpad.chat.provider';
  /** AI ごとに選んだモデルを覚えておく、localStorage のキーの先頭。 */
  const MODEL_KEY = 'kayoiji.textpad.chat.model.';
  /** 「ふだんの設定を使う」を覚えておく、localStorage のキー。 */
  const INHERIT_KEY = 'kayoiji.textpad.chat.inherit';

  // 色は、下の <style> の変数で明るい時と暗い時を分ける。CodeMirror の既定の色は、明るい背景向けしか無い。
  const markdownStyle = HighlightStyle.define([
    { tag: tags.processingInstruction, color: 'var(--textpad-mark)' },
    { tag: [tags.escape, tags.character, tags.contentSeparator], color: 'var(--textpad-mark)' },
    {
      tag: [tags.heading1, tags.heading2, tags.heading3, tags.heading4, tags.heading5, tags.heading6],
      color: 'var(--textpad-heading)',
      fontWeight: '700'
    },
    { tag: tags.heading1, fontSize: '1.25em' },
    { tag: tags.heading2, fontSize: '1.15em' },
    { tag: tags.emphasis, fontStyle: 'italic' },
    { tag: tags.strong, fontWeight: '700' },
    { tag: tags.strikethrough, textDecoration: 'line-through' },
    { tag: tags.link, color: 'var(--textpad-link)' },
    { tag: tags.url, color: 'var(--textpad-link)', textDecoration: 'underline' },
    { tag: tags.monospace, color: 'var(--textpad-code)' },
    { tag: tags.quote, color: 'var(--textpad-quote)' },
    { tag: [tags.labelName, tags.string], color: 'var(--textpad-label)' },
    { tag: tags.comment, color: 'var(--textpad-quote)' }
  ]);

  let host = $state<HTMLElement>();
  let view: EditorView | undefined;
  // 開くたびに、この拡張で状態を作り直す。取り消しの履歴を引き継ぐと、Cmd+Z で前の文章が戻る。
  let extensions: Extension[] = [];
  let sessionId = '';
  let request = 0;
  let backupTimer: ReturnType<typeof setTimeout> | undefined;
  let entries = $state<TextpadEntry[]>([]);
  let showHistory = $state(false);
  let error = $state('');
  let copied = $state(false);

  // AI の出力のイベントを受け取れるようになってから、チャットを初期化する。
  // 受け取れなかった時は、初期化を失敗させる (待ち続けると、チャットが「起動中」のまま戻らない)。
  let markSubscribed!: () => void;
  let failSubscribed!: (cause: unknown) => void;
  const subscribed = new Promise<void>((resolve, reject) => {
    markSubscribed = resolve;
    failSubscribed = reject;
  });

  const chat = new Chat({
    reset: async () => {
      await subscribed;
      return invoke('agent_reset');
    },
    start: (id, generation, agent, instructions, model, inherit) =>
      invoke('agent_start', { id, generation, agent, instructions, model, inherit }),
    respond: (id, generation, conversation, prompt, instructions) =>
      invoke('agent_respond', { id, generation, conversation, prompt, instructions }),
    write: (id, line) => invoke('agent_write', { id, line }),
    stop: (id, generation) => invoke('agent_stop', { id, generation })
  });
  let chatOpen = $state(false);
  // 初めて開くまでは、チャットの要素を作らない。開いた後は、閉じても会話と書きかけを残す。
  let chatUsed = $state(false);
  let chatPane = $state<ReturnType<typeof ChatPane>>();

  function text(): string {
    return view?.state.doc.toString() ?? '';
  }

  function setText(next: string) {
    if (!view) return;
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: next },
      selection: { anchor: next.length }
    });
  }

  async function backup() {
    clearTimeout(backupTimer);
    backupTimer = undefined;
    if (!sessionId) return;
    try {
      await invoke('textpad_backup', { id: sessionId, text: text() });
      error = '';
    } catch (cause) {
      error = `控えを保存できませんでした: ${cause}`;
    }
  }

  function scheduleBackup() {
    clearTimeout(backupTimer);
    backupTimer = setTimeout(backup, BACKUP_DELAY_MS);
  }

  let opening = 0;

  /** 開き直した時は、前の内容の控えを書いてから、新しい内容にする。 */
  async function open() {
    const turn = ++opening;
    if (backupTimer !== undefined) await backup();
    const session = await invoke<TextpadSession>('textpad_session');
    // 待っている間に次の開く指示が来たら、後の呼び出しに任せる。両方が内容を作り直すと、入力メソッドが
    // 出し直した未確定文字列を、遅れた側が消す。
    if (turn !== opening) return;
    sessionId = session.id;
    request = session.request;
    showHistory = false;
    // 開くたびに、チャットは閉じた状態から始める。ウインドウの大きさは、Rust の側が戻している。会話は残す。
    chatOpen = false;
    view?.setState(
      EditorState.create({ doc: session.seed, selection: { anchor: session.seed.length }, extensions })
    );
    if (session.seed) scheduleBackup();
    view?.focus();
    // エディターの内容を作り終えたことを知らせる。補助アプリはウインドウを表示し、入力メソッドは、開く時に
    // 取り出した未確定文字列をエディターに出し直す。先に表示したり出したりすると、上の作り直しで消える。
    await invoke('textpad_ready', { request: session.request }).catch((cause) => (error = String(cause)));
    // ウインドウは、上の知らせで表示される。隠れている間に置いたフォーカスが、表示した後も効くとは限らない。
    view?.focus();
  }

  let finishingRequest: number | null = null;

  async function finish(send: boolean) {
    // 閉じる処理の途中の 2 度目 (送った直後の Esc など) は受け付けない。補助アプリも同じ番号の 2 度目を捨てる。
    if (finishingRequest === request) return;
    // 待っている間に開き直されたら、開き直した内容を消さない。送信は補助アプリが番号で捨てる。
    const finishing = request;
    const content = text();
    if (send && !content) return;
    finishingRequest = finishing;
    // 流し込んだ文章も、閉じた文章も、控えには残しておく。
    await backup();
    try {
      await invoke('textpad_finish', { request: finishing, text: send ? content : null });
    } catch (cause) {
      error = String(cause);
      finishingRequest = null;
      return;
    }
    if (request !== finishing) return;
    setText('');
    sessionId = '';
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(text());
    } catch (cause) {
      error = `コピーできませんでした: ${cause}`;
      return;
    }
    copied = true;
    setTimeout(() => (copied = false), 1200);
    view?.focus();
  }

  /** チャットを開閉する。開閉に合わせて、Rust の側がウインドウの幅を変える。 */
  async function setChat(open: boolean) {
    if (open === chatOpen) return;
    // 待っている間に開き直されたら、前に開いた時の操作なので捨てる (Rust の側も、番号が違う要求を捨てる)。
    const opened = request;
    try {
      await invoke('textpad_chat', { request: opened, open });
    } catch (cause) {
      error = String(cause);
      return;
    }
    if (request !== opened) return;
    chatOpen = open;
    if (!open) {
      view?.focus();
      return;
    }
    chatUsed = true;
    chat.open();
    // 初めて開いた時は、要素ができてからフォーカスを移す。
    await tick();
    chatPane?.focus();
  }

  /** Cmd+L。閉じていれば開き、開いていればチャットの入力欄へ移る。 */
  function enterChat() {
    if (chatOpen) chatPane?.focus();
    else setChat(true);
  }

  function selectProvider(provider: string) {
    if (!isProvider(provider)) return;
    localStorage.setItem(PROVIDER_KEY, provider);
    chat.setProvider(provider);
  }

  function selectModel(model: string) {
    if (chat.provider === 'fm') return;
    localStorage.setItem(MODEL_KEY + chat.provider, model.trim());
    chat.setModel(model);
  }

  function selectInherit(inherit: boolean) {
    localStorage.setItem(INHERIT_KEY, inherit ? '1' : '0');
    chat.setInherit(inherit);
  }

  function editorContext(): { text: string; selection: string } {
    const state = view?.state;
    if (!state) return { text: '', selection: '' };
    const { from, to } = state.selection.main;
    return { text: state.doc.toString(), selection: state.sliceDoc(from, to) };
  }

  /** チャットの答えをエディターに入れる。Cmd+Z で戻せる。 */
  function insertFromChat(content: string, mode: InsertMode) {
    if (!view) return;
    if (mode === 'replace') setText(content);
    else view.dispatch(view.state.replaceSelection(content));
    showHistory = false;
    view.focus();
  }

  /**
   * ドロップされたファイルのパスを入れる。文章の上に落とせばその位置に、それ以外 (足元、履歴の上、文章の下の余白) なら
   * キャレットの位置に入れる。選択範囲は置き換えない。チャットの上に落とした時は、チャットが添付にするので何もしない。
   * ファイルのフルパスは HTML の drop イベントでは取れないので、Tauri のドラッグアンドドロップのイベントを使う。
   */
  function insertDroppedFiles(paths: string[], position: { x: number; y: number }) {
    if (!view || paths.length === 0) return;
    const target = dropTarget(position);
    if (isOnChat(target)) return;
    // posAtCoords は、文章の外の座標でも近い位置を返す。文章の要素の上に落ちた時だけ使う。
    const onText = !showHistory && target !== null && view.contentDOM.contains(target);
    const at = (onText ? view.posAtCoords(position) : null) ?? view.state.selection.main.head;
    const changes = view.state.changes({ from: at, insert: droppedPathsText(paths) });
    view.dispatch({
      changes,
      // 改行は CodeMirror が正規化するので、入れた後の位置は変更から求める。
      selection: { anchor: changes.mapPos(at, 1) },
      // 直前の入力とまとめると、Cmd+Z で打った文字まで消える。
      annotations: isolateHistory.of('full'),
      userEvent: 'input.drop'
    });
    showHistory = false;
    view.focus();
  }

  async function openLink(url: string) {
    try {
      await invoke('open_link', { url });
    } catch (cause) {
      error = String(cause);
    }
  }

  /** 選んでいる文字列を表記の欄に入れて、単語登録のウインドウを開く。 */
  async function registerWord() {
    try {
      await invoke('dictionary_open', { surface: editorContext().selection });
    } catch (cause) {
      error = String(cause);
    }
  }

  async function toggleHistory() {
    showHistory = !showHistory;
    if (!showHistory) return;
    try {
      entries = await invoke<TextpadEntry[]>('textpad_history');
    } catch (cause) {
      error = String(cause);
    }
  }

  async function restore(entry: TextpadEntry) {
    try {
      setText(await invoke<string>('textpad_load', { id: entry.id }));
    } catch (cause) {
      error = String(cause);
      return;
    }
    showHistory = false;
    view?.focus();
  }

  onMount(() => {
    const theme = EditorView.theme({
      '&': { height: '100%', backgroundColor: 'transparent', color: 'inherit' },
      // 文字の幅を前後の文字に左右させない。一致した文字を囲む span で字詰め (カーニング、約物の詰め、
      // 和欧間の空き) が切れると、その後ろの文字が動いて見える。
      '.cm-scroller': {
        fontFamily: "'Textpad Half Width', 'Hiragino Sans', monospace",
        fontSize: '14px',
        lineHeight: '1.7',
        fontKerning: 'none',
        fontVariantLigatures: 'none',
        textSpacingTrim: 'space-all',
        textAutospace: 'no-autospace',
        // WebKit は空白の幅を hwid を効かせずに 0.333em で取る。半角の 0.5em に足りない分。
        wordSpacing: '0.167em'
      },
      '.cm-content': { caretColor: 'var(--textpad-caret)', padding: '12px 0' },
      // drawSelection はキャレットを自分で描くので、caretColor ではなくこちらの色が効く。
      '.cm-cursor, .cm-dropCursor': { borderLeft: '2px solid var(--textpad-caret)' },
      '.cm-placeholder': { color: 'var(--textpad-quote)' },
      '.cm-selectionMatch': { backgroundColor: 'var(--textpad-match)' },
      '.cm-line': { padding: '0 16px' },
      '&.cm-focused': { outline: 'none' },
      '.cm-activeLine': { backgroundColor: 'var(--textpad-active-line)' },
      '.cm-selectionBackground, &.cm-focused .cm-selectionBackground': {
        backgroundColor: 'var(--textpad-selection) !important'
      }
    });
    extensions = [
      history(),
      drawSelection(),
      highlightActiveLine(),
      highlightSelectionMatches(),
      EditorView.lineWrapping,
      markdown(),
      syntaxHighlighting(markdownStyle),
      placeholder('ここに文章を書いて、Cmd+Enter で入力先に送ります'),
      theme,
      keymap.of([
        { key: 'Mod-Enter', run: () => (finish(true), true) },
        { key: 'Mod-l', run: () => (enterChat(), true) },
        ...searchKeymap,
        // 検索パネルが開いていれば、先に検索パネルの Esc が閉じる。
        { key: 'Escape', run: () => (finish(false), true) },
        ...historyKeymap,
        indentWithTab,
        ...defaultKeymap
      ]),
      EditorView.updateListener.of((update) => {
        if (update.docChanged) scheduleBackup();
      })
    ];
    view = new EditorView({ parent: host, state: EditorState.create({ extensions }) });
    open();
    const saved = localStorage.getItem(PROVIDER_KEY);
    if (isProvider(saved)) chat.provider = saved;
    for (const provider of Object.keys(DEFAULT_MODELS) as ModelProvider[]) {
      // 空の文字列も「CLI の既定のモデル」という選択なので、覚えた値として使う。
      const model = localStorage.getItem(MODEL_KEY + provider);
      if (model !== null) chat.models[provider] = model;
    }
    chat.inherit = localStorage.getItem(INHERIT_KEY) === '1';
    const listeners = [
      listen('textpad-open', open),
      listen<{ id: number; line: string }>('agent_event', ({ payload }) => chat.line(payload.id, payload.line)),
      listen<{ id: number; text: string }>('agent_chunk', ({ payload }) => chat.chunk(payload.id, payload.text)),
      listen<{ id: number; line: string }>('agent_stderr', ({ payload }) => chat.stderr(payload.id, payload.line)),
      listen<{ id: number; code: number | null }>('agent_exit', ({ payload }) => chat.exit(payload.id, payload.code))
    ];
    const dragDrop = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type === 'drop') insertDroppedFiles(payload.paths, payload.position);
    });
    dragDrop.catch((cause) => (error = String(cause)));
    Promise.all(listeners)
      .then(markSubscribed, failSubscribed)
      .then(() => chat.init())
      .catch((cause) => (error = String(cause)));
    return () => {
      for (const listener of listeners) listener.then((stop) => stop());
      dragDrop.then((stop) => stop(), () => {});
      view?.destroy();
    };
  });
</script>

<main
  class="flex h-screen flex-col bg-white text-base text-gray-900 dark:bg-gray-900 dark:text-gray-100"
  data-annotate="textpad"
>
  <!-- OS のタイトルバーは隠してあり (textpad/src-tauri の title_bar_style)、ここで描く。左端は信号機のボタンが重なる。
       高さは Rust の traffic_light_position と合わせる。ドラッグで動かせるのは data-tauri-drag-region を付けた要素の上だけ -->
  <header
    data-tauri-drag-region
    class="flex h-7.5 shrink-0 items-center gap-2 border-b border-neutral-300 bg-neutral-100 pr-3 pl-[80px] text-xs text-neutral-800 select-none dark:border-neutral-700 dark:bg-neutral-800 dark:text-neutral-200"
  >
    <span class="pointer-events-none font-medium">Kayoiji テキストパッド</span>
    <span data-tauri-drag-region class="h-full flex-1"></span>
    <button
      data-annotate="button-textpad-chat"
      class="rounded border border-neutral-300 bg-neutral-50 px-2 py-0.5 hover:bg-white dark:border-neutral-600 dark:bg-neutral-700 dark:hover:bg-neutral-600"
      aria-pressed={chatOpen}
      onclick={() => setChat(!chatOpen)}
    >
      {chatOpen ? 'チャットを閉じる' : 'チャット'}
    </button>
    <button
      data-annotate="button-textpad-dictionary"
      class="rounded border border-neutral-300 bg-neutral-50 px-2 py-0.5 hover:bg-white dark:border-neutral-600 dark:bg-neutral-700 dark:hover:bg-neutral-600"
      title="選んでいる文字列を、表記の欄に入れて開く"
      onclick={registerWord}
    >
      単語登録
    </button>
    <button
      data-annotate="button-textpad-history"
      class="rounded border border-neutral-300 bg-neutral-50 px-2 py-0.5 hover:bg-white dark:border-neutral-600 dark:bg-neutral-700 dark:hover:bg-neutral-600"
      onclick={toggleHistory}
    >
      {showHistory ? 'エディターに戻る' : '履歴'}
    </button>
  </header>
  <div class="flex min-h-0 flex-1">
    <div class="relative min-h-0 min-w-0 flex-1">
      <div bind:this={host} class="h-full" data-annotate="textpad-editor"></div>
      {#if showHistory}
        <section
          class="absolute inset-0 overflow-y-auto bg-white p-3 text-sm dark:bg-gray-900"
          data-annotate="textpad-history"
        >
          {#each entries as entry (entry.id)}
            <button
              class="flex w-full items-baseline gap-3 rounded px-2 py-1.5 text-left hover:bg-gray-100 dark:hover:bg-gray-800"
              onclick={() => restore(entry)}
            >
              <span class="shrink-0 text-xs text-gray-500 dark:text-gray-400"
                >{formatJst(Math.floor(entry.modified_ms / 1000))}</span
              >
              <span class="truncate">{entry.preview}</span>
            </button>
          {:else}
            <p class="text-gray-500 dark:text-gray-400">控えはまだありません</p>
          {/each}
        </section>
      {/if}
    </div>
    {#if chatUsed}
      <ChatPane
        bind:this={chatPane}
        {chat}
        visible={chatOpen}
        editor={editorContext}
        onInsert={insertFromChat}
        onOpenLink={openLink}
        onProvider={selectProvider}
        onModel={selectModel}
        onInherit={selectInherit}
        onClose={() => setChat(false)}
        onLeave={() => view?.focus()}
      />
    {/if}
  </div>
  <footer
    class="flex items-center gap-4 border-t border-neutral-300 bg-neutral-100 px-4 py-2 text-xs text-neutral-700 dark:border-neutral-700 dark:bg-neutral-800 dark:text-neutral-300"
  >
    <span>Cmd+Enter 送信</span>
    <span>Esc 閉じる</span>
    <span>Cmd+L チャット</span>
    {#if error}
      <span class="truncate text-red-600 dark:text-red-400">{error}</span>
    {/if}
    <span class="flex-1"></span>
    <button
      data-annotate="button-textpad-copy"
      class="rounded border border-neutral-300 bg-neutral-50 px-2 py-0.5 hover:bg-white dark:border-neutral-600 dark:bg-neutral-700 dark:hover:bg-neutral-600"
      onclick={copy}
    >
      {copied ? 'コピーしました' : 'コピー'}
    </button>
    <button
      data-annotate="button-textpad-send"
      class="rounded bg-indigo-600 px-3 py-0.5 text-white hover:bg-indigo-700"
      onclick={() => finish(true)}
    >
      送信
    </button>
  </footer>
</main>

<style>
  /* 英数字を、ヒラギノの半角の字形 (hwid) で全角のちょうど半分の幅にする。hwid はかなや約物も半角にするので、
     英数字の範囲だけに効かせ、ほかの文字はそのままのヒラギノ (全角) で描く */
  @font-face {
    font-family: 'Textpad Half Width';
    src: local('HiraginoSans-W3');
    unicode-range: U+0020-007E, U+00A0;
    font-feature-settings: 'hwid';
    font-weight: 400;
  }

  @font-face {
    font-family: 'Textpad Half Width';
    src: local('HiraginoSans-W6');
    unicode-range: U+0020-007E, U+00A0;
    font-feature-settings: 'hwid';
    font-weight: 700;
  }

  main {
    --textpad-caret: #111827;
    --textpad-mark: #6366f1;
    --textpad-heading: #3730a3;
    --textpad-link: #0369a1;
    --textpad-code: #be123c;
    --textpad-quote: #6b7280;
    --textpad-label: #a16207;
    --textpad-selection: rgb(99 102 241 / 0.25);
    --textpad-match: rgb(250 204 21 / 0.3);
    --textpad-active-line: rgb(0 0 0 / 0.04);
  }

  @media (prefers-color-scheme: dark) {
    main {
      --textpad-caret: #f9fafb;
      --textpad-mark: #a5b4fc;
      --textpad-heading: #c7d2fe;
      --textpad-link: #7dd3fc;
      --textpad-code: #fda4af;
      --textpad-quote: #9ca3af;
      --textpad-label: #fcd34d;
      --textpad-selection: rgb(129 140 248 / 0.4);
      --textpad-match: rgb(250 204 21 / 0.2);
      --textpad-active-line: rgb(255 255 255 / 0.06);
    }
  }
</style>
