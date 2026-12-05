<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onMount } from 'svelte';
  import type { AppStatus, NeuralStatus } from '$lib/types';

  let status = $state<AppStatus>();
  let error = $state('');

  const commonKeys = [
    ['Space', '変換する / 次の候補'],
    ['Enter', '確定する'],
    ['← / →', '変換中: 候補を選ぶ文節を移る'],
    ['Shift + ← / →', '変換中: 文節を縮める / 伸ばす'],
    ['1 - 9', '候補を番号で選ぶ'],
    ['/', '日本語の入力中: 「・」を入力する。変換中: 候補を別の読みで絞り込む (Enter で選ぶ、Esc でやめる)'],
    ['Cmd + Space', 'テキストパッドを開く (キーは設定で変えられる)。Cmd + Enter で入力先に送る'],
    ['Ctrl + K / F7', 'カタカナにする'],
    ['英数 / 無変換', '直接入力にする (文字のキーをそのまま入力する)']
  ];
  const japaneseKeys = [
    ['かな / 変換', '日本語入力にする。何も入力していない時に続けて 2 度押すと、英文チェックにする'],
    ['Esc', 'かなの入力中: 入力を取り消す。変換中: かなに戻る'],
    ['Ctrl + ; / F10', 'かなの入力中でも変換中でも、打ったままの英字に戻す']
  ];
  const autoKeys = [
    [
      'かな / 変換',
      '自動切り替えにする。かなの入力中は変換する。入力中でなければ、次の入力を日本語として始める。何も入力していない時に続けて 2 度押すと、英文チェックにする'
    ],
    ['Esc', 'かなの入力中: 打ったままの英字に戻す (その単語を英語として覚える)。変換中: かなに戻る'],
    ['Ctrl + ; / F10', 'かなの入力中でも変換中でも、打ったままの英字に戻す (その単語を英語として覚える)'],
    ['Ctrl + J', '直前の単語を日本語として読み直す (その単語を日本語として覚える)']
  ];
  const englishKeys = [
    ['Enter', '英文を表示のとおりに確定する。英文チェックは続く'],
    ['Tab', '英文を訂正案に置き換える'],
    ['Esc', '英文を捨てる。何も打っていない時は、英文チェックをやめて直接入力にする'],
    ['英数', '英文を確定して、直接入力にする'],
    ['かな', '英文を確定して、日本語入力 (自動切り替えが有効なら自動切り替え) にする']
  ];
  const emojiKeys = [
    ['文字のキー', '検索語を打つ (ローマ字でかなにして、英語のキーワードも引く)'],
    ['← → ↑ ↓ / Space', '絵文字を選ぶ'],
    ['Shift + ← / →', '前後の分類の一覧にする'],
    ['Tab', '肌の色の違いを出す / 閉じる'],
    ['Enter', '選んだ絵文字を確定する'],
    ['Backspace', '検索語を 1 文字消す。空なら絵文字モードをやめる'],
    ['Esc', '肌の色の違いを閉じる。出ていなければ、絵文字モードをやめる']
  ];
  // 設定画面は入力メソッドのプロセスの中にあるので、文字を打たせる欄を置かない。打つと、同じプロセスの
  // 入力メソッドへの問い合わせでメインスレッドが止まる。キーは一覧から選ばせる。
  const textpadShortcuts = ['cmd+space', 'cmd+shift+space', 'option+space', 'ctrl+option+t', 'cmd+shift+e'];
  const shortcutChoices = $derived(
    status && !textpadShortcuts.includes(status.settings.textpad_shortcut)
      ? [status.settings.textpad_shortcut, ...textpadShortcuts]
      : textpadShortcuts
  );

  const keys = $derived([...commonKeys, ...(status?.settings.auto_switch ? autoKeys : japaneseKeys)]);

  async function refresh() {
    status = await invoke<AppStatus>('app_status');
  }

  const megabytes = (bytes: number) => Math.round(bytes / 1e6);

  async function downloadModel() {
    await invoke('download_neural_model');
  }

  async function save() {
    if (!status) return;
    error = '';
    try {
      await invoke('update_settings', { settings: status.settings });
    } catch (cause) {
      error = String(cause);
    }
    await refresh();
  }

  onMount(() => {
    refresh();
    // 入力メニューから設定を変えた時に、表示を合わせる。
    const unlisten = listen('settings-changed', refresh);
    // モデルのダウンロードの進み具合と、補助プロセスがモデルを読み込んだかどうか。
    const unlistenModel = listen<NeuralStatus>('neural-model', (event) => {
      if (status) status.neural = event.payload;
    });
    return () => {
      unlisten.then((stop) => stop());
      unlistenModel.then((stop) => stop());
    };
  });
</script>

<main
  class="flex min-h-screen flex-col gap-6 bg-gray-50 p-6 text-sm text-gray-900 dark:bg-gray-900 dark:text-gray-100"
