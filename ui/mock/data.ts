// Generated traffic for the mock backend. Never imported by application code.
import type { Flow, FlowDetail, Message, Source, WsMessage } from '../src/lib/types';

let seed = 7;
export const rnd = () => ((seed = (seed * 48271) % 2147483647) / 2147483647);
export const int = (n: number) => Math.floor(rnd() * n);
export const pick = <T>(a: T[]): T => a[int(a.length)];

export const message = (head: string, body: Buffer = Buffer.alloc(0), encoding: string | null = null): Message => {
  const h = Buffer.from(head.replace(/\n/g, '\r\n') + '\r\n\r\n', 'utf8');
  return {
    raw_b64: Buffer.concat([h, body]).toString('base64'),
    head_len: h.length,
    body_len: body.length,
    truncated: false,
    content_encoding: encoding,
    decoded: encoding !== null,
  };
};

const HOSTS: { scheme: 'http' | 'https'; host: string; port: number; weight: number }[] = [
  { scheme: 'https', host: 'shop.lab.local', port: 443, weight: 8 },
  { scheme: 'https', host: 'api.shop.lab.local', port: 443, weight: 6 },
  { scheme: 'http', host: 'dvwa.lab.local', port: 8080, weight: 4 },
  { scheme: 'https', host: 'cdn.example.net', port: 443, weight: 3 },
  { scheme: 'https', host: 'chat.lab.local', port: 443, weight: 1 },
  { scheme: 'http', host: '127.0.0.1', port: 3000, weight: 2 },
];
const WEIGHTED = HOSTS.flatMap((h) => Array<typeof h>(h.weight).fill(h));
export const inScope = (host: string) => host.endsWith('lab.local') || host === '127.0.0.1';

const ROUTES: [method: string, path: () => string, mime: string][] = [
  ['GET', () => '/', 'html'],
  ['GET', () => '/login', 'html'],
  ['POST', () => '/login', 'html'],
  ['GET', () => `/products?id=${int(400)}&sort=price`, 'html'],
  ['GET', () => `/api/v1/users/${int(90)}`, 'json'],
  ['GET', () => `/api/v1/orders?page=${int(12)}`, 'json'],
  ['POST', () => '/api/v1/cart', 'json'],
  ['PUT', () => `/api/v1/profile/${int(90)}`, 'json'],
  ['DELETE', () => `/api/v1/cart/${int(40)}`, 'json'],
  ['OPTIONS', () => '/api/v1/cart', 'text'],
  ['GET', () => `/static/app.${int(20)}.js`, 'js'],
  ['GET', () => '/static/site.css', 'css'],
  ['GET', () => `/img/product-${int(60)}.png`, 'image'],
  ['GET', () => '/sitemap.xml', 'xml'],
  ['GET', () => `/admin/reports/${int(9)}/export`, 'binary'],
  ['GET', () => `/search?q=${pick(['boots', 'hat', "a'+or+1=1--", '<script>', 'coat'])}`, 'html'],
];

const STATUSES = [200, 200, 200, 200, 200, 200, 201, 204, 301, 302, 304, 400, 401, 403, 404, 404, 500, 503];

const CONTENT_TYPE: Record<string, string> = {
  html: 'text/html; charset=utf-8', json: 'application/json', js: 'application/javascript', css: 'text/css',
  image: 'image/png', xml: 'application/xml', text: 'text/plain', binary: 'application/octet-stream',
};

