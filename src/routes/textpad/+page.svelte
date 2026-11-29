<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onMount } from 'svelte';
  import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
  import { markdown } from '@codemirror/lang-markdown';
  import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
  import { highlightSelectionMatches, searchKeymap } from '@codemirror/search';
  import { EditorState, type Extension } from '@codemirror/state';
  import { EditorView, drawSelection, highlightActiveLine, keymap, placeholder } from '@codemirror/view';
  import { tags } from '@lezer/highlight';
  import { formatJst } from '$lib/time';
  import type { TextpadEntry, TextpadSession } from '$lib/types';

  /** 書き換えてから控えを書くまでの時間。 */
  const BACKUP_DELAY_MS = 500;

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
    { tag: tags.monospace, color: 'var(--textpad-code)', fontFamily: 'ui-monospace, monospace' },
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

  /** 開き直した時は、前の内容の控えを書いてから、新しい内容にする。 */
  async function open() {
    if (backupTimer !== undefined) await backup();
    const session = await invoke<TextpadSession>('textpad_session');
    sessionId = session.id;
    request = session.request;
    showHistory = false;
    view?.setState(
      EditorState.create({ doc: session.seed, selection: { anchor: session.seed.length }, extensions })
    );
    if (session.seed) scheduleBackup();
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
      '.cm-content': { fontFamily: 'inherit', caretColor: 'var(--textpad-caret)', padding: '12px 0' },
      // drawSelection はキャレットを自分で描くので、caretColor ではなくこちらの色が効く。
      '.cm-cursor, .cm-dropCursor': { borderLeft: '2px solid var(--textpad-caret)' },
      '.cm-placeholder': { color: 'var(--textpad-quote)' },
      '.cm-selectionMatch': { backgroundColor: 'var(--textpad-match)' },
      '.cm-line': { padding: '0 16px' },
      '.cm-scroller': { lineHeight: '1.7' },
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
    const unlisten = listen('textpad-open', open);
    return () => {
      unlisten.then((stop) => stop());
      view?.destroy();
    };
  });
</script>

<main
  class="flex h-screen flex-col bg-white text-base text-gray-900 dark:bg-gray-900 dark:text-gray-100"
  data-annotate="textpad"
>
  <div class="relative min-h-0 flex-1">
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
  <footer
    class="flex items-center gap-4 border-t border-gray-200 px-4 py-2 text-xs text-gray-500 dark:border-gray-700 dark:text-gray-400"
  >
    <span>Cmd+Enter 送信</span>
    <span>Esc 閉じる</span>
    {#if error}
      <span class="truncate text-red-600 dark:text-red-400">{error}</span>
    {/if}
    <span class="flex-1"></span>
    <button
      data-annotate="button-textpad-history"
      class="rounded border border-gray-300 px-2 py-0.5 hover:bg-gray-100 dark:border-gray-600 dark:hover:bg-gray-800"
      onclick={toggleHistory}
    >
      {showHistory ? 'エディターに戻る' : '履歴'}
    </button>
    <button
      data-annotate="button-textpad-copy"
      class="rounded border border-gray-300 px-2 py-0.5 hover:bg-gray-100 dark:border-gray-600 dark:hover:bg-gray-800"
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
