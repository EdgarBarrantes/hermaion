// The request handler: Host check, body, then the shop routes and the exercise routes.
import { fields, readBody, json, page } from './http.mjs';
import { shopRoutes } from './shop.mjs';
import { vulnRoutes } from './vulns.mjs';
import { state } from './state.mjs';

const LOOPBACK_HOST = /^(localhost|127\.0\.0\.1|\[::1\])(:\d{1,5})?$/i;

/** Refuses anything not addressed to a loopback name (DNS rebinding, proxies, absolute-form). */
export function hostAllowed(req) {
  return LOOPBACK_HOST.test(req.headers.host ?? '') && (req.url.startsWith('/') || req.url === '*');
}

const routes = [...shopRoutes, ...vulnRoutes];

export async function handle(req, res) {
  const ctx = { req, res, body: Buffer.alloc(0) };
  try {
    if (!hostAllowed(req)) {
      res.writeHead(421, { 'Content-Type': 'text/plain', Connection: 'close' });
      return res.end('This lab only answers to localhost, 127.0.0.1 or [::1].\n');
    }
    // Split by hand: new URL() would normalise the path the tester sent.
    const at = req.url.indexOf('?');
    ctx.path = at === -1 ? req.url : req.url.slice(0, at);
    ctx.query = new URLSearchParams(at === -1 ? '' : req.url.slice(at + 1));
    ctx.body = await readBody(req);

    const method = req.method === 'HEAD' ? 'GET' : req.method;
    for (const [wanted, pattern, run] of routes) {
      if (wanted !== '*' && !wanted.split(' ').includes(method)) continue;
      const match = typeof pattern === 'string' ? (pattern === ctx.path ? [ctx.path] : null) : pattern.exec(ctx.path);
      if (match) return await run(ctx, match, fields, state);
    }
    page(ctx, 'Not found', '<p>Nothing lives at this address.</p>', { status: 404 });
  } catch (err) {
    if (res.headersSent) return res.destroy();
    const status = err.status ?? 500;
    json(ctx, status, { error: status === 500 ? 'internal error' : err.message });
  }
}
