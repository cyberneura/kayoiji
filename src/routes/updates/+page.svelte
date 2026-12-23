<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';

  interface UpdateStatus {
    current_version: string;
    homebrew: boolean;
    latest: {
      version: string;
      update_available: boolean;
      download_url: string | null;
    } | null;
  }

  const brewCommand = 'brew upgrade --cask cyberneura/tap/kayoiji';
  const releasesUrl = 'https://github.com/cyberneura/kayoiji/releases';
  let status = $state<UpdateStatus>();
  let loading = $state(true);
  let copyResult = $state('');

  async function loadRelease() {
    loading = true;
    copyResult = '';
    try {
      status = await invoke<UpdateStatus>('update_status');
    } catch (error) {
      status = undefined;
      console.error(error);
    } finally {
      loading = false;
    }
  }

  async function copyCommand() {
    try {
      await navigator.clipboard.writeText(brewCommand);
      copyResult = 'コピーしました。';
    } catch {
      copyResult = 'コピーできませんでした。';
    }
  }

  onMount(() => {
    void loadRelease();
  });
</script>

<main class="flex min-h-screen flex-col gap-5 bg-gray-50 p-6 text-sm text-gray-900 dark:bg-gray-900 dark:text-gray-100">
  <div class="flex flex-col gap-3" aria-live="polite">
    <h1 class="text-lg font-semibold">
      {#if loading}
        更新を確認しています…
      {:else if !status?.latest}
        更新を確認できませんでした
      {:else if status.latest.update_available}
        新しいバージョンがあります
      {:else}
        利用できる更新はありません
      {/if}
    </h1>
    {#if status}
      <dl class="flex flex-col gap-1">
        <div class="flex items-baseline gap-4">
          <dt class="w-28 text-gray-600 dark:text-gray-400">現在のバージョン</dt>
          <dd class="font-medium tabular-nums">{status.current_version}</dd>
        </div>
        <div class="flex items-baseline gap-4">
          <dt class="w-28 text-gray-600 dark:text-gray-400">GitHub の最新版</dt>
          <dd class="font-medium tabular-nums">{status.latest?.version ?? '—'}</dd>
        </div>
      </dl>
    {/if}
  </div>

  {#if !loading && !status?.latest}
    <button
      type="button"
      class="self-start rounded border border-gray-300 bg-white px-2.5 py-1 hover:bg-gray-100 dark:border-gray-600 dark:bg-gray-800 dark:hover:bg-gray-700"
      data-annotate="button-retry-update"
      onclick={loadRelease}
    >
      再試行
    </button>
  {/if}

  {#if !loading}
    <div class="flex flex-col gap-3 border-t border-gray-200 pt-4 dark:border-gray-700">
      {#if status?.homebrew}
        <p>この Kayoiji は Homebrew でインストールされています。更新するには、以下のコマンドを実行してください。</p>
        <div class="flex flex-wrap items-center gap-2 rounded-md border border-gray-200 bg-white px-3 py-2 dark:border-gray-700 dark:bg-gray-800">
          <code class="flex-1 text-xs break-all select-text">{brewCommand}</code>
          <button
            type="button"
            class="rounded border border-gray-300 px-2.5 py-1 hover:bg-gray-100 dark:border-gray-600 dark:hover:bg-gray-700"
            data-annotate="button-copy-brew-command"
            onclick={copyCommand}
          >
            コピー
          </button>
        </div>
        {#if status.latest?.update_available}
          <p class="text-xs text-gray-600 dark:text-gray-400">GitHub の最新版が Homebrew に反映されるまで時間がかかることがあります。</p>
        {/if}
        <p role="status" class="text-xs text-gray-600 dark:text-gray-400">{copyResult}</p>
      {:else}
        <a
          class="self-start text-blue-700 underline underline-offset-2 dark:text-blue-300"
          href={releasesUrl}
          target="_blank"
          rel="noreferrer"
          data-annotate="link-github-releases"
        >
          GitHub のリリースページを開く
        </a>
        <a
          class="self-start text-blue-700 underline underline-offset-2 dark:text-blue-300"
          href={status?.latest?.download_url ?? `${releasesUrl}/latest`}
          target="_blank"
          rel="noreferrer"
          data-annotate="link-latest-download"
        >
          {status?.latest?.download_url ? 'macOS 版の最新版をダウンロード' : '最新版のダウンロードページを開く'}
        </a>
      {/if}
    </div>
  {/if}
</main>
