<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onMount } from 'svelte';

  /** セキュア入力をオンにした時に前面にあったアプリの名前。 */
  let app = $state('');

  onMount(() => {
    const unlisten = listen<string>('secure-input', (event) => {
      app = event.payload;
    });
    // 知らせを受け取れるようになってから、今の内容を取りに行く。ウインドウは、この呼び出しで表示される。
    invoke<string | null>('secure_input_notice').then((name) => {
      if (name) app = name;
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  });
</script>

<main
  data-annotate="secure-input-notice"
  class="flex h-screen flex-col justify-center gap-1 border border-amber-400 bg-amber-50 px-3 text-xs text-gray-900 dark:border-amber-600 dark:bg-amber-950 dark:text-gray-100"
>
  <p class="truncate font-medium">セキュア入力がオンで、日本語入力に切り替えられません</p>
  <p class="truncate">{app} のパスワード欄からフォーカスを外すと戻ります</p>
</main>
