<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import { builtLine } from '$lib/built';
  import type { AppStatus } from '$lib/types';

  let status = $state<AppStatus>();

  const builtAt = $derived(status ? builtLine(new Date(status.built_at * 1000), status.built_zone) : '');

  async function showLicenses() {
    await invoke('show_third_party_licenses');
  }

  onMount(async () => {
    status = await invoke<AppStatus>('app_status');
  });
</script>

<main
  class="flex h-screen flex-col items-center justify-center gap-4 bg-gray-50 p-6 text-sm text-gray-900 dark:bg-gray-900 dark:text-gray-100"
>
  <header class="flex flex-col items-center gap-1">
    <h1 class="text-xl font-semibold">Kayoiji</h1>
    <span class="text-gray-500 dark:text-gray-400">通い路</span>
  </header>

  {#if status}
    <!-- バージョンとビルド日時は、間に何も挟まずに 2 行で出す (全デスクトップアプリ共通の書式)。 -->
    <div class="flex flex-col items-center select-text">
      <div>Version {status.version}</div>
      <div class="text-gray-500 dark:text-gray-400">{builtAt}</div>
    </div>
  {/if}

  <button
    type="button"
    class="rounded border border-gray-300 bg-white px-2 py-1 hover:bg-gray-100 dark:border-gray-600 dark:bg-gray-700 dark:hover:bg-gray-600"
    onclick={showLicenses}
  >
    Third-Party Licenses
  </button>
</main>
