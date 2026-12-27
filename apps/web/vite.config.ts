import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
export default defineConfig({
  plugins: [
    svelte({
      // Our own components always compile in runes mode. A component that
      // happens to use no rune would otherwise fall back to legacy mode, where
      // a write to imported state from inside an effect runs the effect again
      // without end.
      dynamicCompileOptions: ({ filename }) =>
        filename.includes('/node_modules/') ? undefined : { runes: true },
    }),
  ],
  server: { proxy: { '/api': 'http://127.0.0.1:8080' } },
});
