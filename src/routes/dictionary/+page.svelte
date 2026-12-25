<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onMount, tick } from 'svelte';
  import { IMPORT_MAX_BYTES, isSameWord, LISTED_WORDS, searchWords } from '$lib/dictionary';
  import {
    PARTS_OF_SPEECH,
    type DictionaryImport,
    type DictionaryListing,
    type DictionaryProblem,
    type UserWord
  } from '$lib/types';

  const EMPTY: UserWord = { reading: '', surface: '', pos: '名詞', comment: '' };
  /** 読めなかった行を並べる数。 */
  const LISTED_PROBLEMS = 20;

  let words = $state<UserWord[]>([]);
  let path = $state('');
  let query = $state('');
  let form = $state<UserWord>({ ...EMPTY });
  /** 編集している語の、変える前の内容。新しく登録する時は null。 */
  let original = $state<UserWord | null>(null);
  let removed = $state<UserWord | null>(null);
  let message = $state('');
  let error = $state('');
  /** 今のファイルか、取り込んだファイルの、読めずに飛ばした行。 */
  let problems = $state<DictionaryProblem[]>([]);
  let readingInput = $state<HTMLInputElement>();
  let fileInput = $state<HTMLInputElement>();
  /** 語を変える操作の返事を待っている。待つ間に始めた編集を、終わった時に消さないように、欄を止める。 */
  let busy = $state(false);

  const found = $derived(searchWords(words, query));

  async function refresh() {
    const listing = await invoke<DictionaryListing>('dictionary_list');
    words = listing.words;
    path = listing.path;
    problems = listing.problems;
  }

  /** 語を変える操作を行って、一覧を読み直す。操作がうまくいったら true。 */
  async function run(action: () => Promise<string>): Promise<boolean> {
    if (busy) return false;
    busy = true;
    error = '';
    message = '';
    removed = null;
    try {
      message = await action();
      // 変えた後で一覧だけ読めなくても、操作は済んでいる。
      await refresh().catch((cause) => (error = `${message} 一覧は読み直せませんでした: ${cause}`));
      return true;
    } catch (cause) {
      error = String(cause);
      return false;
    } finally {
      busy = false;
      await tick();
    }
  }

  function clear() {
    form = { ...EMPTY };
    original = null;
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const word = { ...form };
    const before = original;
    const done = await run(async () => {
      if (before) await invoke('dictionary_replace', { original: { ...before }, word });
      else await invoke('dictionary_add', { word });
      return before ? '変更しました。' : '登録しました。次に入力を始める時から使えます。';
    });
    if (!done) return;
    clear();
    readingInput?.focus();
  }

  function edit(word: UserWord) {
    form = { ...word };
    original = word;
    message = '';
    error = '';
    readingInput?.focus();
  }

  async function remove(word: UserWord) {
    const done = await run(async () => {
      await invoke('dictionary_remove', { word: { ...word } });
      return `「${word.surface}」を消しました。`;
    });
    if (!done) return;
    removed = word;
    if (original && isSameWord(original, word)) clear();
  }

  async function undo(word: UserWord) {
    await run(async () => {
      await invoke('dictionary_add', { word: { ...word } });
      return `「${word.surface}」を戻しました。`;
    });
  }

  async function importFile(file: File | undefined) {
    if (!file) return;
    let skipped: DictionaryProblem[] = [];
    const done = await run(async () => {
      if (file.size > IMPORT_MAX_BYTES) throw 'ファイルが大きすぎる';
      const result = await invoke<DictionaryImport>('dictionary_import', new Uint8Array(await file.arrayBuffer()));
      skipped = result.problems;
      const notes = [`${result.added} 語を取り込みました`];
      if (result.known) notes.push(`${result.known} 語はもう登録してありました`);
      if (result.treated_as_noun) notes.push(`${result.treated_as_noun} 語は品詞を名詞にしました`);
      if (skipped.length) notes.push(`${skipped.length} 行は読めずに飛ばしました`);
      return `${notes.join('。')}。`;
    });
    if (done && skipped.length) problems = skipped;
    // 同じファイルをもう 1 度選べるようにする。
    if (fileInput) fileInput.value = '';
  }

  /** 変換を確定する Enter で、登録まで進まないようにする。 */
  function keepComposing(event: KeyboardEvent) {
    if (event.key === 'Enter' && (event.isComposing || event.keyCode === 229)) event.preventDefault();
  }

  /** 開いた時の初めの状態にする。テキストパッドで選んでいた文字列があれば、表記の欄に入れる。 */
  async function open() {
    try {
      error = '';
      const surface = await invoke<string>('dictionary_surface');
      if (surface.trim()) {
        clear();
        form.surface = surface.trim().replace(/\s+/g, ' ');
      }
      await refresh();
    } catch (cause) {
      error = String(cause);
    }
    readingInput?.focus();
  }

  onMount(() => {
    const listener = listen('dictionary-open', open);
    // 開き直しの知らせを受けられるようになってから、開いた時の文字列を取り出す。
    listener.then(open, (cause) => (error = String(cause)));
    return () => {
      listener.then((stop) => stop(), () => {});
    };
  });

  const field =
    'rounded border border-gray-300 bg-white px-2 py-1 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100';
  const button =
    'rounded border border-gray-300 bg-white px-2 py-1 text-xs hover:bg-gray-100 dark:border-gray-600 dark:bg-gray-700 dark:hover:bg-gray-600';
