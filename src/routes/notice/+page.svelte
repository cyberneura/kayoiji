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

<!--
  ウインドウの角は、Rust の側 (`secure_input.rs` の `RADIUS`) が同じ丸みで切り抜く。枠の外に残る角の境目に
  WebView の背景の色が出ないように、外側を枠と同じ色にしておく。
-->
<div class="h-screen bg-amber-400 dark:bg-amber-600">
  <main
    data-annotate="secure-input-notice"
    class="flex h-full flex-col justify-center gap-1 rounded-xl border border-amber-400 bg-amber-50 px-3 text-xs text-gray-900 dark:border-amber-600 dark:bg-amber-950 dark:text-gray-100"
  >
    <p class="truncate font-medium">セキュア入力がオンで、日本語入力に切り替えられません</p>
    <p class="truncate">オンになった時に前面にあったアプリ: {app}</p>
    <p class="truncate">そのアプリでパスワード欄の外をクリックすると、戻ることがあります</p>
    <p class="truncate">Kayoiji を /Library/Input Methods に入れ直してください</p>
  </main>
</div>
