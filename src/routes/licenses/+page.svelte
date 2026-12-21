<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';

  let notices = $state('');

  onMount(async () => {
    try {
      notices = await invoke<string>('third_party_notices');
    } catch (error) {
      notices = `ライセンスの一覧を読めなかった: ${error}`;
    }
  });
</script>

<main class="flex h-screen flex-col bg-gray-50 text-gray-900 dark:bg-gray-900 dark:text-gray-100">
  <pre class="flex-1 overflow-auto p-4 font-mono text-xs whitespace-pre-wrap select-text">{notices}</pre>
</main>