>
  <header class="flex items-baseline gap-3">
    <h1 class="text-xl font-semibold">Kayoiji</h1>
    <span class="text-gray-500 dark:text-gray-400">通い路</span>
    {#if status}
      <span class="text-xs text-gray-400">v{status.version}</span>
    {/if}
  </header>

  {#if status}
    {#if !status.input_method_running}
      <section
        class="flex flex-col gap-2 rounded-lg border border-amber-300 bg-amber-50 p-4 dark:border-amber-700 dark:bg-amber-950"
      >
        <p class="font-medium">入力メソッドとして起動されていません</p>
        <p>
          Kayoiji.app を「/Library/Input Methods」に置き、「システム設定 → キーボード → 入力ソース → 編集 →
          +」の「日本語」から Kayoiji を追加してください。
        </p>
      </section>
    {/if}

    {#if status.warnings.length > 0}
      <section
        class="flex flex-col gap-2 rounded-lg border border-amber-300 bg-amber-50 p-4 dark:border-amber-700 dark:bg-amber-950"
      >
        <p class="font-medium">読み込めなかったファイルがあります。既定の内容で動いています</p>
        {#each status.warnings as warning}
          <p class="font-mono text-xs break-all">{warning}</p>
        {/each}
      </section>
    {/if}

    <section class="flex flex-col gap-4 rounded-lg bg-white p-4 shadow-sm dark:bg-gray-800">
      <label class="flex items-start gap-2">
        <input
          data-annotate="input-auto-switch"
          type="checkbox"
          class="mt-0.5"
          bind:checked={status.settings.auto_switch}
          onchange={save}
        />
        <span class="flex flex-col gap-1">
          <span>英語と日本語を自動で切り替える</span>
          <span class="text-xs text-gray-500 dark:text-gray-400">
            打った単語が英語か日本語かを判定して、キーで切り替えずに入力します。無効の時は、「かな」キーで日本語入力、「英数」キーで直接入力にします。
          </span>
        </span>
      </label>

      <label class="flex items-start gap-2 {status.settings.auto_switch ? 'opacity-50' : ''}">
        <input
          data-annotate="input-leave-japanese-for-english"
          type="checkbox"
          class="mt-0.5"
          bind:checked={status.settings.leave_japanese_for_english}
          onchange={save}
        />
        <span class="flex flex-col gap-1">
          <span>英語を打ち始めたら、日本語入力を自動で抜ける</span>
          <span class="text-xs text-gray-500 dark:text-gray-400">
            日本語入力で、何も入力していない時に、大文字 (Shift + 英字)、英語が続く記号 (@、# など)、スペースを打つと、直接入力に切り替えます。かなを入力している途中は、打ち間違いとみなして切り替えません。、。・「」ー〜 になる記号と ! ? では切り替えません。「かな」キーで日本語入力に戻ります。自動切り替えでは使いません。
          </span>
        </span>
      </label>

      <label class="flex flex-col gap-1 {status.settings.auto_switch ? '' : 'opacity-50'}">
        <span>ひと続きの入力とみなす打鍵の間隔 (ミリ秒)</span>
        <div class="flex items-center gap-3">
          <input
            data-annotate="input-sequence-timeout"
            type="number"
            min="50"
            max="2000"
            step="10"
            class="w-28 rounded border border-gray-300 bg-white px-2 py-1 dark:border-gray-600 dark:bg-gray-700"
            bind:value={status.settings.sequence_timeout_ms}
            onchange={save}
          />
          <span class="text-xs text-gray-500 dark:text-gray-400">
            自動切り替えで使います。これより間隔が空いた単語は、英語として確定します。
          </span>
        </div>
      </label>

      <label class="flex flex-col gap-1">
        <span>テキストパッドを開くキー</span>
        <div class="flex items-center gap-3">
          <select
            data-annotate="input-textpad-shortcut"
            class="w-44 rounded border border-gray-300 bg-white px-2 py-1 font-mono dark:border-gray-600 dark:bg-gray-700"
            bind:value={status.settings.textpad_shortcut}
            onchange={save}
          >
            {#each shortcutChoices as shortcut}
              <option value={shortcut}>{shortcut}</option>
            {/each}
          </select>
          <span class="text-xs text-gray-500 dark:text-gray-400">
            Kayoiji で入力中にこのキーを押すと、エディターが開きます。Cmd+Enter で、書いた文章を入力先に送ります。macOS の既定では Cmd+Space は Spotlight が使うので、Spotlight のキーを変えるか、別のキーを選んでください。一覧に無い組み合わせは settings.toml の textpad_shortcut に書けます。
          </span>
        </div>
      </label>

      <div class="flex flex-col gap-2">
        <label class="flex items-start gap-2">
          <input
            data-annotate="input-neural-conversion"
            type="checkbox"
            class="mt-0.5"
            bind:checked={status.settings.neural_conversion}
            onchange={save}
          />
          <span class="flex flex-col gap-1">
            <span>変換の先頭の候補を、言語モデルで選び直す</span>
            <span class="text-xs text-gray-500 dark:text-gray-400">
              辞書だけで選んだ変換を、文に合うものに直します
              (「期間に所属している」を「機関に所属している」)。モデルはこの Mac
              の中で動き、入力した内容は外に送りません。辞書に 1
              語で入っている珍しい語や固有名詞を、別の区切りに直してしまうことがあります。候補を選び直して覚えさせた表記は、そのまま先頭に出ます。有効な間は、選び直した文節だけを覚えます。
            </span>
          </span>
        </label>
        <div
          data-annotate="neural-model-status"
          class="ml-6 flex flex-wrap items-center gap-3 text-xs text-gray-600 dark:text-gray-300"
        >
          {#if status.neural.model.state === 'downloading'}
            <span>
              モデルをダウンロードしています ({megabytes(status.neural.model.bytes)} / {megabytes(
                status.neural.size
              )} MB)
            </span>
          {:else if status.neural.model.state === 'ready'}
            {#if !status.settings.neural_conversion}
              <span>モデル ({status.neural.name}) はダウンロード済みです。</span>
            {:else if status.neural.running}
              <span>モデル ({status.neural.name}) を使っています。</span>
            {:else}
              <span>
                モデルを読み込んでいます。この表示が変わらない時は、モデルを読み込めていません
                (辞書だけの変換で動いています)。
              </span>
            {/if}
          {:else}
            <span>
              モデル ({status.neural.name}、{megabytes(status.neural.size)} MB、{status.neural.license}) を
              Hugging Face からダウンロードすると使えます。
            </span>
            <button
              data-annotate="button-download-neural-model"
              type="button"
              class="rounded border border-gray-300 bg-white px-2 py-1 hover:bg-gray-100 dark:border-gray-600 dark:bg-gray-700 dark:hover:bg-gray-600"
              onclick={downloadModel}
            >
              ダウンロード
            </button>
            {#if status.neural.model.state === 'failed'}
              <span class="w-full text-red-600">
                ダウンロードできませんでした: {status.neural.model.message}
              </span>
            {/if}
          {/if}
        </div>
      </div>

      <label class="flex items-start gap-2">
        <input
          data-annotate="input-secure-input-notice"
          type="checkbox"
          class="mt-0.5"
          bind:checked={status.settings.secure_input_notice}
          onchange={save}
        />
        <span class="flex flex-col gap-1">
          <span>日本語入力に切り替えられない間、画面に知らせる</span>
          <span class="text-xs text-gray-500 dark:text-gray-400">
            Kayoiji が「/Library/Input Methods」以外の場所 (「~/Library/Input Methods」など) に入っている時だけ働きます。その場所では、パスワード欄にフォーカスを残したまま裏に回ったアプリがあると、macOS
            のセキュア入力がオンのままになり、その間に入力欄を移ると、「かな」を押しても日本語入力になりません。オンのままになっている間、画面の下の中央に、オンになった時に前面にあったアプリの名前を出します。「/Library/Input
            Methods」に入れ直すと、セキュア入力がオンの間も日本語入力に切り替えられます。
          </span>
        </span>
      </label>

      {#if error}
        <p class="text-red-600">{error}</p>
      {/if}
    </section>

    <section class="flex flex-col gap-2 rounded-lg bg-white p-4 shadow-sm dark:bg-gray-800">
      <h2 class="font-medium">キー操作</h2>
      <dl class="flex flex-col gap-1">
        {#each keys as [key, description]}
          <div class="flex gap-3">
            <dt class="w-44 shrink-0 font-mono text-xs leading-5 text-gray-600 dark:text-gray-300">
              {key}
            </dt>
            <dd>{description}</dd>
          </div>
        {/each}
      </dl>
      <h3 class="mt-2 text-sm font-medium">英文チェック</h3>
      <dl class="flex flex-col gap-1">
        {#each englishKeys as [key, description]}
          <div class="flex gap-3">
            <dt class="w-44 shrink-0 font-mono text-xs leading-5 text-gray-600 dark:text-gray-300">
              {key}
            </dt>
            <dd>{description}</dd>
          </div>
        {/each}
      </dl>
      <h3 class="mt-2 text-sm font-medium">絵文字モード (「えもじ」の候補の「絵文字を探す」で入る)</h3>
      <dl class="flex flex-col gap-1">
        {#each emojiKeys as [key, description]}
          <div class="flex gap-3">
            <dt class="w-44 shrink-0 font-mono text-xs leading-5 text-gray-600 dark:text-gray-300">
              {key}
            </dt>
            <dd>{description}</dd>
          </div>
        {/each}
      </dl>
    </section>

    <section class="flex flex-col gap-1 text-xs text-gray-500 dark:text-gray-400">
      <p>
        自動切り替えで英語か日本語かを決め打ちする規則は、次のファイルに追加できます
        (入力メソッドの再起動で反映)。
      </p>
      <p class="font-mono break-all">{status.rules_path}</p>
    </section>
  {/if}
</main>
