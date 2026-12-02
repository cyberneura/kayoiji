<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onMount, tick } from 'svelte';

  /** セキュア入力がオンになった時に前面にあったアプリの名前。 */
  let app = $state('');

  onMount(() => {
    let stop = () => {};
    (async () => {
      stop = await listen<string>('secure-input', async (event) => {
        app = event.payload;
        // 名前を描き終えてから、ウインドウを表示してもらう。
        await tick();
        await invoke('secure_input_notice_drawn', { name: event.payload });
      });
      // 知らせを受け取れるようになってから、今の内容を送ってもらう。
      await invoke('secure_input_notice_ready');
    })();
    return () => stop();
  });
</script>

<main
  data-annotate="secure-input-notice"
  class="flex h-screen flex-col justify-center gap-1 border border-amber-400 bg-amber-50 px-3 text-xs text-gray-900 dark:border-amber-600 dark:bg-amber-950 dark:text-gray-100"
>
  <p class="truncate font-medium">セキュア入力がオンで、日本語入力に切り替えられません</p>
  <p class="truncate">オンになった時に前面にあったアプリ: {app}</p>
  <p class="truncate">そのアプリのパスワード欄から出ると、戻ることがあります</p>
</main>
