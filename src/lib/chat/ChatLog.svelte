<script lang="ts" module>
  import { configureMarkdown } from '$ai-chat/markdown.ts';
  import { INSERT_BUTTONS_HTML } from './insert';

  configureMarkdown({ codeBlockExtraHtml: INSERT_BUTTONS_HTML });
</script>

<script lang="ts">
  import { handleCopyClick } from '$ai-chat/copy.ts';
  import { isExternalLink, LINK_ATTRIBUTE, renderMarkdown } from '$ai-chat/markdown.ts';
  import type { Chat } from './chat.svelte';
  import ChatQuestion from './ChatQuestion.svelte';
  import { codeAction, type InsertMode } from './insert';
  import { shouldFollowBottom, type ScrollMetrics } from '$ai-chat/scroll.ts';

  let {
    chat,
    assistant,
    onInsert,
    onOpenLink
  }: {
    chat: Chat;
    /** AI の発言に付ける名前。 */
    assistant: string;
    onInsert: (text: string, mode: InsertMode) => void;
    onOpenLink: (url: string) => void;
  } = $props();

  let log = $state<HTMLElement>();
  // 新しい出力で末尾へスクロールするか (scroll.ts)。利用者が上へ動かしたら止め、末尾に戻ったら再開する。
  let following = true;
  let last: ScrollMetrics = { scrollTop: 0, scrollHeight: 0, clientHeight: 0 };

  function metrics(): ScrollMetrics {
    return { scrollTop: log?.scrollTop ?? 0, scrollHeight: log?.scrollHeight ?? 0, clientHeight: log?.clientHeight ?? 0 };
  }

  function scrolled() {
    const now = metrics();
    following = shouldFollowBottom(following, last, now);
    last = now;
  }

  /** 自分が送った時は、上へ動かしていても末尾に戻す。 */
  export function follow() {
    following = true;
  }

  $effect(() => {
    void chat.revision;
    if (!log || !following) return;
    log.scrollTop = log.scrollHeight;
    // スクロールのイベントはフレームごとにまとめられる。動かした先を覚えておき、同じフレームの中で
    // 利用者が上へ動かしたのを見逃さない。
    last = metrics();
  });

  function clicked(event: MouseEvent) {
    if (handleCopyClick(event)) return;
    const action = codeAction(event);
    if (action) {
      event.preventDefault();
      onInsert(action.text, action.mode);
      return;
    }
    const href = (event.target as Element).closest(`[${LINK_ATTRIBUTE}]`)?.getAttribute(LINK_ATTRIBUTE);
    if (href && isExternalLink(href)) {
      event.preventDefault();
      onOpenLink(href);
    }
  }

  const actionClass =
    'rounded border border-gray-300 bg-white px-1.5 text-xs text-gray-600 hover:bg-neutral-100 dark:border-gray-600 dark:bg-neutral-800 dark:text-gray-300 dark:hover:bg-neutral-700';
</script>

<!-- クリックは、Markdown の中のボタンとリンクをまとめて受けるためのもの。キーボードでは、中のボタンそのものが押せる。 -->
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div
  bind:this={log}
  class="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto px-3 py-2"
  aria-label="AI との会話"
  data-annotate="chat-log"
  onscroll={scrolled}
  onclick={clicked}
