import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

export default defineConfig(async ({ command }) => {
  const plugins = [svelte()];
  const mock = command === 'serve' && process.env.VITE_MOCK === '1';
  // The mock is imported only by the dev server, so no production bundle can contain it.
  if (mock) plugins.push((await import('./mock/plugin.ts')).mockBackend() as never);
  const backend = process.env.HERMES_APP ?? '127.0.0.1:9081';
  return {
    plugins,
    server: {
      host: '127.0.0.1',
      proxy: mock
        ? undefined
        : {
            '/api': {
              target: `http://${backend}`,
              ws: true,
              changeOrigin: true,
              headers: { origin: `http://${backend}` },
            },
          },
    },
    build: { target: 'es2023', chunkSizeWarningLimit: 900, assetsInlineLimit: 0 },
  };
});
