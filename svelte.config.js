// Tauri には SSR を行う Node.js のサーバーが無いので、adapter-static で静的なファイルにする。
import adapter from "@sveltejs/adapter-static";
import { vitePreprocess } from "@sveltejs/vite-plugin-svelte";

/** @type {import('@sveltejs/kit').Config} */
const config = {
  preprocess: vitePreprocess(),
  kit: {
    adapter: adapter(),
    // テキストパッドのチャットのエンジン。git submodule で取り込む。
    alias: {
      "$ai-chat": "vendor/beckwell-ai-chat/src",
    },
  },
};

export default config;
