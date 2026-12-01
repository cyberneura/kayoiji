<script lang="ts">
  import { getCurrentWebview } from '@tauri-apps/api/webview';
  import { onMount } from 'svelte';
  import { MODEL_SUGGESTIONS, PROVIDERS, isProvider, type Chat } from './chat.svelte';
  import ChatLog from './ChatLog.svelte';
  import { addFiles, type ChatContext } from './context';
  import { dropTarget, isOnChat } from '$lib/drop';
  import type { InsertMode } from './insert';

  let {
    chat,
    visible,
    editor,
    onInsert,
    onOpenLink,
    onProvider,
    onModel,
    onInherit,
    onClose,
    onLeave
  }: {
    chat: Chat;
    /** 閉じている間も、書きかけのメッセージとコンテクストを残すために、要素は残して隠す。 */
    visible: boolean;
    /** エディターの今の内容と選択範囲。 */
    editor: () => { text: string; selection: string };
    onInsert: (text: string, mode: InsertMode) => void;
    onOpenLink: (url: string) => void;
    onProvider: (provider: string) => void;
    onModel: (model: string) => void;
    onInherit: (inherit: boolean) => void;
    onClose: () => void;
    /** 入力欄からエディターへ戻る。 */
    onLeave: () => void;
  } = $props();

  let input = $state<HTMLTextAreaElement>();
  let log = $state<ReturnType<typeof ChatLog>>();
  let draft = $state('');
  let showContext = $state(false);
  let shareEditor = $state(true);
  let contextText = $state('');
  let files = $state<string[]>([]);
  let composing = false;

  const attached = $derived(files.length + (contextText.trim() ? 1 : 0));
  const assistant = $derived(PROVIDERS.find((provider) => provider.value === chat.provider)?.label ?? '');
  const status = $derived(
    (chat.starting ? '起動中…' : chat.busy ? '応答中…' : chat.ready ? '準備完了' : '未接続') +
      (chat.usage ? ` · ${chat.usage}` : '')
  );

  export function focus() {
    input?.focus();
  }

  function submit() {
    const request = draft.trim();
    if (!request) return;
    const context: ChatContext = {
      editor: shareEditor ? editor() : null,
      text: contextText.trim(),
      files: [...files]
    };
    if (!chat.send(request, context)) return;
    draft = '';
    log?.follow();
  }

  function keydown(event: KeyboardEvent) {
    // WebKit は、変換を確定した打鍵で isComposing が false でも keyCode 229 を返す。
    if (composing || event.isComposing || event.keyCode === 229) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      onLeave();
    } else if (event.key === 'Enter' && event.metaKey && !event.shiftKey && !event.altKey && !event.repeat) {
      event.preventDefault();
      submit();
    } else if (event.key === 'l' && event.metaKey) {
      event.preventDefault();
      onLeave();
    }
  }

  onMount(() => {
    // ファイルのドロップは Tauri が受けて、パスを知らせる。チャットの欄の上に落とした時だけ、コンテクストに足す。
    // エディターの上に落としたものは、エディターがパスを文章に入れる。
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      if (!visible || event.payload.type !== 'drop' || !isOnChat(dropTarget(event.payload.position))) return;
      files = addFiles(files, event.payload.paths);
      showContext = true;
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  });

  const buttonClass =
    'rounded border border-gray-300 bg-white px-2 py-0.5 hover:bg-neutral-100 disabled:opacity-50 dark:border-gray-600 dark:bg-neutral-800 dark:hover:bg-neutral-700';
</script>

<aside
  class="chat h-full w-[440px] shrink-0 flex-col border-l border-neutral-300 bg-neutral-50 text-sm dark:border-neutral-700 dark:bg-neutral-900 {visible
    ? 'flex'
    : 'hidden'}"
  data-annotate="chat"