function bodyFor(mime: string, f: Flow): Buffer {
  if (f.status === 204 || f.status === 304 || f.method === 'HEAD') return Buffer.alloc(0);
  if (f.path === '/admin/reports/0/export') {
    // Large body to exercise truncation.
    const row = '{"sku":"A-1029","qty":3,"price":19.99,"note":"restock"},';
    return Buffer.from('[' + row.repeat(Math.ceil((5 * 1024 * 1024) / row.length)) + '{}]');
  }
  switch (mime) {
    case 'json':
      return Buffer.from(JSON.stringify({ ok: (f.status ?? 0) < 400, id: f.id, user: { name: pick(['ada', 'linus', 'grace']), role: pick(['user', 'admin']) }, items: Array.from({ length: 1 + int(6) }, (_, i) => ({ id: 100 + i, price: int(9000) / 100 })), trace: '9007199254740993' }));
    case 'html':
      return Buffer.from(`<!doctype html><html><head><meta charset="utf-8"><title>Lab shop</title><link rel="stylesheet" href="/static/site.css"></head><body><nav><a href="/">Home</a><a href="/login">Sign in</a></nav><main><h1>${f.status === 404 ? 'Not found' : 'Products'}</h1><form method="post" action="/login"><input type="hidden" name="csrf" value="${int(1e9).toString(16)}"><input name="username"><input name="password" type="password"><button>Sign in</button></form><!-- TODO remove debug flag --></main><script src="/static/app.1.js"></script></body></html>`);
    case 'js':
      return Buffer.from(`(function(){const API="/api/v1";async function cart(id){const r=await fetch(API+"/cart",{method:"POST",body:JSON.stringify({id})});return r.json()}window.cart=cart;})();\n`.repeat(3));
    case 'css':
      return Buffer.from('body { font-family: sans-serif; margin: 0 }\nnav a { padding: 8px }\n');
    case 'image':
      return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13]), Buffer.from(Array.from({ length: 600 }, () => int(256)))]);
    case 'binary':
      return Buffer.from(Array.from({ length: 2048 }, () => int(256)));
    case 'xml':
      return Buffer.from('<?xml version="1.0"?><urlset><url><loc>https://shop.lab.local/</loc></url></urlset>');
    default:
      return Buffer.from('ok\n');
  }
}

export type Stored = { flow: Flow; requestBody?: Buffer; detail?: FlowDetail; mime: string };

export function makeFlow(id: number, ts: number): Stored {
  const h = pick(WEIGHTED);
  const ws = h.host === 'chat.lab.local' && rnd() < 0.4;
  const [method, path, mime] = ws ? (['GET', () => `/socket?room=${int(5)}`, 'text'] as const) : pick(ROUTES);
  const failed = !ws && rnd() < 0.012;
  const status = failed ? null : ws ? 101 : method === 'OPTIONS' ? 204 : pick(STATUSES);
  const source: Source = rnd() < 0.95 ? 'proxy' : pick<Source>(['repeater', 'mcp']);
  const flow: Flow = {
    id, ts, source, method, scheme: h.scheme, host: h.host, port: h.port, path: path(),
    http_version: h.scheme === 'https' && rnd() < 0.4 ? '2' : '1.1',
    status, req_len: method === 'POST' || method === 'PUT' ? 40 + int(200) : 0,
    resp_len: null, mime: status === null || status === 204 ? null : mime,
    duration_ms: failed ? null : 3 + int(rnd() < 0.05 ? 3000 : 180),
    in_scope: inScope(h.host), is_websocket: ws, edited: rnd() < 0.02,
    error: failed ? pick(['connect: connection refused', 'tls: handshake failure', 'timeout after 30000 ms']) : null,
    comment: rnd() < 0.015 ? pick(['check IDOR here', 'reflected input', 'session cookie lacks HttpOnly']) : '',
    highlight: rnd() < 0.02 ? pick(['red', 'orange', 'yellow', 'green', 'blue', 'purple']) : null,
  };
  if (flow.path === '/admin/reports/0/export') flow.status = 200;
  if (status !== null && status !== 204 && status !== 304) {
    flow.resp_len = mime === 'image' ? 612 : mime === 'binary' ? 2048 : 80 + int(9000);
    if (flow.path === '/admin/reports/0/export') flow.resp_len = 5 * 1024 * 1024;
  }
  return { flow, mime };
}