>
  {#each chat.items as item, index (index)}
    {#if item.kind === 'user'}
      <article class="flex flex-col gap-0.5" data-annotate="chat-item-user">
        <span class="text-xs text-gray-500 dark:text-gray-400">あなた</span>
        <p class="rounded bg-indigo-50 px-2 py-1 whitespace-pre-wrap dark:bg-indigo-950">{item.text}</p>
      </article>
    {:else if item.kind === 'text'}
      <article class="flex flex-col gap-0.5" data-annotate="chat-item-text">
        <span class="text-xs text-gray-500 dark:text-gray-400">{assistant}</span>
        <div class="chat-markdown">{@html renderMarkdown(item.text)}</div>
        {#if !item.streaming && item.text}
          <div class="flex gap-1">
            <button
              type="button"
              class={actionClass}
              data-annotate="button-chat-insert-message"
              title="この答えの全文を、エディターのカーソルの位置に挿入"
              onclick={() => onInsert(item.text, 'insert')}>全文を挿入</button
            >
            <button
              type="button"
              class={actionClass}
              data-annotate="button-chat-replace-message"
              title="エディターの全文を、この答えの全文で置き換え"
              onclick={() => onInsert(item.text, 'replace')}>全文で置換</button
            >
          </div>
        {/if}
      </article>
    {:else if item.kind === 'thinking'}
      {#if chat.thinking(item)}
        <p class="chat-thinking text-gray-500 dark:text-gray-400" role="status">考えています…</p>
      {/if}
    {:else if item.kind === 'tool_use'}
      <details class="rounded border border-gray-200 px-2 py-1 text-xs dark:border-gray-700" data-annotate="chat-item-tool">
        <summary class={item.isError ? 'text-red-600 dark:text-red-400' : 'text-gray-600 dark:text-gray-300'}>
          {item.name}{item.isError ? ' · 失敗' : item.result === null ? ' · 実行中' : ''}
        </summary>
        <pre class="overflow-x-auto whitespace-pre-wrap">{JSON.stringify(item.input, null, 2)}
{item.result ?? ''}</pre>
      </details>
    {:else if item.kind === 'permission'}
      <article
        class="flex flex-col gap-1 rounded border border-amber-400 p-2 dark:border-amber-600"
        data-annotate="chat-item-permission"
      >
        <strong>許可の確認: {item.toolName}</strong>
        {#if item.description}<p class="whitespace-pre-wrap">{item.description}</p>{/if}
        <pre class="overflow-x-auto text-xs whitespace-pre-wrap">{JSON.stringify(item.input, null, 2)}</pre>
        {#if item.decision}
          <p class="text-gray-500 dark:text-gray-400">{item.decision === 'allow' ? '許可しました' : '拒否しました'}</p>
        {:else}
          <div class="flex gap-2">
            <button
              type="button"
              data-annotate="button-chat-permission-allow"
              class="rounded bg-indigo-600 px-3 py-0.5 text-white hover:bg-indigo-700"
              onclick={() => chat.respondPermission(item, 'allow')}>許可</button
            >
            <button
              type="button"
              data-annotate="button-chat-permission-deny"
              class="rounded border border-gray-300 bg-white px-3 py-0.5 hover:bg-neutral-100 dark:border-gray-600 dark:bg-neutral-800 dark:hover:bg-neutral-700"
              onclick={() => chat.respondPermission(item, 'deny')}>拒否</button
            >
          </div>
        {/if}
      </article>
    {:else if item.kind === 'question'}
      <ChatQuestion {item} onAnswer={(answers) => chat.answerQuestion(item, answers)} />
    {:else if item.kind === 'result'}
      <small class="text-gray-400 dark:text-gray-500">{item.summary}</small>
    {:else}
      <p
        class="text-xs whitespace-pre-wrap {item.level === 'error'
          ? 'text-red-600 dark:text-red-400'
          : 'text-gray-500 dark:text-gray-400'}"
      >
        {item.text}
      </p>
    {/if}
  {:else}
    <p class="text-gray-500 dark:text-gray-400">
      エディターの文章について、AI に相談できます。答えの中のコードブロックは、ボタンでエディターに入れられます。
    </p>
  {/each}
</div>

<style>
  .chat-thinking {
    animation: chat-pulse 1.4s ease-in-out infinite;
  }

  @keyframes chat-pulse {
    50% {
      opacity: 0.4;
    }
  }

  /* 答えの Markdown は HTML の文字列で入れるので、Svelte の範囲付きのセレクターが届かない。 */
  .chat-markdown {
    overflow-wrap: anywhere;
  }

  .chat-markdown :global(:is(p, ul, ol, blockquote, table, .details, .code-block)) {
    margin: 0.4em 0;
  }

  .chat-markdown :global(:is(ul, ol)) {
    padding-left: 1.4em;
  }

  .chat-markdown :global(ul) {
    list-style: disc;
  }

  .chat-markdown :global(ol) {
    list-style: decimal;
  }

  .chat-markdown :global(:is(h1, h2, h3, h4, h5, h6)) {
    margin: 0.6em 0 0.3em;
    font-weight: 700;
  }

  .chat-markdown :global(a) {
    color: var(--chat-link);
    text-decoration: underline;
    cursor: pointer;
  }

  .chat-markdown :global(blockquote) {
    border-left: 3px solid var(--chat-border);
    padding-left: 0.6em;
    color: var(--chat-muted);
  }

  .chat-markdown :global(code) {
    border-radius: 3px;
    background: var(--chat-code);
    padding: 0 0.25em;
    font-family: ui-monospace, monospace;
    font-size: 0.92em;
  }

  .chat-markdown :global(pre) {
    overflow-x: auto;
    border-radius: 4px;
    background: var(--chat-code);
    padding: 0.5em 0.6em;
  }

  .chat-markdown :global(pre code) {
    background: none;
    padding: 0;
    white-space: pre-wrap;
  }

  .chat-markdown :global(:is(th, td)) {
    border: 1px solid var(--chat-border);
    padding: 0.15em 0.5em;
  }

  .chat-markdown :global(.details) {
    border: 1px solid var(--chat-border);
    border-radius: 4px;
    padding: 0.3em 0.6em;
  }

  .chat-markdown :global(.details > .summary) {
    font-weight: 700;
  }

  /* コードブロックの下に、コピーとエディターに入れるボタンを右寄せで並べる。 */
  .chat-markdown :global(.code-block) {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.25em;
  }

  .chat-markdown :global(.code-block > pre) {
    flex: 0 0 100%;
    box-sizing: border-box;
    margin: 0;
  }

  .chat-markdown :global(.code-block > button) {
    border: 1px solid var(--chat-border);
    border-radius: 4px;
    padding: 0 0.4em;
    color: var(--chat-muted);
    font-size: 0.75rem;
    line-height: 1.5;
  }

  .chat-markdown :global(.code-block > button:hover) {
    background: var(--chat-code);
  }

  /* ボタンの中身は空にしてある (選択してコピーした文章に混ざらないように)。ラベルはここで描く。 */
  .chat-markdown :global(.copy-code::before) {
    content: 'コピー';
  }

  .chat-markdown :global(.copy-code.copied::before) {
    content: 'コピーしました';
  }

  .chat-markdown :global(.insert-code::before) {
    content: '挿入';
  }

  .chat-markdown :global(.replace-code::before) {
    content: '全文を置換';
  }
</style>
