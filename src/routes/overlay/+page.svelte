<script lang="ts">
  import KeyHint from '$lib/KeyHint.svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onMount, tick } from 'svelte';
  import EmojiGrid from '$lib/EmojiGrid.svelte';
  import { shortcutLabel } from '$lib/shortcut';
  import type { AppStatus, View } from '$lib/types';

  /** Rust 側の `overlay::Shown` と同じ形。`clickable` は、文節をクリックで打ち直せるかどうか。 */
  type Shown = View & { clickable: boolean };

  let view = $state<Shown>({
    input_mode: 'japanese',
    mode: 'direct',
    reading: '',
    candidates: [],
    selected: null,
    learned: [],
    recall: null,
    page: 0,
    page_count: 0,
    emoji: null,
    segments: [],
    focus: null,
    narrowing: null,
    live: [],
    commits_live: false,
    retyping: false,
    composition: 0,
    clickable: false
  });
  let panel = $state<HTMLElement>();

  // 表示を更新してから大きさを測り、ウインドウを内容に合わせてもらう。
  // ウインドウは、この報告を受けた時点で表示される。
  async function fit() {
    await tick();
    if (!panel) return;
    const rect = panel.getBoundingClientRect();
    await invoke('overlay_resize', {
      width: Math.ceil(rect.width),
      height: Math.ceil(rect.height)
    });
  }

  let textpadKey = $state('');
  // 変換中に出す、字種を変えるキーの案内。使わない設定のキーは出さない。
  let conversionKeys = $state<string[]>([]);
  let composingConversionKeys = $state<{ key: string; label: string }[]>([]);

  // 設定は変わることがあるので、入力を始めるたびに読み直す。
  async function loadKeys() {
    try {
      const status = await invoke<AppStatus>('app_status');
      textpadKey = shortcutLabel(status.settings.textpad_shortcut);
      const { katakana_shortcut, hiragana_shortcut, symbols_shortcut } = status.settings;
      conversionKeys = [
        [katakana_shortcut, 'カナ'],
        [hiragana_shortcut, 'かな'],
        [symbols_shortcut, '記号']
      ]
        .filter(([shortcut]) => shortcut !== '')
        .map(([shortcut, label]) => `${shortcutLabel(shortcut)} ${label}`);
      composingConversionKeys = [
        [hiragana_shortcut, 'ひらがな'],
        [katakana_shortcut, 'カタカナ'],
        [symbols_shortcut, '漢字以外']
      ]
        .filter(([shortcut]) => shortcut !== '')
        .map(([shortcut, label]) => {
          const key = [...new Set(shortcutLabel(shortcut).split('+'))]
            .join('+')
            .replace(/\+[A-Z]$/, (letter) => letter.toLowerCase());
          return { key, label };
        });
    } catch {
      textpadKey = '';
      conversionKeys = [];
      composingConversionKeys = [];
    }
    // 案内が増えて大きさが変わるので、表示中なら測り直す。
    if (view.mode === 'composing' || (view.mode === 'converting' && view.narrowing === null)) await fit();
  }

  // 押した時に送る。離すまで待つと、その間に内容が変わって、押した時とは違う文節を指すことがある。
  // クリックが届くまでに打鍵があると、番号は別の文節を指す。出ていた入力の番号と内容も送って、違っていれば何もしない。
  function retype(index: number) {
    invoke('overlay_retype_clause', { index, composition: view.composition, live: view.live }).catch(console.error);
  }

  function show(next: Shown) {
    if (next.mode === 'composing' && view.mode !== 'composing') loadKeys();
    view = next;
    // 隠した後に届く空の内容では、大きさを報告しない。次の打鍵で表示が求められた後に報告が届くと、
    // 案内だけのウインドウが一瞬出る。
    if (next.mode === 'direct') return;
    return fit();
  }

  onMount(() => {
    const unlisten = listen<Shown>('view', (event) => show(event.payload));
    invoke<Shown>('current_view').then(show);
    return () => {
      unlisten.then((stop) => stop());
    };
  });
</script>

<div
  bind:this={panel}
  class="flex w-max flex-col bg-white text-sm whitespace-nowrap text-gray-900 select-none dark:bg-gray-800 dark:text-gray-100"