export function requestMessage(s: Stored): Message {
  if (s.detail) return s.detail.request;
  const f = s.flow;
  const body = f.req_len
    ? Buffer.from(f.path === '/login' ? `username=alice&password=hunter2&csrf=${f.id.toString(16)}` : JSON.stringify({ id: f.id, qty: 1, note: 'gift' }))
    : Buffer.alloc(0);
  f.req_len = body.length;
  const lines = [
    `${f.method} ${f.path} HTTP/${f.http_version}`,
    `Host: ${f.host}${f.port === 80 || f.port === 443 ? '' : ':' + f.port}`,
    'User-Agent: Mozilla/5.0 (X11; Linux x86_64) Chrome/140.0',
    'Accept: */*',
    'Accept-Encoding: gzip, deflate, br',
    `Cookie: session=${(f.id * 2654435761).toString(16)}; theme=dark`,
  ];
  if (f.path.startsWith('/api/')) lines.push('Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMiIsInJvbGUiOiJ1c2VyIn0.c2lnbmF0dXJl');
  if (body.length) lines.push(`Content-Type: ${f.path === '/login' ? 'application/x-www-form-urlencoded' : 'application/json'}`, `Content-Length: ${body.length}`);
  return message(lines.join('\n'), body);
}

export function detailFor(s: Stored): FlowDetail {
  if (s.detail) return { ...s.detail, ...s.flow };
  const f = s.flow;
  const request = requestMessage(s);
  let response: Message | null = null;
  if (f.status !== null) {
    const body = f.is_websocket ? Buffer.alloc(0) : bodyFor(s.mime, f);
    f.resp_len = body.length;
    const gz = s.mime === 'html' && body.length > 0;
    response = message(
      [`HTTP/${f.http_version} ${f.status} ${({ 101: 'Switching Protocols', 200: 'OK', 201: 'Created', 204: 'No Content', 301: 'Moved Permanently', 302: 'Found', 404: 'Not Found', 500: 'Internal Server Error' } as Record<number, string>)[f.status] ?? ''}`,
        'Server: nginx/1.24.0', `Date: ${new Date(f.ts).toUTCString()}`, `Content-Type: ${CONTENT_TYPE[s.mime]}`,
        `Content-Length: ${body.length}`, ...(gz ? ['Content-Encoding: gzip'] : []),
        f.path === '/login' ? 'Set-Cookie: session=8f2a; Path=/' : 'Cache-Control: no-store'].join('\n'),
      body, gz ? 'gzip' : null,
    );
  }
  const original = f.edited ? message(Buffer.from(request.raw_b64, 'base64').subarray(0, request.head_len - 4).toString().replace(/\r\n/g, '\n').replace('Chrome/140.0', 'Chrome/139.0'), Buffer.from(request.raw_b64, 'base64').subarray(request.head_len)) : null;
  s.detail = {
    ...f, request, response, original_request: original, original_response: null,
    tls: f.scheme === 'https' ? { version: 'TLSv1.3', cipher: 'TLS13_AES_128_GCM_SHA256', verified: f.host === 'cdn.example.net' } : null,
    remote_addr: f.host === 'cdn.example.net' ? '203.0.113.20:443' : `127.0.0.1:${f.port}`,
  };
  return s.detail;
}

export function wsFrames(flowId: number, ts: number): WsMessage[] {
  const frames = Array.from({ length: 12 }, (_, i): WsMessage => {
    const out = i % 3 !== 2;
    const text = out ? JSON.stringify({ type: 'say', seq: i, text: pick(['hi', 'anyone there?', '<b>x</b>']) }) : JSON.stringify({ type: 'ack', seq: i });
    return { id: flowId * 1000 + i + 1, flow_id: flowId, ts: ts + i * 420, dir: out ? 'out' : 'in', opcode: i === 6 ? 'ping' : 'text', data_b64: Buffer.from(i === 6 ? '' : text).toString('base64'), len: i === 6 ? 0 : text.length, stored: i === 6 ? 0 : text.length };
  });
  const extra = (opcode: WsMessage['opcode'], text: string, len = text.length): WsMessage => ({ id: flowId * 1000 + frames.length + 1, flow_id: flowId, ts: ts + frames.length * 420, dir: 'in', opcode, data_b64: Buffer.from(text).toString('base64'), len, stored: text.length });
  frames.push(extra('text', 'recorded in part ' + 'x'.repeat(20_000), 3_000_000));
  frames.push(extra('other', 'reserved'));
  frames.push(extra('notice', 'recording stopped: this WebSocket reached its 64 MiB limit. Frames are still relayed.'));
  return frames;
}
