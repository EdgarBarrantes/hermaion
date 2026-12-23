// The ordinary shop: pages, API, assets and protocol features that make traffic look real.
import { createHash, randomBytes } from 'node:crypto';
import { esc, json, page, progress, redirect, send, multipart, cookies } from './http.mjs';
import { learnRoutes } from './learn.mjs';
import { ASSETS } from './assets.mjs';
import { EXERCISES } from './exercises.mjs';
import { reset, state } from './state.mjs';

export function sessionUser(ctx) {
  const id = state.sessions.get(cookies(ctx.req).session);
  return id ? state.db.prepare('SELECT * FROM users WHERE id = ?').get(id) : null;
}

const DOWNLOAD = Buffer.alloc(5 * 1024 * 1024);
for (let i = 0; i < DOWNLOAD.length; i += 4) DOWNLOAD.writeUInt32LE(Math.imul(i, 0x9e3779b1) >>> 0, i);

const products = () => state.db.prepare('SELECT * FROM products ORDER BY id').all();

export const shopRoutes = [
  ...learnRoutes,
  ['GET', '/', (ctx) => page(ctx, 'Practice lab', `
<p class="warn"><strong>Deliberately vulnerable.</strong> A practice target for web security study. Loopback only.</p>
<p>Test accounts: <code>alice / wonderland</code>, <code>bob / builder</code>. Answer key and flags: <a href="/__lab">/__lab</a>. Start over: <code>POST /__reset</code>.</p>
<p>New to this? <a href="/learn">Learn the OWASP Top 10</a> takes these exercises one topic at a time. Solved so far: ${progress.size} of ${EXERCISES.length}.</p>
<table><tr><th>Exercise</th><th>Where</th><th>Weakness</th><th>OWASP</th><th>Hint</th></tr>
${EXERCISES.map((e) => `<tr id="${e.id}"><td>${progress.has(e.id) ? '&#10003; ' : ''}${esc(e.title)}</td><td><a href="${esc(e.url)}">${esc(e.url)}</a></td><td>${esc(e.class)}</td><td><a href="/learn/${e.owasp}">${e.owasp}</a></td><td>${esc(e.hint)}</td></tr>`).join('\n')}
</table>`)],
  ['GET', '/__lab', (ctx) => json(ctx, 200, { name: 'hermaion-lab', exercises: EXERCISES })],
  ['GET', '/__progress', (ctx) => json(ctx, 200, { solved: [...progress], total: EXERCISES.length })],
  ['POST', '/__reset', (ctx) => { reset(); json(ctx, 200, { ok: true }); }],

  ['GET', '/shop', (ctx) => {
    ctx.res.setHeader('Set-Cookie', [
      'theme=light; Path=/',
      `visit=${randomBytes(8).toString('hex')}; Path=/; HttpOnly; Secure; SameSite=Strict`,
      'last_seen=shop; Path=/; SameSite=Lax',
    ]);
    page(ctx, 'Shop', `<p><img src="/static/hero.png" width="480" height="120" alt="Shop front"></p>
<p id="ticker">Waiting for the ticker...</p>
<form action="/products/search"><input name="q" placeholder="Search"> <button>Search</button></form>
<ul id="products"></ul>
<p><a href="/download/catalog.bin">Full catalogue (5 MB)</a> | <a href="/tools/ping?host=127.0.0.1">Ping tool</a> | <a href="/api/catalog/stream">Catalogue stream</a></p>`);
  }],
  ['GET', '/api/products', (ctx) => json(ctx, 200, { products: products() }, { 'Cache-Control': 'max-age=30' })],
  ['GET', /^\/products\/(\d+)$/, (ctx, m) => {
    const p = state.db.prepare('SELECT * FROM products WHERE id = ?').get(Number(m[1]));
    if (!p) return page(ctx, 'Not found', '<p>No such product.</p>', { status: 404 });
    page(ctx, p.name, `<p>${esc(p.description)}</p><p>Price: ${p.price}</p>`);
  }],
  ['POST', '/api/visit', (ctx) => { ctx.res.writeHead(204).end(); }],

  ['GET', '/home', (ctx) => redirect(ctx, '/shop')],
  ['GET', '/account/old', (ctx) => redirect(ctx, '/account', 301)],
  ['GET', /^\/static\/|^\/favicon\.ico$|^\/robots\.txt$/, (ctx) => {
    const asset = Object.hasOwn(ASSETS, ctx.path) ? ASSETS[ctx.path] : null;
    if (!asset) return send(ctx, 404, 'text/plain', 'no such file\n');
    send(ctx, 200, asset[0], asset[1], { 'Cache-Control': 'max-age=60' });
  }],

  ['GET', '/api/catalog/stream', async (ctx) => {
    ctx.res.writeHead(200, { 'Content-Type': 'application/x-ndjson' });
    for (const p of products()) {
      ctx.res.write(JSON.stringify(p) + '\n');
      await new Promise((done) => setTimeout(done, 20));
    }
    ctx.res.end();
  }],
  ['GET', '/events/ticker', (ctx) => {
    const limit = Number(ctx.query.get('count')) || Infinity;
    ctx.res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
    let n = 0;
    const tick = () => {
      n += 1;
      ctx.res.write(`id: ${n}\ndata: lanterns lit today: ${100 + n}\n\n`);
      if (n >= limit) ctx.res.end();
    };
    tick();
    if (n >= limit) return;
    const timer = setInterval(() => (ctx.res.writableEnded ? clearInterval(timer) : tick()), 1000);
    ctx.res.on('close', () => clearInterval(timer));
  }],
  ['GET', '/chat', (ctx) => page(ctx, 'Chat', '<div id="log"></div><form id="chat"><input id="say" autocomplete="off"> <button>Send</button></form>')],
  ['GET', '/download/catalog.bin', (ctx) => send(ctx, 200, 'application/octet-stream', DOWNLOAD,
    { 'Content-Disposition': 'attachment; filename="catalog.bin"' })],
  ['GET', '/slow', (ctx) => {
    const timer = setTimeout(() => json(ctx, 200, { waited_ms: 2000 }), 2000);
    ctx.res.on('close', () => clearTimeout(timer));
  }],
  ['GET', '/debug/crash', (ctx) => json(ctx, 500, { error: 'the loom jammed' })],

  ['GET', '/upload', (ctx) => page(ctx, 'Upload a photo', '<form method="post" action="/upload" enctype="multipart/form-data"><input name="caption" placeholder="Caption"><br><input type="file" name="photo"><br><button>Upload</button></form>')],
  ['POST', '/upload', (ctx) => {
    const parts = multipart(ctx);
    if (!parts) return json(ctx, 400, { error: 'expected multipart/form-data' });
    // Reported and forgotten: uploads are never written anywhere.
    json(ctx, 200, {
      parts: parts.map((p) => ({ name: p.name, filename: p.filename, type: p.type, size: p.data.length,
        sha256: createHash('sha256').update(p.data).digest('hex') })),
    });
  }],
];