>
  {#if view.mode === 'converting'}
    {#if view.segments.length > 1}
      <!-- 入力先によっては、候補を選んでいる文節が未確定文字列の中で見分けられないので、ここでも示す。 -->
      <div class="flex items-center border-b border-gray-200 px-2 py-1 dark:border-gray-700">
        {#each view.segments as segment, index}
          <span
            class="rounded px-0.5 {index === view.focus
              ? 'bg-amber-200 font-medium text-gray-900 underline decoration-2 underline-offset-4 dark:bg-amber-400'
              : 'text-gray-500 dark:text-gray-400'}">{segment}</span
          >
        {/each}
      </div>
    {/if}
    {#if view.narrowing !== null}
      <div class="flex items-center gap-2 border-b border-gray-200 px-3 py-1 text-xs dark:border-gray-700">
        <span class="text-gray-500 dark:text-gray-400">絞り込み</span>
        <span class="min-w-8 border-b border-indigo-600 font-medium">{view.narrowing}</span>
      </div>
    {/if}
    <ol class="flex flex-col py-1">
      {#each view.candidates as candidate, index}
        <li
          class="flex items-center gap-2 px-3 py-0.5 {index === view.selected
            ? 'bg-indigo-600 text-white'
            : ''}"
        >
          <span class="w-3 text-xs opacity-60">{index + 1}</span>
          <span>{candidate}</span>
          {#if view.learned[index]}
            <span data-annotate="learned-candidate" class="text-xs opacity-60" title="覚えている候補">•</span>
          {/if}
        </li>
      {:else}
        <li class="px-3 py-0.5 text-xs text-gray-500 dark:text-gray-400">見つかりません</li>
      {/each}
    </ol>
    <div
      class="flex items-center justify-between gap-4 border-t border-gray-200 px-3 py-1 text-xs text-gray-500 dark:border-gray-700 dark:text-gray-400"
    >
      <span>{view.reading}</span>
      <span class="flex items-center gap-2">
        {#if view.narrowing !== null}
          <KeyHint key="Enter" label="選択" />
          <KeyHint key="Esc" label="戻る" />
        {:else}
          <KeyHint key="/" label="絞り込み" />
          <KeyHint key="かな" label="打ち直す" />
          {#if view.selected !== null && view.learned[view.selected]}
            <KeyHint key="Ctrl+Delete" label="忘れる" />
          {/if}
        {/if}
      </span>
      {#if view.narrowing === null && conversionKeys.length > 0}
        <span data-annotate="conversion-keys">{conversionKeys.join('  ')}</span>
      {/if}
      <span>{view.page + 1}/{Math.max(view.page_count, 1)}</span>
    </div>
  {:else if view.mode === 'menu'}
    <div class="border-b border-gray-200 px-3 py-1 text-xs text-gray-500 dark:border-gray-700 dark:text-gray-400">
      かよいじメニュー
    </div>
    <ol data-annotate="kayoiji-menu-items" class="flex flex-col py-1">
      {#each view.candidates as candidate, index}
        <li
          class="flex items-center gap-2 px-3 py-0.5 {index === view.selected
            ? 'bg-indigo-600 text-white'
            : ''}"
        >
          <span class="w-3 text-xs opacity-60">{index + 1}</span>
          <span>{candidate}</span>
          {#if index === view.recall}
            <span data-annotate="kayoiji-menu-recall" class="ml-auto pl-2 text-xs opacity-60">かなに戻す</span>
          {/if}
        </li>
      {:else}
        <li class="px-3 py-0.5 text-xs text-gray-500 dark:text-gray-400">
          取り消した入力も、確定した入力もありません
        </li>
      {/each}
    </ol>
    <div
      class="flex items-center gap-2 border-t border-gray-200 px-3 py-1 text-xs text-gray-500 dark:border-gray-700 dark:text-gray-400"
    >
      {#if view.candidates.length > 0}
        <KeyHint key="Enter" label={view.selected === view.recall ? 'かなに戻す' : '確定'} />
      {/if}
      <KeyHint key="Esc" label="閉じる" />
    </div>
  {:else if view.mode === 'emoji'}
    <EmojiGrid {view} />
  {:else if view.mode === 'composing'}
    {#if view.segments.length > 0}
      <!-- 変換中の文節を打ち直している。前後の文節と、打っているかなを示す。 -->
      <div class="flex items-center border-b border-gray-200 px-2 py-1 dark:border-gray-700">
        {#each view.segments as segment, index}
          <span
            class="rounded px-0.5 {index === view.focus
              ? 'min-w-3 bg-amber-200 font-medium text-gray-900 underline decoration-2 underline-offset-4 dark:bg-amber-400'
              : 'text-gray-500 dark:text-gray-400'}">{segment}</span
          >
        {/each}
      </div>
      <div class="flex items-center gap-2 px-2 py-1 text-xs text-gray-500 dark:text-gray-400">
        {#if view.retyping}
          <KeyHint key="Enter" label="この文節を決める" />
        {:else}
          <KeyHint key="Space" label="変換し直す" />
        {/if}
        <KeyHint key="Esc" label="戻る" />
      </div>
    {:else if view.live.length > 0}
      <!-- 文節の区切りを付けた入力は、案内の代わりに、ここまでの変換の結果を出す。 -->
      <div data-annotate="live-conversion" class="flex items-center gap-1 px-2 py-1">
        {#each view.live as clause, index}
          {#if index > 0}<span class="text-gray-300 dark:text-gray-600">|</span>{/if}
          {#if view.commits_live && view.clickable}
            <button
              type="button"
              data-annotate="live-clause"
              class="cursor-pointer rounded px-0.5 whitespace-pre underline decoration-gray-300 decoration-dotted underline-offset-4 hover:bg-amber-200 hover:text-gray-900 dark:decoration-gray-500 dark:hover:bg-amber-400"
              onmousedown={(event) => event.button === 0 && retype(index)}>{clause}</button
            >
          {:else}
            <span class="whitespace-pre">{clause}</span>
          {/if}
        {/each}
      </div>
      {#if view.commits_live}
        <div
          class="flex items-center gap-2 border-t border-gray-200 px-2 py-1 text-xs text-gray-500 dark:border-gray-700 dark:text-gray-400"
        >
          <KeyHint key="Enter" label="このまま確定" />
          <KeyHint key="Space" label="候補を選ぶ" />
          {#if view.clickable}<KeyHint key="クリック" label="文節を打ち直す" />{/if}
        </div>
      {/if}
    {:else if view.candidates.length > 0}
      <!-- 番号で選べるのは、Tab で選び始めてから。それまでの数字は、文字の入力になる。 -->
      <ol data-annotate="completions" class="flex flex-col py-1">
        {#each view.candidates as candidate, index}
          <li
            class="flex items-center gap-2 px-3 py-0.5 {index === view.selected
              ? 'bg-indigo-600 text-white'
              : ''}"
          >
            {#if view.selected !== null}<span class="w-3 text-xs opacity-60">{index + 1}</span>{/if}
            <span>{candidate}</span>
          </li>
        {/each}
      </ol>
      <div
        class="flex items-center gap-2 border-t border-gray-200 px-3 py-1 text-xs text-gray-500 dark:border-gray-700 dark:text-gray-400"
      >
        {#if view.selected === null}
          <KeyHint key="Tab" label="選ぶ" />
          <KeyHint key="Space" label="変換" />
        {:else}
          <KeyHint key="Tab" label="次" />
          <KeyHint key="Shift+Tab" label="前" />
          <KeyHint key="Enter" label="確定" />
          <KeyHint key="Esc" label="戻る" />
        {/if}
      </div>
    {:else}
      <div class="flex flex-col gap-1 px-2 py-1 text-xs text-gray-500 dark:text-gray-400">
        <div class="flex items-center gap-2">
          <KeyHint key="Space" label="変換" />
          <KeyHint key="かな" label="文節の区切り" />
          <KeyHint key="← →" label="途中を直す" />
          <KeyHint key="Enter" label="確定" />
          <KeyHint key="Esc" label="取消" />
          {#if textpadKey}<KeyHint key={textpadKey} label="テキストパッド" />{/if}
        </div>
        {#if composingConversionKeys.length > 0}
          <div class="flex items-center gap-2">
            {#each composingConversionKeys as { key, label }}
              <KeyHint {key} {label} />
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  {/if}
</div>
