// Small request/response helpers shared by the routes.
import { gzipSync } from 'node:zlib';
import { FLAGS } from './exercises.mjs';

export const MAX_BODY = 2 * 1024 * 1024;

export const esc = (s) => String(s).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

export function send(ctx, status, type, body, headers = {}) {
  let data = Buffer.isBuffer(body) ? body : Buffer.from(body);
  const out = { 'Content-Type': type, ...headers };
  if (data.length > 200 && /^(text\/(html|css|javascript)|application\/json)/.test(type)
      && /\bgzip\b/.test(ctx.req.headers['accept-encoding'] ?? '')) {
    data = gzipSync(data);
    out['Content-Encoding'] = 'gzip';
    out.Vary = 'Accept-Encoding';
  }
  out['Content-Length'] = data.length;
  ctx.res.writeHead(status, out);
  ctx.res.end(ctx.req.method === 'HEAD' ? undefined : data);
}

export const json = (ctx, status, value, headers) =>
  send(ctx, status, 'application/json; charset=utf-8', JSON.stringify(value, null, 2) + '\n', headers);

export function page(ctx, title, body, { status = 200, headers = {}, scripts = ['/static/app.js'] } = {}) {
  send(ctx, status, 'text/html; charset=utf-8', `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${esc(title)} | Lantern &amp; Loom</title><link rel="stylesheet" href="/static/app.css"></head>
<body><header><img src="/static/logo.svg" alt=""><strong>Lantern &amp; Loom</strong>
<a href="/">Lab index</a><a href="/learn">Learn</a><a href="/shop">Shop</a><a href="/login">Log in</a><a href="/account">Account</a><a href="/comments">Comments</a><a href="/chat">Chat</a><a href="/upload">Upload</a></header>
<main><h1>${esc(title)}</h1>
${body}
</main>${scripts.map((s) => `<script src="${s}" defer></script>`).join('')}</body></html>
`, headers);
}

export function redirect(ctx, location, status = 302, headers = {}) {
  send(ctx, status, 'text/plain; charset=utf-8', `Redirecting to ${location}\n`, { Location: location, ...headers });
}

/** Ids solved since the lab started. Resetting the shop's data keeps them. */
export const progress = new Set();

/** Marks a response as a solved exercise: always in a header, and returned for use in the body. */
export function solved(ctx, id) {
  progress.add(id);
  ctx.res.setHeader('X-Lab-Flag', FLAGS[id]);
  return FLAGS[id];
}

export function cookies(req) {
  const jar = {};
  for (const part of (req.headers.cookie ?? '').split(';')) {
    const at = part.indexOf('=');
    if (at > 0) jar[part.slice(0, at).trim()] = part.slice(at + 1).trim();
  }
  return jar;
}

export function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    req.on('data', (chunk) => {
      size += chunk.length;
      if (size <= MAX_BODY) chunks.push(chunk);
    });
    req.on('end', () => size > MAX_BODY
      ? reject(Object.assign(new Error('body too large'), { status: 413 }))
      : resolve(Buffer.concat(chunks)));
    req.on('error', reject);
  });
}

/** JSON or form body as a flat object of values. */
export function fields(ctx) {
  const text = ctx.body.toString();
  if ((ctx.req.headers['content-type'] ?? '').includes('json')) {
    try {
      const value = JSON.parse(text);
      return value && typeof value === 'object' ? value : {};
    } catch {
      throw Object.assign(new Error('invalid JSON'), { status: 400 });
    }
  }
  return Object.fromEntries(new URLSearchParams(text));
}

export function multipart(ctx) {
  const m = /^multipart\/form-data;.*boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(ctx.req.headers['content-type'] ?? '');
  if (!m) return null;
  const boundary = Buffer.from(`--${m[1] ?? m[2]}`);
  const parts = [];
  let at = ctx.body.indexOf(boundary);
  while (at !== -1) {
    const start = at + boundary.length + 2;
    const next = ctx.body.indexOf(boundary, start);
    if (next === -1) break;
    const part = ctx.body.subarray(start, next - 2);
    const split = part.indexOf('\r\n\r\n');
    if (split !== -1) {
      const head = part.subarray(0, split).toString();
      parts.push({
        name: /\bname="([^"]*)"/.exec(head)?.[1] ?? '',
        filename: /\bfilename="([^"]*)"/.exec(head)?.[1] ?? null,
        type: /content-type:\s*([^\r\n]+)/i.exec(head)?.[1] ?? null,
        data: part.subarray(split + 4),
      });
    }
    at = next;
  }
  return parts;
}