>
  <header class="flex items-center gap-2 border-b border-gray-200 px-3 py-2 text-xs dark:border-gray-700">
    <select
      data-annotate="select-chat-provider"
      aria-label="AI"
      class="rounded border border-gray-300 bg-white dark:bg-neutral-800 px-1 py-0.5 dark:border-gray-600"
      value={chat.provider}
      disabled={chat.starting}
      onchange={(event) => isProvider(event.currentTarget.value) && onProvider(event.currentTarget.value)}
    >
      {#each PROVIDERS as provider (provider.value)}
        <option value={provider.value}>{provider.label}</option>
      {/each}
    </select>
    <span class="flex-1"></span>
    <button
      type="button"
      data-annotate="button-chat-context"
      class={buttonClass}
      aria-expanded={showContext}
      onclick={() => (showContext = !showContext)}
    >
      コンテクスト{attached > 0 ? ` (${attached})` : ''}
    </button>
    <button
      type="button"
      data-annotate="button-chat-new"
      class={buttonClass}
      disabled={chat.starting}
      onclick={() => chat.restart()}
    >
      新しいチャット
    </button>
    <button type="button" data-annotate="button-chat-close" class={buttonClass} onclick={onClose}>閉じる</button>
  </header>

  {#if chat.provider !== 'fm'}
    <label class="flex items-center gap-2 border-b border-gray-200 px-3 py-1 text-xs dark:border-gray-700">
      <span class="shrink-0 text-gray-500 dark:text-gray-400">モデル</span>
      <!-- 確定 (Enter かフォーカスを外す) で、そのモデルの新しいチャットを始める。 -->
      <input
        data-annotate="input-chat-model"
        class="min-w-0 flex-1 rounded border border-gray-300 bg-white dark:bg-neutral-800 px-1 py-0.5 disabled:opacity-50 dark:border-gray-600"
        list="chat-models"
        spellcheck="false"
        autocomplete="off"
        placeholder="空なら CLI の既定のモデル"
        title="変えると、そのモデルで新しいチャットを始める"
        value={chat.models[chat.provider]}
        disabled={chat.starting}
        onchange={(event) => onModel(event.currentTarget.value)}
      />
      <datalist id="chat-models">
        {#each MODEL_SUGGESTIONS[chat.provider] as model (model)}
          <option value={model}></option>
        {/each}
      </datalist>
    </label>
    <label
      class="flex items-center gap-2 border-b border-gray-200 px-3 py-1 text-xs dark:border-gray-700"
      title="オフ (既定): MCP サーバー・フック・許可ルールを使わせずに起動する (Codex はコマンドも実行しない)。オンにすると、ふだんの設定で起動する。それらはサンドボックスの外で動くので、控えのフォルダーを書き換えられることがある。変えると、新しいチャットを始める"
    >
      <input
        type="checkbox"
        data-annotate="checkbox-chat-inherit"
        aria-label="ふだんの設定を使う"
        checked={chat.inherit}
        disabled={chat.starting}
        onchange={(event) => onInherit(event.currentTarget.checked)}
      />
      ふだんの設定を使う (MCP・フック・許可ルール)
    </label>
  {/if}

  {#if showContext}
    <section
      class="flex max-h-[45%] flex-col gap-2 overflow-y-auto border-b border-gray-200 px-3 py-2 text-xs dark:border-gray-700"
      data-annotate="chat-context"
    >
      <label class="flex items-center gap-2">
        <input type="checkbox" data-annotate="checkbox-chat-share-editor" bind:checked={shareEditor} />
        エディターの内容と選択範囲を、送るたびに渡す
      </label>
      <textarea
        data-annotate="input-chat-context-text"
        aria-label="コンテクストとして渡すテキスト"
        class="rounded border border-gray-300 bg-white dark:bg-neutral-800 px-2 py-1 dark:border-gray-600"
        rows="3"
        placeholder="AI に渡すテキストを貼り付ける"
        bind:value={contextText}
      ></textarea>
      <div class="flex flex-col gap-1">
        {#each files as path (path)}
          <div class="flex items-center gap-2">
            <span class="min-w-0 flex-1 truncate" title={path}>{path}</span>
            <button
              type="button"
              data-annotate="button-chat-context-remove-file"
              class={buttonClass}
              aria-label="{path} を外す"
              onclick={() => (files = files.filter((file) => file !== path))}>外す</button
            >
          </div>
        {/each}
        <p class="text-gray-500 dark:text-gray-400">
          ファイルをこのチャットの欄にドロップすると、そのパスを渡します (中身は AI が読みます)。
        </p>
        {#if chat.provider === 'fm' && files.length > 0}
          <p class="text-amber-600 dark:text-amber-400">fm はファイルを読めません。中身をテキストとして貼り付けてください。</p>
        {:else if chat.provider === 'codex' && !chat.inherit && files.length > 0}
          <p class="text-amber-600 dark:text-amber-400">
            Codex は、「ふだんの設定を使う」がオフの間はファイルを読めません (コマンドを実行しないため)。中身をテキストとして貼り付けてください。
          </p>
        {/if}
      </div>
      <p class="truncate text-gray-500 dark:text-gray-400" title={chat.cwd}>作業フォルダー: {chat.cwd}</p>
    </section>
  {/if}

  <ChatLog bind:this={log} {chat} {assistant} {onInsert} {onOpenLink} />

  <form
    class="flex flex-col gap-1 border-t border-gray-200 px-3 py-2 dark:border-gray-700"
    onsubmit={(event) => {
      event.preventDefault();
      submit();
    }}
  >
    <textarea
      bind:this={input}
      data-annotate="input-chat"
      aria-label="AI へのメッセージ"
      class="resize-none rounded border border-gray-300 bg-white dark:bg-neutral-800 px-2 py-1 dark:border-gray-600"
      rows="3"
      placeholder="AI に相談する (Cmd+Enter で送信)"
      bind:value={draft}
      onkeydown={keydown}
      oncompositionstart={() => (composing = true)}
      oncompositionend={() => (composing = false)}
    ></textarea>
    <div class="flex items-center gap-2 text-xs">
      <span class="min-w-0 flex-1 truncate text-gray-500 dark:text-gray-400" role="status">{status}</span>
      <button
        type="button"
        data-annotate="button-chat-stop"
        class={buttonClass}
        disabled={!chat.busy}
        onclick={() => chat.interrupt()}
      >
        止める
      </button>
      <button
        type="submit"
        data-annotate="button-chat-send"
        class="rounded bg-indigo-600 px-3 py-0.5 text-white hover:bg-indigo-700 disabled:opacity-50"
        disabled={!chat.ready || chat.busy}
      >
        送信
      </button>
    </div>
  </form>
</aside>

<style>
  .chat {
    --chat-link: #0369a1;
    --chat-border: #d1d5db;
    --chat-muted: #6b7280;
    --chat-code: rgb(0 0 0 / 0.06);
  }

  @media (prefers-color-scheme: dark) {
    .chat {
      --chat-link: #7dd3fc;
      --chat-border: #4b5563;
      --chat-muted: #9ca3af;
      --chat-code: rgb(255 255 255 / 0.08);
    }
  }
</style>
