import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import type { IncomingMessage, ServerResponse } from 'node:http';

/** True for a request from no web page at all, or from a page this dev server served. */
function ownPage(req: IncomingMessage): boolean {
  const { origin, host = '' } = req.headers;
  // A loopback name only: any other could be rebound to point here.
  if (!/^(127\.0\.0\.1|localhost|\[::1\])(:\d+)?$/.test(host)) return false;
  return origin === undefined || origin === `http://${host}`;
}

/**
 * The backend only answers its own Origin, so ours is swapped for that one. A foreign Origin
 * is refused here, or any web page could read the events stream through the dev server.
 */
function guard(backendOrigin: string) {
  return (req: IncomingMessage, res?: ServerResponse) => {
    if (ownPage(req)) {
      if (req.headers.origin !== undefined) req.headers.origin = backendOrigin;
      return;
    }
    // Returning a string after answering stops Vite from proxying the request.
    if (res) res.writeHead(403).end();
    else req.socket.end('HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n');
    return req.url;
  };
}

export default defineConfig(async ({ command }) => {
  const plugins = [svelte()];
  const mock = command === 'serve' && process.env.VITE_MOCK === '1';
  // The mock is imported only by the dev server, so no production bundle can contain it.
  if (mock) plugins.push((await import('./mock/plugin.ts')).mockBackend() as never);
  const backend = process.env.HERMAION_APP ?? '127.0.0.1:9081';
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
              bypass: guard(`http://${backend}`),
            },
          },
    },
    build: { target: 'es2023', chunkSizeWarningLimit: 900, assetsInlineLimit: 0 },
  };
});
