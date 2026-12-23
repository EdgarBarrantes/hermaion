// Dev server lets any web page read the live events stream.
import { createServer as createHttp, type IncomingMessage } from 'node:http';
import type { AddressInfo } from 'node:net';
import { createServer } from 'vite';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import WebSocket, { WebSocketServer } from 'ws';

const seen: (string | undefined)[] = [];
let origin = '';
let backendPort = 0;
// Like the real backend: only its own Origin, when one is sent, and X-Hermaion on every REST request.
const own = (req: IncomingMessage) => (seen.push(req.headers.origin), req.headers.origin === undefined || req.headers.origin === `http://127.0.0.1:${backendPort}`);
const backend = createHttp((req, res) => {
  res.statusCode = own(req) && req.headers['x-hermaion'] === '1' ? 200 : 403;
  res.end('{}');
});
const wss = new WebSocketServer({ noServer: true });
backend.on('upgrade', (req, socket, head) => {
  if (!own(req)) return socket.end('HTTP/1.1 403 Forbidden\r\n\r\n');
  wss.handleUpgrade(req, socket, head, (ws) => ws.send('secret frame'));
});

let vite: Awaited<ReturnType<typeof createServer>>;
beforeAll(async () => {
  await new Promise<void>((r) => backend.listen(0, '127.0.0.1', r));
  backendPort = (backend.address() as AddressInfo).port;
  process.env.HERMAION_APP = `127.0.0.1:${backendPort}`;
  delete process.env.VITE_MOCK;
  vite = await createServer({ configFile: new URL('../vite.config.ts', import.meta.url).pathname, root: new URL('..', import.meta.url).pathname, logLevel: 'silent', server: { port: 0, hmr: false } });
  await vite.listen();
  origin = `http://127.0.0.1:${(vite.httpServer!.address() as AddressInfo).port}`;
}, 30_000);
afterAll(async () => {
  await vite?.close();
  wss.clients.forEach((c) => c.terminate());
  backend.close();
});

const upgrade = (headers: Record<string, string>) =>
  new Promise<string>((resolve) => {
    const ws = new WebSocket(origin.replace('http', 'ws') + '/api/events', { headers });
    ws.on('message', (m) => (resolve(String(m)), ws.close()));
    ws.on('unexpected-response', (req, res) => (resolve(String(res.statusCode)), req.destroy()));
    ws.on('error', (e) => resolve(e.message));
  });

describe('dev proxy', () => {
  it('refuses a foreign Origin on the events socket', async () => {
    seen.length = 0;
    expect(await upgrade({ origin: 'http://evil.example' })).toBe('403');
    expect(await upgrade({ origin: 'http://127.0.0.1:3000' })).toBe('403');
    expect(await upgrade({ origin: 'null' })).toBe('403');
    expect(seen).toEqual([]);
  });
  it('refuses a rebound Host', async () => {
    expect(await upgrade({ host: 'evil.example', origin: 'http://evil.example' })).toBe('403');
  });
  it('accepts its own Origin, and no Origin', async () => {
    expect(await upgrade({ origin })).toBe('secret frame');
    expect(await upgrade({})).toBe('secret frame');
  });
  it('does the same for the REST routes', async () => {
    const status = async (headers: Record<string, string>, method = 'GET') => (await fetch(origin + '/api/status', { method, headers })).status;
    expect(await status({ origin: 'http://evil.example' })).toBe(403);
    expect(await status({ origin: 'http://evil.example' }, 'POST')).toBe(403);
    expect(await status({ origin, 'x-hermaion': '1' }, 'POST')).toBe(200);
    expect(await status({ 'x-hermaion': '1' })).toBe(200);
    expect(await status({})).toBe(403);
  });
});
