<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import EmojiGrid from '$lib/EmojiGrid.svelte';
  import {
    adoptNativeEdit,
    applyOutput,
    commitPreedit,
    keyFromEvent,
    preeditSelection,
    type PadKey,
    type PadOutput,
    type PadText
  } from '$lib/pad';
  import type { View } from '$lib/types';

  interface PadResponse extends PadOutput {
    view: View;
  }

  const idle: View = {
    input_mode: 'japanese',
    mode: 'direct',
    reading: '',
    candidates: [],
    selected: null,
    recall: null,
    page: 0,
    page_count: 0,
    emoji: null,
    segments: [],
    focus: null,
    narrowing: null,
    live: []
  };

  let textarea = $state<HTMLTextAreaElement>();
  let text: PadText = { before: '', preedit: '', after: '' };
  let focus: [number, number] | null = null;
  let caret: number | null = null;
  let view = $state<View>(idle);
  let systemInputMethod = $state(false);
  let copied = $state(false);
  // 打鍵は届いた順に処理する。エンジンの応答を待つ間に次の打鍵が来ても、順序を入れ替えない。
  let queue: Promise<unknown> = Promise.resolve();
  let refreshTimer: ReturnType<typeof setTimeout> | undefined;

  const modeLabel = $derived(systemInputMethod ? 'OS' : view.input_mode === 'direct' ? 'A' : 'あ');
  const modeTitle = $derived(
    systemInputMethod
      ? 'OS の入力メソッドで入力しています。内蔵のエンジンを試す時は、入力ソースを英字にしてください。'
      : view.input_mode === 'direct'
        ? '直接入力。クリックか「かな」で日本語入力に戻します。'
        : '日本語入力。「かな」は、入力中なら文節の区切り、変換中なら文節の打ち直し、何も入力していない時に続けて 2 度押すと、かよいじメニュー。クリックか「英数」で直接入力にします。'
  );
  /** 文節を打ち直している間の、前後の文節を含む表示。 */
  const reentry = $derived(view.mode === 'composing' && view.segments.length > 0);

  function render() {
    if (!textarea) return;
    textarea.value = text.before + text.preedit + text.after;
    // 未確定文字列は選択範囲として見せる。変換中は、候補を選んでいる文節だけを選択する。
    const [start, end] = preeditSelection(text, focus, caret);
    textarea.setSelectionRange(start, end);
  }

  /** 未確定文字列が無い時は、利用者が動かしたカーソルの位置から入力を続ける。 */
  function syncFromTextarea(key: PadKey) {
    if (!textarea || text.preedit) return;
    const { value, selectionStart, selectionEnd } = textarea;
    const replacesSelection = ['char', 'space', 'enter', 'tab'].includes(key.type);
    text = {
      before: value.slice(0, selectionStart),
      preedit: '',
      after: value.slice(replacesSelection ? selectionEnd : selectionStart)
    };
  }

  /** 処理を順番待ちに入れる。エンジンの呼び出しが失敗しても、後に続く打鍵の処理は止めない。 */
  function enqueue(task: () => Promise<void>) {
    queue = queue.then(task).catch((cause) => console.error(cause));
  }

  function receive(response: PadResponse, key: PadKey | null) {
    if (textarea) {
      text = adoptNativeEdit(text, textarea.value, textarea.selectionStart, textarea.selectionEnd);
    }
    text = applyOutput(text, response, key);
    focus = response.focus;
    caret = response.caret;
    view = response.view;
    render();
  }

  function send(key: PadKey) {
    enqueue(async () => {
      syncFromTextarea(key);
      receive(await invoke<PadResponse>('pad_key', { key }), key);
    });
  }

  /**
   * 未確定文字列を表示のまま確定して、エンジンを最初の状態に戻す。
   * `reason` は、きっかけになった操作。意図しない確定の原因を調べるために記録する。
   */
  function release(reason: string) {
    enqueue(async () => {
      const reset = await invoke<{ committed: string; view: View }>('pad_reset', { reason });
      // 確定した文字列が表示と違う時 (何も打っていない文節の打ち直し) は、テキストエリアにも出す。出さないと、
      // 次の打鍵で、テキストエリアに残っている表示の側が正しい内容として取り込まれる。
      const shown = reset.committed === text.preedit;
      // 利用者がテキストエリアを直接編集していたら (貼り付けなど)、その内容を残す。こちらの内容で上書きしない。
      const edited = textarea !== undefined && textarea.value !== text.before + text.preedit + text.after;
      text = commitPreedit(text, reset.committed);
      focus = null;
      caret = null;
      view = reset.view;
      if (!shown && !edited) render();
    });
  }

  function onkeydown(event: KeyboardEvent) {
    // OS の入力メソッドが有効な間は、入力を OS に任せる。
    if (systemInputMethod || event.isComposing || event.key === 'Process') return;
    // 押し続けた「かな」は数えない。数えると、2 度押しになってかよいじメニューが出て、項目が進み続ける。
    if (event.repeat && (event.code === 'Convert' || event.code === 'Lang1')) {
      event.preventDefault();
      return;
    }
    const key = keyFromEvent(event, view.mode);
    if (!key) {
      // 修飾キーだけの打鍵では、入力を区切らない。
      if (!['Shift', 'Control', 'Alt', 'Meta', 'CapsLock'].includes(event.key)) {
        release(`key ${event.key}`);
      }
      return;
    }
    const hasSelection = textarea !== undefined && textarea.selectionStart !== textarea.selectionEnd;
    if (key.type === 'backspace' && hasSelection && !text.preedit) {
      // 選択範囲の削除は、テキストエリアに任せる。
      release('delete selection');
      return;
    }
    event.preventDefault();
    send(key);
  }

  function onkeyup() {
    // 入力ソースは、キー操作 (英数・かな、Ctrl + Space など) で切り替わる。少し待ってから調べ直す。
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(refreshInputSource, 150);
  }

  async function refreshInputSource() {
    systemInputMethod = await invoke<boolean>('pad_system_input_method');
  }

  function toggleMode() {
    if (systemInputMethod) return;
    send({ type: view.input_mode === 'direct' ? 'henkan' : 'muhenkan' });
    textarea?.focus();
  }

  async function copy() {
    await navigator.clipboard.writeText(textarea?.value ?? '');
    copied = true;
    setTimeout(() => (copied = false), 1200);
  }

  onMount(() => {
    refreshInputSource();
    // 画面を読み込み直した時に、エンジンに前の入力の状態が残らないようにする。
    release('page load');
    window.addEventListener('focus', refreshInputSource);
    textarea?.focus();
    return () => {
      window.removeEventListener('focus', refreshInputSource);
    };
  });