</script>

<svelte:window onkeydown={keepComposing} />

<main
  inert={busy}
  class="flex h-screen flex-col gap-3 bg-gray-50 p-4 text-sm text-gray-900 dark:bg-gray-900 dark:text-gray-100"
  data-annotate="dictionary"
>
  <form
    class="grid grid-cols-[1fr_1fr_auto] gap-x-3 gap-y-2"
    data-annotate="dictionary-form"
    onsubmit={submit}
  >
    <label class="flex min-w-0 flex-col gap-1">
      <span class="text-xs text-gray-600 dark:text-gray-400">読み (かな)</span>
      <input data-annotate="input-dictionary-reading" class={field} bind:this={readingInput} bind:value={form.reading} />
    </label>
    <label class="flex min-w-0 flex-col gap-1">
      <span class="text-xs text-gray-600 dark:text-gray-400">表記</span>
      <input data-annotate="input-dictionary-surface" class={field} bind:value={form.surface} />
    </label>
    <label class="flex flex-col gap-1">
      <span class="text-xs text-gray-600 dark:text-gray-400">品詞</span>
      <select data-annotate="select-dictionary-pos" class={field} bind:value={form.pos}>
        {#each PARTS_OF_SPEECH as pos (pos)}
          <option value={pos}>{pos}</option>
        {/each}
      </select>
    </label>
    <label class="col-span-2 flex min-w-0 flex-col gap-1">
      <span class="text-xs text-gray-600 dark:text-gray-400">コメント (変換には使わない)</span>
      <input data-annotate="input-dictionary-comment" class={field} bind:value={form.comment} />
    </label>
    <div class="flex items-end gap-2">
      <button
        data-annotate="button-dictionary-submit"
        type="submit"
        class="rounded bg-indigo-600 px-3 py-1 text-white hover:bg-indigo-700 disabled:opacity-50"
        disabled={!form.reading.trim() || !form.surface.trim()}
      >
        {original ? '変更' : '登録'}
      </button>
      {#if original}
        <button data-annotate="button-dictionary-cancel" type="button" class={button} onclick={clear}>やめる</button>
      {/if}
    </div>
  </form>

  <div class="min-h-5 text-xs" role="status">
    {#if error}
      <span class="text-red-600 dark:text-red-400">{error}</span>
    {:else if message}
      <span>{message}</span>
      {#if removed}
        {@const word = removed}
        <button data-annotate="button-dictionary-undo" class="ml-2 underline" onclick={() => undo(word)}>元に戻す</button>
      {/if}
    {/if}
  </div>

  <div class="flex items-center gap-2">
    <input
      data-annotate="input-dictionary-search"
      class="{field} min-w-0 flex-1"
      type="search"
      placeholder="登録した語を探す"
      aria-label="登録した語を探す"
      bind:value={query}
    />
    <span class="text-xs text-gray-500 dark:text-gray-400">{found.length} 語</span>
    <button data-annotate="button-dictionary-import" class={button} onclick={() => fileInput?.click()}>取り込む…</button>
    <button
      data-annotate="button-dictionary-export"
      class={button}
      disabled={words.length === 0}
      onclick={() => run(async () => `書き出しました: ${await invoke<string>('dictionary_export')}`)}>書き出す</button
    >
    <input
      bind:this={fileInput}
      class="hidden"
      type="file"
      accept=".txt,.tsv,text/plain,text/tab-separated-values"
      onchange={(event) => importFile(event.currentTarget.files?.[0])}
    />
  </div>

  <div
    class="min-h-0 flex-1 overflow-y-auto rounded border border-gray-300 bg-white dark:border-gray-700 dark:bg-gray-800"
    data-annotate="dictionary-list"
  >
    <table class="w-full table-fixed text-left">
      <thead class="sticky top-0 bg-gray-100 text-xs text-gray-600 dark:bg-gray-700 dark:text-gray-300">
        <tr>
          <th class="px-2 py-1 font-medium">読み</th>
          <th class="px-2 py-1 font-medium">表記</th>
          <th class="w-20 px-2 py-1 font-medium">品詞</th>
          <th class="px-2 py-1 font-medium">コメント</th>
          <th class="w-28 px-2 py-1"><span class="sr-only">操作</span></th>
        </tr>
      </thead>
      <tbody>
        {#each found.slice(0, LISTED_WORDS) as word (`${word.reading}\t${word.surface}`)}
          <tr class="border-t border-gray-200 dark:border-gray-700">
            <td class="truncate px-2 py-1" title={word.reading}>{word.reading}</td>
            <td class="truncate px-2 py-1" title={word.surface}>{word.surface}</td>
            <td class="px-2 py-1 text-xs">{word.pos}</td>
            <td class="truncate px-2 py-1 text-xs text-gray-500 dark:text-gray-400" title={word.comment}>{word.comment}</td>
            <td class="px-2 py-1 text-right whitespace-nowrap">
              <button class={button} aria-label="{word.surface} を編集" onclick={() => edit(word)}>編集</button>
              <button class={button} aria-label="{word.surface} を削除" onclick={() => remove(word)}>削除</button>
            </td>
          </tr>
        {:else}
          <tr>
            <td colspan="5" class="px-2 py-6 text-center text-gray-500 dark:text-gray-400">
              {words.length ? '見つかりません' : 'まだ登録した語はありません'}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
    {#if found.length > LISTED_WORDS}
      <p class="border-t border-gray-200 px-2 py-2 text-xs text-gray-500 dark:border-gray-700 dark:text-gray-400">
        ほかに {found.length - LISTED_WORDS} 語。検索すると絞り込めます。
      </p>
    {/if}
  </div>

  {#if problems.length}
    <details class="text-xs text-amber-700 dark:text-amber-400" data-annotate="dictionary-problems">
      <summary>読めずに飛ばした行: {problems.length}</summary>
      <ul class="max-h-24 overflow-y-auto pl-4">
        {#each problems.slice(0, LISTED_PROBLEMS) as problem (problem.line)}
          <li>{problem.line} 行目: {problem.reason}</li>
        {/each}
      </ul>
    </details>
  {/if}
  <p class="truncate text-xs text-gray-500 dark:text-gray-400" title={path}>
    取り込みと書き出しは、Google 日本語入力と Mozc の辞書ツールのファイルの形です。保存先: {path}
  </p>
</main>
