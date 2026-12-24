// The deliberately broken routes. Each block is one exercise.
import { createHmac, randomBytes, randomInt, timingSafeEqual } from 'node:crypto';
import { cookies, esc, json, page, redirect, send, solved } from './http.mjs';
import { state, STAFF, unsafeSelect, vfs } from './state.mjs';
import { fakeFetch, fakeShell, importXml } from './sim.mjs';
import { sessionUser } from './shop.mjs';
import { FLAGS } from './exercises.mjs';

const newId = () => randomBytes(12).toString('hex');
const executable = (s) =>
  /<\s*script\b|<\s*[a-z][^>]*[\s/"']on[a-z]+\s*=|<\s*(a|iframe|form|object|embed)\b[^>]*(href|src|action|data)\s*=\s*["']?\s*javascript:/i.test(s);
const flagNote = (ctx, id) => `<p class="warn">Solved: <code>${solved(ctx, id)}</code></p>`;

/** True when the Origin (or, without one, the Referer) is not this server. */
function foreign(req) {
  const from = req.headers.origin ?? req.headers.referer;
  if (from === undefined) return false;
  try {
    return new URL(from).host !== req.headers.host.toLowerCase();
  } catch {
    return true;
  }
}

function needUser(ctx) {
  const user = sessionUser(ctx);
  if (!user) json(ctx, 401, { error: 'log in first (POST /login)' });
  return user;
}

const form = (action, inputs, button) =>
  `<form method="post" action="${action}">${inputs.map((n) => `<p><input name="${n}" placeholder="${n}"${n === 'password' ? ' type="password"' : ''}></p>`).join('')}<button>${button}</button></form>`;

function startSession(ctx, user) {
  const sid = newId();
  state.sessions.set(sid, user.id);
  ctx.res.setHeader('Set-Cookie', [
    `session=${sid}; Path=/; HttpOnly`,
    `acct=${Buffer.from('role=user').toString('base64')}; Path=/`,
  ]);
}

/** The audit log. The flaw of log-forging: what the visitor typed goes in as it is. */
function audit(event, username) {
  if (state.audit.length >= 200) state.audit.shift();
  state.audit.push(`${new Date().toISOString()} ${event} user=${username}`);
}

// sqli-login
function login(ctx, _m, fields) {
  const { username = '', password = '' } = fields(ctx);
  const api = ctx.path === '/api/login';
  const fail = (status, message) => api ? json(ctx, status, { error: message })
    : page(ctx, 'Log in', `<p>${esc(message)}</p>${form('/login', ['username', 'password'], 'Log in')}`, { status });
  if (String(username).length > 300 || String(password).length > 300) return fail(400, 'too long');
  let user;
  try {
    [user] = unsafeSelect(`SELECT * FROM users WHERE username = '${username}' AND password = '${password}'`, 1);
  } catch (err) {
    return fail(500, `SQL error: ${err.message}`);
  }
  if (!user || typeof user.id !== 'number') {
    audit('login failed', username);
    return fail(401, 'Wrong username or password.');
  }
  audit('login ok', user.username);
  startSession(ctx, user);
  const injected = user.username !== username || user.password !== password;
  const flag = injected ? solved(ctx, 'sqli-login') : undefined;
  if (api) return json(ctx, 200, { ok: true, user: user.username, flag });
  if (injected) return page(ctx, 'Logged in', `<p>Hello ${esc(user.username)}.</p><p class="warn">Solved: <code>${flag}</code></p>`);
  redirect(ctx, '/account');
}

// sqli-union
function search(ctx) {
  const q = ctx.query.get('q') ?? '';
  let rows = [];
  let error = '';
  if (q.length > 300) error = 'search too long';
  else {
    try {
      rows = unsafeSelect(`SELECT id, name, description, price FROM products WHERE name LIKE '%${q}%'`);
    } catch (err) {
      error = `SQL error: ${err.message}`;
    }
  }
  const won = rows.some((r) => Object.values(r).some((v) => String(v).includes(FLAGS['sqli-union'])));
  page(ctx, 'Search', `<form><input name="q" value="${esc(q)}"> <button>Search</button></form>
${won ? flagNote(ctx, 'sqli-union') : ''}<p>${esc(error)}</p>
<table><tr><th>id</th><th>name</th><th>description</th><th>price</th></tr>
${rows.map((r) => `<tr>${['id', 'name', 'description', 'price'].map((c) => `<td>${esc(r[c])}</td>`).join('')}</tr>`).join('\n')}</table>`,
  { status: error ? 500 : 200 });
}

// jwt-weak and jwt-none
const JWT_SECRET = 'shop123';
const b64 = (v) => Buffer.from(JSON.stringify(v)).toString('base64url');
const hmac = (data) => createHmac('sha256', JWT_SECRET).update(data).digest('base64url');

function readJwt(ctx, allowNone) {
  const token = /^Bearer\s+(\S+)$/i.exec(ctx.req.headers.authorization ?? '')?.[1];
  const [h, p, s = ''] = token?.split('.') ?? [];
  try {
    const header = JSON.parse(Buffer.from(h, 'base64url'));
    const claims = JSON.parse(Buffer.from(p, 'base64url'));
    if (allowNone && String(header.alg).toLowerCase() === 'none') return { claims, alg: 'none' };
    const given = Buffer.from(s);
    const wanted = Buffer.from(hmac(`${h}.${p}`));
    if (header.alg !== 'HS256' || given.length !== wanted.length || !timingSafeEqual(given, wanted)) return null;
    return { claims, alg: 'HS256' };
  } catch {
    return null;
  }
}

function jwtRoute(ctx, id, allowNone) {
  const jwt = readJwt(ctx, allowNone);
  if (!jwt) return json(ctx, 401, { error: 'send a valid token as Authorization: Bearer <jwt>' });
  if (jwt.claims?.role !== 'admin') return json(ctx, 403, { error: 'admins only', you: jwt.claims });
  // Each endpoint rewards its own attack: a signed token for jwt-weak, an unsigned one for jwt-none.
  const won = allowNone ? jwt.alg === 'none' : true;
  json(ctx, 200, { report: 'sales are steady', flag: won ? solved(ctx, id) : undefined });
}

// staff login: user-enum, brute-force, otp
function staffLogin(ctx, _m, fields) {
  const { username = '', password = '' } = fields(ctx);
  if (!Object.hasOwn(STAFF, username)) return json(ctx, 401, { error: 'No staff account with that username.' });
  if (STAFF[username] !== password) {
    solved(ctx, 'user-enum');
    // Shorter than the other answer: length is the first thing a list of results is sorted by.
    return json(ctx, 401, { error: 'Incorrect password.' });
  }
  const id = newId();
  state.staffSessions.set(id, { username, otp: String(randomInt(10000)).padStart(4, '0') });
  json(ctx, 200, { ok: true, next: '/staff/otp', flag: solved(ctx, 'brute-force') },
    { 'Set-Cookie': `staff_pending=${id}; Path=/staff; HttpOnly` });
}

function staffOtp(ctx, _m, fields) {
  const pending = state.staffSessions.get(cookies(ctx.req).staff_pending);
  if (!pending) return json(ctx, 401, { error: 'log in at /staff/login first' });
  if (String(fields(ctx).code) !== pending.otp) return json(ctx, 401, { error: 'Wrong code.' });
  json(ctx, 200, { ok: true, welcome: pending.username, flag: solved(ctx, 'otp') });
}

// known-component: a made-up library. Its list of parts and its advisories are what a real one would publish.
const RECEIPT_PRESS = '3.1.0';
const COMPONENTS = [
  { name: 'loom-grid', version: '4.1.0' },
  { name: 'receipt-press', version: RECEIPT_PRESS },
  { name: 'thread-xml', version: '0.9.2' },
  { name: 'wick-cache', version: '2.0.3' },
];
const ADVISORIES = [
  { id: 'LAB-ADV-01', component: 'loom-grid', affected: 'before 4.0.2', fixed: '4.0.2', summary: 'Script in a column title runs in the page.' },
  { id: 'LAB-ADV-02', component: 'wick-cache', affected: '1.x', fixed: '2.0.0', summary: 'A cached page can be served to another visitor.' },
  { id: 'LAB-ADV-03', component: 'receipt-press', affected: 'before 3.1.4', fixed: '3.1.4',
    summary: 'A layout made for debugging was left in. Adding layout=debug to a request prints the settings of the server, secrets included.' },
  { id: 'LAB-ADV-04', component: 'thread-xml', affected: 'before 0.9.0', fixed: '0.9.0', summary: 'A deeply nested document exhausts memory.' },
];

function receipt(ctx) {
  const headers = { 'X-Powered-By': `receipt-press/${RECEIPT_PRESS}` };
  if (ctx.query.get('layout') === 'debug') {
    return json(ctx, 200, { component: 'receipt-press', settings: { paper: '80mm', signing_key: solved(ctx, 'known-component') } }, headers);
  }
  const text = (ctx.query.get('text') ?? '').slice(0, 500);
  send(ctx, 200, 'text/plain; charset=utf-8', `*** Lantern & Loom ***\n${text}\n`, headers);
}

// negative-order: every value is checked for its type, and no rule says what an order may be.
function checkout(ctx, _m, fields) {
  const user = needUser(ctx);
  if (!user) return;
  const input = fields(ctx);
  const quantity = Number(input.quantity);
  const product = state.db.prepare('SELECT * FROM products WHERE id = ?').get(Number(input.product) || 0);
  if (!product) return json(ctx, 400, { error: 'no such product' });
  if (!Number.isInteger(quantity) || Math.abs(quantity) > 1000) return json(ctx, 400, { error: 'quantity must be a whole number, 1000 at most' });
  const total = product.price * quantity;
  const credit = Number(user.credit) - total;
  if (!(credit >= 0)) return json(ctx, 402, { error: 'not enough credit', total, credit: user.credit });
  state.db.prepare('UPDATE users SET credit = ? WHERE id = ?').run(credit, user.id);
  json(ctx, 200, { ok: true, product: product.name, quantity, total, credit, flag: quantity < 0 ? solved(ctx, 'negative-order') : undefined });
}

// race-coupon: the check and the update are both right. Between them is a gap in which other requests pass the same check.
const COUPON = { code: 'LANTERN10', credit: 10 };
const COUPON_GAP_MS = 250; // Stands in for a slow payment service. Wide enough to win every time.

async function redeem(ctx, _m, fields) {
  const user = needUser(ctx);
  if (!user) return;
  if (String(fields(ctx).code ?? '').trim() !== COUPON.code) return json(ctx, 400, { error: 'no such coupon' });
  const { couponUses } = state;
  if (couponUses.has(user.id)) return json(ctx, 409, { error: 'you have already used this coupon' });
  await new Promise((done) => setTimeout(done, COUPON_GAP_MS));
  // Not part of the flaw: a request from before a reset must not spend the new coupon.
  if (state.couponUses !== couponUses) return json(ctx, 409, { error: 'the lab was reset, log in again' });
  const uses = (couponUses.get(user.id) ?? 0) + 1;
  couponUses.set(user.id, uses);
  state.db.prepare('UPDATE users SET credit = credit + ? WHERE id = ?').run(COUPON.credit, user.id);
  const { credit } = state.db.prepare('SELECT credit FROM users WHERE id = ?').get(user.id);
  json(ctx, 200, { ok: true, added: COUPON.credit, credit, times_used: uses, flag: uses > 1 ? solved(ctx, 'race-coupon') : undefined });
}

const PASSES = new Set([4021n, 7730n, 9154n]);

export const vulnRoutes = [
  ['GET', '/sbom.json', (ctx) => json(ctx, 200, { note: 'Components this shop is built from.', components: COMPONENTS })],
  ['GET', '/advisories', (ctx) => json(ctx, 200, { note: 'Published advisories. Made up, like the components.', advisories: ADVISORIES })],
  ['GET', '/tools/receipt', receipt],

  ['GET', '/checkout', (ctx) => {
    const user = sessionUser(ctx);
    if (!user) return redirect(ctx, '/login');
    const options = state.db.prepare('SELECT id, name, price FROM products ORDER BY id').all();
    page(ctx, 'Checkout', `<p>Your credit: ${esc(user.credit)}</p>
<form method="post" action="/checkout"><p><select name="product">${options.map((p) => `<option value="${p.id}">${esc(p.name)} (${p.price})</option>`).join('')}</select>
<input name="quantity" type="number" min="1" value="1"></p><button>Buy</button></form>`);
  }],
  ['POST', '/checkout', checkout],

  ['GET', '/coupon', (ctx) => {
    const user = sessionUser(ctx);
    if (!user) return redirect(ctx, '/login');
    const used = state.couponUses.has(user.id);
    page(ctx, 'Coupon', `<p>Your credit: ${esc(user.credit)}</p>
<p>A gift for every customer: the code <code>${COUPON.code}</code> adds ${COUPON.credit} to your credit. It works once per account.</p>
${used ? '<p>You have used your coupon. To practise again, put all lab data back and log in again:</p><form method="post" action="/__reset"><button>Reset the lab</button></form>' : ''}${form('/coupon', ['code'], 'Use coupon')}`);
  }],
  ['POST', '/coupon', redeem],

  // log-forging
  ['GET', '/audit/log', (ctx) => {
    const forged = state.audit.some((entry) => entry.split(/\r\n|\r|\n/).slice(1).some((line) => /^\d{4}-\d\d-\d\dT\S+ login ok user=\S/.test(line)));
    const note = forged ? `# solved: ${solved(ctx, 'log-forging')}\n` : '';
    send(ctx, 200, 'text/plain; charset=utf-8', `# customer logins, oldest first\n${note}${state.audit.map((entry) => `${entry}\n`).join('')}`);
  }],

  // fail-open
  ['GET', '/members/archive', (ctx) => {
    const pass = (ctx.query.get('pass') ?? '').slice(0, 100);
    let allowed = true;
    let broke = false;
    try {
      allowed = PASSES.has(BigInt(pass));
    } catch {
      broke = true; // The flaw: the check never gave an answer, and allowed is still true.
    }
    if (!allowed) return page(ctx, 'Archive', `<p>Pass ${esc(pass || '(none)')} is not on the list.</p>`, { status: 403 });
    page(ctx, 'Archive', `<p>Shelves of old pattern books.</p>${broke ? flagNote(ctx, 'fail-open') : ''}`);
  }],

  ['GET', '/login', (ctx) => page(ctx, 'Log in', `${form('/login', ['username', 'password'], 'Log in')}<p><a href="/password/forgot">Forgot your password?</a></p>`)],
  ['POST', '/login', login],
  ['POST', '/api/login', login],
  ['GET POST', '/logout', (ctx) => {
    state.sessions.delete(cookies(ctx.req).session);
    redirect(ctx, '/shop', 302, { 'Set-Cookie': 'session=; Path=/; Max-Age=0' });
  }],
  ['GET', '/account', (ctx) => {
    const user = sessionUser(ctx);
    if (!user) return redirect(ctx, '/login');
    page(ctx, 'Account', `<p>Signed in as ${esc(user.username)} (${esc(user.role)}). Email: ${esc(user.email)}</p>
<ul><li><a href="/account/email">Change email</a></li><li><a href="/api/orders/${user.id + 1000}">My order</a></li><li><a href="/api/profile">My profile (JSON)</a></li><li><a href="/members/lounge">Members lounge</a></li><li><a href="/checkout">Checkout</a></li><li><a href="/coupon">Coupon</a></li><li><a href="/mail/inbox">Inbox</a></li></ul>
${user.role === 'admin' ? '<p><a href="/admin/users">Admin: users</a></p>' : '<!-- admin menu: /admin/users -->'}`);
  }],

  ['GET', '/products/search', search],

  // xss-reflected
  ['GET', '/greet', (ctx) => {
    const name = ctx.query.get('name') ?? 'friend';
    page(ctx, 'Greeting', `<p>Hello, ${name}!</p>${executable(name) ? flagNote(ctx, 'xss-reflected') : ''}`);
  }],

  // xss-stored
  ['GET', '/comments', (ctx) => {
    const won = state.comments.some((c) => executable(c.text) || executable(c.author));
    page(ctx, 'Comments', `${state.comments.map((c) => `<p><strong>${c.author}</strong>: ${c.text}</p>`).join('\n')}
${won ? flagNote(ctx, 'xss-stored') : ''}
<form method="post" action="/comments"><p><input name="author" placeholder="author"></p><p><textarea name="text" placeholder="comment"></textarea></p><button>Post</button></form>`);
  }],
  ['POST', '/comments', (ctx, _m, fields) => {
    const { author = 'anonymous', text = '' } = fields(ctx);
    if (state.comments.length >= 100) state.comments.shift();
    state.comments.push({ author: String(author).slice(0, 200), text: String(text).slice(0, 2000) });
    redirect(ctx, '/comments', 303);
  }],

  // xss-dom: the flaw is in /static/welcome.js; the "reviewer" stands in for a victim opening the link.
  ['GET', '/welcome', (ctx) => page(ctx, 'Welcome', `<p id="hello"></p>
<p>Think this page can be abused? Send a link to our reviewer:</p>${form('/welcome/report', ['url'], 'Report')}`, { scripts: ['/static/welcome.js'] })],
  ['POST', '/welcome/report', (ctx, _m, fields) => {
    let hash = '';
    try {
      const url = new URL(String(fields(ctx).url), `http://${ctx.req.headers.host}`);
      if (url.pathname === '/welcome') hash = decodeURIComponent(url.hash.slice(1));
    } catch { /* a bad link solves nothing */ }
    // innerHTML does not run <script>, so a script tag alone does not count.
    const won = executable(hash.replace(/<\s*script\b[\s\S]*?(<\/\s*script\s*>|$)/gi, ''));
    json(ctx, won ? 200 : 400, won ? { reviewer: 'my browser just ran your code', flag: solved(ctx, 'xss-dom') }
      : { reviewer: 'nothing happened when I opened that' });
  }],

  // idor
  ['GET', /^\/api\/orders\/(\d+)$/, (ctx, m) => {
    const user = needUser(ctx);
    if (!user) return;
    const order = state.orders.get(Number(m[1]));
    if (!order) return json(ctx, 404, { error: 'no such order' });
    if (order.owner !== user.id && user.role !== 'admin') solved(ctx, 'idor');
    json(ctx, 200, order);
  }],

  // bfla
  ['GET', '/admin/users', (ctx) => {
    const user = needUser(ctx);
    if (!user) return;
    const rows = state.db.prepare('SELECT id, username, email, role FROM users ORDER BY id').all();
    page(ctx, 'All users', `${user.role !== 'admin' ? flagNote(ctx, 'bfla') : ''}<table>${rows.map((r) =>
      `<tr><td>${r.id}</td><td>${esc(r.username)}</td><td>${esc(r.email)}</td><td>${esc(r.role)}</td></tr>`).join('')}</table>`);
  }],

  ['GET', '/staff/login', (ctx) => page(ctx, 'Staff log in', form('/staff/login', ['username', 'password'], 'Log in'))],
  ['POST', '/staff/login', staffLogin],
  ['GET', '/staff/otp', (ctx) => page(ctx, 'One-time code', form('/staff/otp', ['code'], 'Verify'))],
  ['POST', '/staff/otp', staffOtp],

  // csrf
  ['GET', '/account/email', (ctx) => {
    const user = sessionUser(ctx);
    if (!user) return redirect(ctx, '/login');
    page(ctx, 'Change email', `<p>Current: ${esc(user.email)}</p>${form('/account/email', ['email'], 'Change')}`);
  }],
  ['POST', '/account/email', (ctx, _m, fields) => {
    const user = needUser(ctx);
    if (!user) return;
    const email = String(fields(ctx).email ?? '').slice(0, 200);
    if (!email.includes('@')) return json(ctx, 400, { error: 'that is not an email address' });
    state.db.prepare('UPDATE users SET email = ? WHERE id = ?').run(email, user.id);
    json(ctx, 200, { ok: true, email, flag: foreign(ctx.req) ? solved(ctx, 'csrf') : undefined });
  }],

  // open-redirect
  ['GET', '/out', (ctx) => {
    const target = ctx.query.get('url') ?? '/shop';
    // Printable ASCII only in the header: no response splitting.
    const location = target.replace(/[^\x21-\x7e]/g, (c) => encodeURIComponent(c));
    let away = false;
    try {
      away = new URL(target, `http://${ctx.req.headers.host}`).host !== ctx.req.headers.host.toLowerCase();
    } catch { /* not a URL */ }
    if (away) return send(ctx, 302, 'text/plain', `Leaving the shop. ${solved(ctx, 'open-redirect')}\n`, { Location: location });
    redirect(ctx, location);
  }],

  // traversal
  ['GET', '/files/view', (ctx) => {
    const name = ctx.query.get('name') ?? 'manual.txt';
    const full = vfs.resolve(`/var/shop/public/${name}`);
    const content = vfs.read(full);
    if (content === null) return send(ctx, 404, 'text/plain; charset=utf-8', `no such file: ${full}\n`);
    if (full === '/var/shop/private/flag.txt') solved(ctx, 'traversal');
    send(ctx, 200, 'text/plain; charset=utf-8', content);
  }],

  ['GET', '/api/token', (ctx) => {
    const user = needUser(ctx);
    if (!user) return;
    const data = `${b64({ alg: 'HS256', typ: 'JWT' })}.${b64({ sub: user.username, role: 'user' })}`;
    json(ctx, 200, { token: `${data}.${hmac(data)}` });
  }],
  ['GET', '/api/jwt/reports', (ctx) => jwtRoute(ctx, 'jwt-weak', false)],
  ['GET', '/api/jwt/preview', (ctx) => jwtRoute(ctx, 'jwt-none', true)],

  // cookie-role
  ['GET', '/members/lounge', (ctx) => {
    const claim = Buffer.from(cookies(ctx.req).acct?.replace(/%3D/gi, '=') ?? '', 'base64').toString();
    if (claim !== 'role=admin') return page(ctx, 'Members lounge', `<p>Sorry, ${esc(claim || 'stranger')} cannot come in.</p>`, { status: 403 });
    page(ctx, 'Members lounge', `<p>The good chairs.</p>${flagNote(ctx, 'cookie-role')}`);
  }],

  // mass-assignment
  ['GET POST PUT PATCH', '/api/profile', (ctx, _m, fields) => {
    const user = needUser(ctx);
    if (!user) return;
    let won = false;
    if (ctx.req.method !== 'GET' && ctx.req.method !== 'HEAD') {
      const input = fields(ctx);
      // Column names come from this fixed list; the flaw is that privileged ones are on it.
      for (const column of ['display_name', 'email', 'role', 'credit', 'is_verified']) {
        if (!Object.hasOwn(input, column)) continue;
        const value = String(input[column]).slice(0, 200);
        if (['role', 'credit', 'is_verified'].includes(column) && value !== String(user[column])) won = true;
        state.db.prepare(`UPDATE users SET ${column} = ? WHERE id = ?`).run(value, user.id);
      }
    }
    const { password: _hidden, ...profile } = sessionUser(ctx);
    json(ctx, 200, { ...profile, flag: won ? solved(ctx, 'mass-assignment') : undefined });
  }],

  // verbose-error
  ['GET', /^\/api\/products\/([^/]+)$/, (ctx, m) => {
    let raw = m[1];
    try { raw = decodeURIComponent(raw); } catch { /* keep as sent */ }
    if (!/^\d+$/.test(raw)) {
      const stack = new TypeError(`product id must be an integer, got ${JSON.stringify(raw.slice(0, 100))}`).stack;
      return json(ctx, 500, { error: 'unhandled exception', stack: stack.split('\n'),
        debug: { db: 'sqlite :memory:', table: 'products', build_secret: solved(ctx, 'verbose-error') } });
    }
    const p = state.db.prepare('SELECT * FROM products WHERE id = ?').get(Number(raw));
    json(ctx, p ? 200 : 404, p ?? { error: 'no such product' });
  }],

  // cors
  ['GET OPTIONS', '/api/account', (ctx) => {
    const { origin } = ctx.req.headers;
    if (origin) {
      ctx.res.setHeader('Access-Control-Allow-Origin', origin);
      ctx.res.setHeader('Access-Control-Allow-Credentials', 'true');
    }
    if (ctx.req.method === 'OPTIONS') return void ctx.res.writeHead(204, { 'Access-Control-Allow-Headers': 'Content-Type' }).end();
    const user = needUser(ctx);
    if (!user) return;
    json(ctx, 200, { username: user.username, email: user.email, api_key: `lab-${user.id}-not-a-real-key`,
      flag: origin && foreign(ctx.req) ? solved(ctx, 'cors') : undefined });
  }],

  // method-tamper
  ['*', '/admin/maintenance', (ctx) => {
    if (ctx.req.method === 'OPTIONS') return void ctx.res.writeHead(204, { Allow: 'GET, POST, OPTIONS' }).end();
    const user = needUser(ctx);
    if (!user) return;
    if (['GET', 'POST'].includes(ctx.req.method) && user.role !== 'admin') return json(ctx, 403, { error: 'admins only' });
    json(ctx, 200, { maintenance: 'the looms have been oiled', flag: user.role === 'admin' ? undefined : solved(ctx, 'method-tamper') });
  }],

  // reset-token
  ['GET', '/password/forgot', (ctx) => page(ctx, 'Forgot password', form('/password/forgot', ['username'], 'Send reset'))],
  ['POST', '/password/forgot', (ctx, _m, fields) => {
    const user = state.db.prepare('SELECT id FROM users WHERE username = ?').get(String(fields(ctx).username ?? ''));
    if (user) {
      const token = String(state.nextToken++);
      state.resetTokens.set(token, user.id);
      if (state.mail.length >= 200) state.mail.shift();
      state.mail.push({ to: user.id, subject: 'Password reset', body: `Your reset token is ${token}. Use it at /password/reset` });
    }
    json(ctx, 200, { ok: true, message: 'If that account exists, a token is in its inbox.' });
  }],
  ['GET', '/mail/inbox', (ctx) => {
    const user = needUser(ctx);
    if (user) json(ctx, 200, { messages: state.mail.filter((m) => m.to === user.id) });
  }],
  ['GET', '/password/reset', (ctx) => page(ctx, 'Reset password', form('/password/reset', ['token', 'password'], 'Reset'))],
  ['POST', '/password/reset', (ctx, _m, fields) => {
    const { token = '', password = '' } = fields(ctx);
    const id = state.resetTokens.get(String(token));
    if (!id) return json(ctx, 400, { error: 'unknown token' });
    if (!password) return json(ctx, 400, { error: 'choose a password' });
    state.resetTokens.delete(String(token));
    state.db.prepare('UPDATE users SET password = ? WHERE id = ?').run(String(password).slice(0, 200), id);
    const { username, role } = state.db.prepare('SELECT username, role FROM users WHERE id = ?').get(id);
    json(ctx, 200, { ok: true, account: username, flag: role === 'admin' ? solved(ctx, 'reset-token') : undefined });
  }],

  // xxe
  ['GET', '/api/stock/import', (ctx) => send(ctx, 200, 'text/plain; charset=utf-8',
    'POST XML here, for example:\n<stock><sku>LAN-1</sku><qty>3</qty></stock>\n')],
  ['POST', '/api/stock/import', (ctx) => {
    const imported = importXml(ctx.body.toString());
    if (imported.some((f) => f.value.includes(FLAGS.xxe))) solved(ctx, 'xxe');
    json(ctx, 200, { imported });
  }],

  // ssrf
  ['GET POST', /^\/(tools|api)\/fetch$/, (ctx, _m, fields) => {
    const url = ctx.req.method === 'POST' ? String(fields(ctx).url ?? '') : ctx.query.get('url') ?? '';
    const result = fakeFetch(url);
    if (result.body.includes(FLAGS.ssrf)) solved(ctx, 'ssrf');
    send(ctx, result.ok ? 200 : 502, 'text/plain; charset=utf-8', result.body);
  }],

  // cmdi
  ['GET POST', '/tools/ping', (ctx, _m, fields) => {
    const host = ctx.req.method === 'POST' ? String(fields(ctx).host ?? '') : ctx.query.get('host') ?? '127.0.0.1';
    const output = fakeShell(`ping -c 1 ${host.slice(0, 500)}`);
    if (output.includes(FLAGS.cmdi)) solved(ctx, 'cmdi');
    send(ctx, 200, 'text/plain; charset=utf-8', output);
  }],
];