</script>

<main class="flex h-screen flex-col gap-2 bg-gray-50 p-3 text-sm text-gray-900 dark:bg-gray-900 dark:text-gray-100">
  <textarea
    bind:this={textarea}
    data-annotate="input-pad"
    class="min-h-0 flex-1 resize-none rounded border border-gray-300 bg-white p-3 text-base leading-7 outline-none focus:border-indigo-500 dark:border-gray-600 dark:bg-gray-800"
    spellcheck="false"
    autocomplete="off"
    autocapitalize="off"
    {onkeydown}
    {onkeyup}
    onmousedown={() => release('mouse')}
    oninput={(event) => release(`input ${event instanceof InputEvent ? event.inputType : ''}`)}
  ></textarea>

  <div class="flex min-h-7 items-center gap-3">
    <div class="flex min-w-0 flex-1 items-center">
      {#if view.mode === 'converting'}
        <ol class="flex flex-wrap items-center gap-x-3 gap-y-1">
          {#if view.narrowing !== null}
            <li class="text-xs text-gray-500 dark:text-gray-400">
              絞り込み <span class="font-medium text-gray-900 dark:text-gray-100">{view.narrowing}</span>
            </li>
          {/if}
          {#each view.candidates as candidate, index}
            <li
              class="flex items-center gap-1 rounded px-1.5 py-0.5 {index === view.selected
                ? 'bg-indigo-600 text-white'
                : ''}"
            >
              <span class="text-xs opacity-60">{index + 1}</span>
              <span>{candidate}</span>
            </li>
          {/each}
          <li class="text-xs text-gray-500 dark:text-gray-400">{view.page + 1}/{Math.max(view.page_count, 1)}</li>
          <li class="text-xs text-gray-500 dark:text-gray-400">
            {view.narrowing !== null ? 'Enter 選択 / Esc 戻る' : '/ 絞り込み'}
          </li>
        </ol>
      {:else if view.mode === 'emoji'}
        <EmojiGrid {view} />
      {:else if view.mode === 'menu'}
        <ol data-annotate="panel-kayoiji-menu" class="flex flex-wrap items-center gap-x-3 gap-y-1">
          {#each view.candidates as candidate, index}
            <li
              class="flex items-center gap-1 rounded px-1.5 py-0.5 {index === view.selected
                ? 'bg-indigo-600 text-white'
                : ''}"
            >
              <span class="text-xs opacity-60">{index + 1}</span>
              <span>{candidate}</span>
              {#if index === view.recall}
                <span data-annotate="panel-kayoiji-menu-recall" class="text-xs opacity-60">かなに戻す</span>
              {/if}
            </li>
          {:else}
            <li class="text-gray-500 dark:text-gray-400">取り消した入力も、確定した入力もありません</li>
          {/each}
          <li class="text-xs text-gray-500 dark:text-gray-400">
            {#if view.candidates.length === 0}
              Esc 閉じる
            {:else if view.selected === view.recall}
              Enter かなに戻す  Esc 閉じる
            {:else}
              Enter 確定  Esc 閉じる
            {/if}
          </li>
        </ol>
      {:else if reentry}
        <ol data-annotate="panel-clause-reentry" class="flex flex-wrap items-center gap-x-1 gap-y-1">
          {#each view.segments as segment, index}
            <li class="rounded px-1.5 py-0.5 {index === view.focus ? 'bg-indigo-600 text-white' : ''}">
              <!-- 打ち直す文節のかなを全部消しても、どの文節かが見えるようにする。 -->
              {segment || '\u00a0'}
            </li>
          {/each}
          <li class="ml-2 text-xs text-gray-500 dark:text-gray-400">Space 変換し直す / Esc 戻る</li>
        </ol>
      {:else if view.mode === 'composing' && view.live.length > 0}
        <ol data-annotate="panel-live-conversion" class="flex flex-wrap items-center gap-y-1">
          {#each view.live as clause, index}
            <li class="px-1.5 {index > 0 ? 'border-l border-gray-300 dark:border-gray-600' : ''}">{clause}</li>
          {/each}
        </ol>
      {:else}
        <p class="text-xs text-gray-500 dark:text-gray-400">{modeTitle}</p>
      {/if}
    </div>
    <button
      data-annotate="button-mode"
      class="flex h-7 min-w-9 shrink-0 items-center justify-center rounded border border-gray-300 px-2 text-xs font-medium hover:bg-gray-100 dark:border-gray-600 dark:hover:bg-gray-800"
      title={modeTitle}
      onclick={toggleMode}
    >
      {modeLabel}
    </button>
    <button
      data-annotate="button-copy"
      class="flex h-7 shrink-0 items-center rounded border border-gray-300 px-2 text-xs hover:bg-gray-100 dark:border-gray-600 dark:hover:bg-gray-800"
      onclick={copy}
    >
      {copied ? 'コピーしました' : 'コピー'}
    </button>
  </div>
</main>
