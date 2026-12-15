<script lang="ts">
  // 候補ウインドウの案内の 1 項目。キーの名前と、そのキーでできること。
  let { key, label }: { key: string; label: string } = $props();
</script>

<span class="flex items-center gap-1">
  <kbd
    class="rounded bg-gray-200 px-1 py-px font-sans text-[0.6875rem] leading-4 text-gray-600 dark:bg-gray-700 dark:text-gray-300"
    >{key}</kbd
  >
  <span>{label}</span>
</span>
