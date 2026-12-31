<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onMount } from 'svelte';
  import type { AppStatus, NeuralStatus } from '$lib/types';

  let status = $state<AppStatus>();
  let error = $state('');

  const commonKeys = [
    ['Space', '変換する / 次の候補'],
    [
      'かな / 変換',
      '直接入力の時: 日本語入力にする。かなの入力中: 文節の区切りを付ける (区切りをまたぐ語には変換しない)。変換中: 候補を選んでいる文節を打ち直す。何も入力していない時に続けて 2 度押す: かよいじメニューを出す'
    ],
    ['Enter', '確定する。「かな」で文節の区切りを付けていれば、候補ウインドウに出ている変換の結果で確定する'],
    ['文節をクリック', '「かな」で文節の区切りを付けた後: 候補ウインドウでクリックした文節だけを打ち直す (Enter か Tab で決める、Esc でやめる)'],
    ['← / →', 'かなの入力中: キャレットを動かして、途中を直す。変換中: 候補を選ぶ文節を移る'],
    ['Cmd + ← / →', 'かなの入力中: キャレットを先頭 / 末尾へ動かす (Home / End でも動く)'],
    ['Shift + ← / →', '変換中: 文節を縮める / 伸ばす'],
    [
      'Tab / Shift + Tab',
      'かなの入力中に候補が出ている時: 選び始める・次の候補 / 前の候補 (Enter で確定、Esc でかなの入力に戻る)'
    ],
    ['1 - 9', '候補を番号で選ぶ'],
    ['/', '日本語の入力中: 「・」を入力する。変換中: 候補を別の読みで絞り込む (Enter で選ぶ、Esc でやめる)'],
    [
      'Ctrl + delete',
      '変換中: 選んでいる候補を学習から消す。候補の横に • が付いている時だけ働き、辞書の候補は消えない'
    ],
    ['Cmd + Space', 'テキストパッドを開く (キーは設定で変えられる)。Cmd + Enter で入力先に送る'],
    ['Cmd + I / Ctrl + K / F7', 'カタカナにする (Cmd + I は設定で変えられる)'],
    ['Cmd + U', 'ひらがなにする (キーは設定で変えられる)'],
    [
      'Cmd + O',
      '候補を記号・絵文字・顔文字だけにする。無ければ何も変わらない (キーは設定で変えられる)'
    ],
    [
      'Esc',
      'かなの入力中: 入力を取り消す (かよいじメニューで言い直せる)。変換中: かなに戻る。文節の打ち直し中: 打ち直す前の変換に戻る'
    ],
    ['Ctrl + ; / F10', 'かなの入力中でも変換中でも、打ったままの英字で確定する'],
    ['英数 / 無変換', '直接入力にする (文字のキーをそのまま入力する)']
  ];
  const menuKeys = [
    ['↑ ↓ / Space / かな', '項目を選ぶ'],
    ['Enter / 1 - 9', '選んだ項目を確定する (最後に確定した入力は、かなに戻す)'],
    ['Esc / Backspace', 'メニューを閉じる'],
    ['文字のキー', 'メニューを閉じて、その文字の入力を始める']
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

  const conversionShortcuts = [
    { setting: 'katakana_shortcut', label: 'カタカナにする', choices: ['cmd+i', 'ctrl+i', 'ctrl+shift+i'] },
    { setting: 'hiragana_shortcut', label: 'ひらがなにする', choices: ['cmd+u', 'ctrl+u', 'ctrl+shift+u'] },
    {
      setting: 'symbols_shortcut',
      label: '記号・絵文字・顔文字だけにする',
      choices: ['cmd+o', 'ctrl+o', 'ctrl+shift+o']
    }
  ] as const;

  /** 選択肢。`settings.toml` に書いた一覧に無いキーも、選んだままにできるように足す。 */
  function withCurrent(choices: readonly string[], current: string): string[] {
    return current === '' || choices.includes(current) ? [...choices] : [current, ...choices];
  }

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

  // 入力メニューからも変わる設定なので、ほかの設定とまとめて送らない。
  async function saveLearning() {
    if (!status) return;
    error = '';
    try {
      await invoke('set_learning', { enabled: status.settings.learning });
    } catch (cause) {
      error = String(cause);
    }
    await refresh();
  }

  // 設定画面は入力メソッドのプロセスの中にあるので、確認のダイアログも出さずに、ボタンを 2 段にする。
  let forgetting = $state<'idle' | 'confirming' | 'running' | 'done'>('idle');
  let forgetError = $state('');

  async function forgetLearning() {
    forgetError = '';
    forgetting = 'running';
    try {
      await invoke('forget_learning');
      forgetting = 'done';
    } catch (cause) {
      forgetting = 'idle';
      forgetError = String(cause);
    }
  }

  onMount(() => {
    refresh();
    // 設定がほかの所から変わった時に、表示を合わせる。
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
          data-annotate="input-pause-marks"
          type="checkbox"
          class="mt-0.5"
          bind:checked={status.settings.pause_marks}
          onchange={save}
        />
        <span class="flex flex-col gap-1">
          <span>入力が止まった所を、文節の区切りの手がかりにする</span>
          <span class="text-xs text-gray-500 dark:text-gray-400">
            かなの入力中に打鍵が 1 秒止まると、その位置で語が切れやすくなります。「かな」キーで付ける区切りと違い、語の途中で止まっただけなら、語はつながったままです。
          </span>
        </span>
      </label>

      <label class="flex items-start gap-2">
        <input
          data-annotate="input-completions"
          type="checkbox"
          class="mt-0.5"
          bind:checked={status.settings.completions}
          onchange={save}
        />
        <span class="flex flex-col gap-1">
          <span>入力中に候補を出す</span>
          <span class="text-xs text-gray-500 dark:text-gray-400">
            かなを 2 文字以上打つと、読みがその文字で始まる語を、登録した語と覚えた語から 3 つまで出します。Tab で選び、Enter で確定します。Tab を押すまでは、Space や Enter の働きは変わりません。
          </span>
        </span>
      </label>

      <label class="flex items-start gap-2">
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
            何も入力していない時に、大文字 (Shift + 英字)、英語が続く記号 (@、# など)、スペースを打つと、直接入力に切り替えます。かなを入力している途中は、打ち間違いとみなして切り替えません。、。・「」ー〜 になる記号と ! ? では切り替えません。「かな」キーで日本語入力に戻ります。
          </span>
        </span>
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
        <span>入力中の文字の種類を変えるキー</span>
        {#each conversionShortcuts as { setting, label, choices }}
          <label class="flex items-center gap-3">
            <select
              data-annotate="input-{setting}"
              class="w-44 rounded border border-gray-300 bg-white px-2 py-1 font-mono dark:border-gray-600 dark:bg-gray-700"
              bind:value={status.settings[setting]}
              onchange={save}
            >
              {#each withCurrent(choices, status.settings[setting]) as shortcut}
                <option value={shortcut}>{shortcut}</option>
              {/each}
              <option value="">使わない</option>
            </select>
            <span>{label}</span>
          </label>
        {/each}
        <span class="text-xs text-gray-500 dark:text-gray-400">
          かなの入力中は全体に、変換中は候補を選んでいる文節に効きます。アプリのメニューに同じキー (Cmd+O の「開く」など) があると、アプリのメニューが先に動いて、Kayoiji には届かないことがあります。その時は ctrl のキーを選んでください。一覧に無い組み合わせは settings.toml の katakana_shortcut、hiragana_shortcut、symbols_shortcut に書けます。
        </span>
      </div>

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

      <label class="flex items-start gap-2">
        <input
          data-annotate="input-learning"
          type="checkbox"
          class="mt-0.5"
          bind:checked={status.settings.learning}
          onchange={saveLearning}
        />
        <span class="flex flex-col gap-1">
          <span>変換を学習する</span>
          <span class="text-xs text-gray-500 dark:text-gray-400">
            切っている間は、確定しても何も覚えず、覚えている候補も自動では忘れません。それまでに覚えた候補は、そのまま変換に使います。入力メニューの「変換を学習する」でも切り替えられます。テキストパッドで書いた文章の控えと単語登録は、この設定に関わらず残ります。
          </span>
        </span>
      </label>

      <div data-annotate="forget-learning" class="flex flex-col gap-1">
        <div class="flex items-center gap-3">
          <span>変換の学習</span>
          {#if forgetting === 'confirming' || forgetting === 'running'}
            <span class="font-medium">覚えた候補と語をすべて消しますか? 元に戻せません。</span>
            <button
              data-annotate="button-forget-learning-confirm"
              type="button"
              disabled={forgetting === 'running'}
              class="rounded border border-red-600 bg-red-600 px-2 py-1 text-xs text-white hover:bg-red-700 disabled:opacity-50"
              onclick={forgetLearning}
            >
              すべて消す
            </button>
            <button
              data-annotate="button-forget-learning-cancel"
              type="button"
              disabled={forgetting === 'running'}
              class="rounded border border-gray-300 bg-white px-2 py-1 text-xs hover:bg-gray-100 dark:border-gray-600 dark:bg-gray-700 dark:hover:bg-gray-600"
              onclick={() => (forgetting = 'idle')}
            >
              やめる
            </button>
          {:else}
            <button
              data-annotate="button-forget-learning"
              type="button"
              class="rounded border border-gray-300 bg-white px-2 py-1 text-xs hover:bg-gray-100 dark:border-gray-600 dark:bg-gray-700 dark:hover:bg-gray-600"
              onclick={() => (forgetting = 'confirming')}
            >
              学習をすべて消す
            </button>
            {#if forgetting === 'done'}
              <span class="text-xs text-gray-500 dark:text-gray-400">消しました。</span>
            {/if}
          {/if}
        </div>
        <span class="text-xs text-gray-500 dark:text-gray-400">
          選んだ候補と、区切り直して覚えた語を消します。1 つだけ消す時は、変換中にその候補を選んで Ctrl + delete を押します。
        </span>
        {#if forgetError}
          <p class="text-red-600">ファイルから消せませんでした。次に学習を保存する時に、もう一度消します: {forgetError}</p>
        {/if}
      </div>

      {#if error}
        <p class="text-red-600">{error}</p>
      {/if}
    </section>

    <section class="flex flex-col gap-2 rounded-lg bg-white p-4 shadow-sm dark:bg-gray-800">
      <h2 class="font-medium">キー操作</h2>
      <dl class="flex flex-col gap-1">
        {#each commonKeys as [key, description]}
          <div class="flex gap-3">
            <dt class="w-44 shrink-0 font-mono text-xs leading-5 text-gray-600 dark:text-gray-300">
              {key}
            </dt>
            <dd>{description}</dd>
          </div>
        {/each}
      </dl>
      <h3 class="mt-2 text-sm font-medium">かよいじメニュー (何も入力していない時に「かな」を 2 度押す)</h3>
      <p class="text-xs text-gray-500 dark:text-gray-400">
        Esc で取り消した入力の、打ち間違いを直した変換と、ほかの変換を出します。最後に確定した入力 (読みが 3
        文字以上) も出て、選ぶとかなに戻ります。Space で変換し直せます。
      </p>
      <dl class="flex flex-col gap-1">
        {#each menuKeys as [key, description]}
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

  {/if}
</main>
