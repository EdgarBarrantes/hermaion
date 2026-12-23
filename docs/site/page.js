// The demo at the top, the copy buttons and the eye. No request ever leaves this page.
const $ = (id) => document.getElementById(id);
const USERS = [{ username: 'admin', password: null }, { username: 'alice', password: 'wonderland' }];

/* The login of the practice lab puts what you type straight into its SQL:
     WHERE username = '...' AND password = '...'
   This reads such a condition as a database would: strings, numbers, =, AND, OR and comments. */
function find(username, password) {
  const sql = `username = '${username}' AND password = '${password}'`;
  const tokens = [];
  for (let i = 0; i < sql.length; ) {
    const rest = sql.slice(i);
    const m = /^\s+/.exec(rest) ?? /^--[^\n]*/.exec(rest);
    if (m) { i += m[0].length; continue; }
    const t = /^'(?:[^']|'')*'/.exec(rest) ?? /^\d+/.exec(rest) ?? /^\w+/.exec(rest) ?? /^[=();]/.exec(rest);
    if (!t) throw new Error(rest[0] === "'" ? 'unrecognized token: a quote is never closed' : `near "${rest[0]}": syntax error`);
    tokens.push(t[0]);
    i += t[0].length;
    if (t[0] === ';') { tokens.pop(); break; }
  }
  let at = 0;
  const is = (word) => tokens[at]?.toUpperCase() === word && ++at;
  const wrong = () => { throw new Error(tokens[at] ? `near "${tokens[at]}": syntax error` : 'incomplete input'); };
  const value = () => {
    const t = tokens[at];
    if (!t || /^([=()]|and|or)$/i.test(t)) wrong();
    at++;
    if (t[0] === "'") return () => t.slice(1, -1).replaceAll("''", "'");
    if (/^\d/.test(t)) return () => Number(t);
    const name = t.toLowerCase();
    if (name === 'true' || name === 'false') return () => Number(name === 'true');
    if (!(name in USERS[0])) throw new Error(`no such column: ${t}`);
    return (row) => row[name];
  };
  const term = () => {
    if (is('(')) { const e = either(); if (!is(')')) wrong(); return e; }
    const a = value();
    if (!is('=')) return (row) => Number(a(row)) > 0;
    const b = value();
    return (row) => a(row) === b(row);
  };
  const both = () => { let a = term(); while (is('AND')) { const l = a, r = term(); a = (row) => l(row) && r(row); } return a; };
  const either = () => { let a = both(); while (is('OR')) { const l = a, r = both(); a = (row) => l(row) || r(row); } return a; };
  const where = either();
  if (at < tokens.length) wrong();
  return USERS.find(where);
}

function el(tag, text, cls) {
  const e = document.createElement(tag);
  e.textContent = text;
  if (cls) e.className = cls;
  return e;
}
function answer(status, ...parts) {
  const box = $('answer');
  box.replaceChildren(el('p', status, 'status'), ...parts);
  box.classList.remove('fresh');
  void box.offsetWidth;
  box.classList.add('fresh');
}

function hold(username, password) {
  const enc = (s) => encodeURIComponent(s).replaceAll('%20', '+');
  $('request').value = `POST /login HTTP/1.1\nHost: shop.lab\nContent-Type: application/x-www-form-urlencoded\n\nusername=${enc(username)}&password=${enc(password)}`;
  $('request').readOnly = false;
  $('forward').disabled = $('help').disabled = false;
  $('holdTitle').textContent = 'Held by Hermaion';
  $('demo').classList.remove('done');
  $('answer').replaceChildren(el('p', 'Nothing yet. The shop is still waiting for the request.', 'dim'));
}

function forward() {
  const raw = $('request').value;
  const gap = raw.indexOf('\n\n');
  const body = new URLSearchParams(gap < 0 ? '' : raw.slice(gap + 2).trim());
  const username = body.get('username') ?? '';
  const password = body.get('password') ?? '';
  $('request').readOnly = true;
  $('forward').disabled = $('help').disabled = true;
  $('holdTitle').textContent = 'Forwarded';
  $('demo').classList.add('done');
  const again = el('button', 'Hold it again', 'btn');
  again.type = 'button';
  again.onclick = () => { hold($('user').value, $('pass').value); $('request').focus(); };

  if (!/^POST \/login /.test(raw)) return answer('404 Not Found', el('p', 'The shop only knows POST /login here.'), again);
  if (!username) return answer('400 Bad Request', el('p', 'There is no username in the last line of the request.'), again);
  let user;
  try {
    user = find(username, password);
  } catch (e) {
    return answer('500 Internal Server Error', el('p', `SQL error: ${e.message}`), el('p', 'An error like this is good news: what you typed ended up inside the database query.'), again);
  }
  if (!user) return answer('401 Unauthorized', el('p', 'Wrong username or password.'), again);
  if (user.username === username && user.password === password) return answer('200 OK', el('p', `Hello ${user.username}. That was the right password, though. Get in without one.`), again);
  const real = el('a', 'Do it for real', 'btn primary');
  real.href = '#install';
  answer('200 OK', el('p', `Hello ${user.username}.`), el('p', 'FLAG{it-was-only-a-quote}', 'flag'),
    el('p', 'Your quote ended the name inside the database query, so the password was never checked. That is SQL injection.'), real);
}

$('login').onclick = () => { hold($('user').value, $('pass').value); $('request').focus(); };
$('forward').onclick = forward;
$('help').onclick = () => {
  const r = $('request');
  const gap = r.value.indexOf('\n\n');
  r.value = `${gap < 0 ? 'POST /login HTTP/1.1\nHost: shop.lab' : r.value.slice(0, gap)}\n\nusername=admin'--&password=x`;
  $('forward').focus();
};
$('request').onkeydown = (e) => {
  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !$('forward').disabled) { e.preventDefault(); forward(); }
};
// A browser may bring back what was typed before a reload.
hold('alice', 'guess');
$('user').value = 'alice';
$('pass').value = 'guess';

for (const b of document.querySelectorAll('[data-copy]')) b.onclick = async () => {
  const code = $(b.dataset.copy);
  try {
    await navigator.clipboard.writeText(code.textContent);
    b.textContent = 'Copied';
  } catch {
    getSelection().selectAllChildren(code);
    b.textContent = 'Press Ctrl+C';
  }
  setTimeout(() => (b.textContent = 'Copy'), 2000);
};

// The site stares back.
const eye = $('eye');
if (matchMedia('(hover: hover) and (prefers-reduced-motion: no-preference)').matches) {
  addEventListener('pointermove', (e) => {
    const r = eye.ownerSVGElement.getBoundingClientRect();
    if (r.bottom < 0 || r.top > innerHeight) return;
    const x = e.clientX - (r.left + r.width / 2), y = e.clientY - (r.top + r.height / 2), d = Math.hypot(x, y) || 1;
    const far = Math.min(1, d / 200);
    eye.setAttribute('transform', `translate(${((x / d) * 6 * far).toFixed(1)} ${((y / d) * 2 * far).toFixed(1)})`);
  }, { passive: true });
}
