// The three exercises, the copy buttons and the eye. No request ever leaves this page.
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
function show(box, ...parts) {
  box.replaceChildren(...parts);
  box.classList.remove('fresh');
  void box.offsetWidth;
  box.classList.add('fresh');
}
function button(text, onclick, cls = 'btn') {
  const b = el('button', text, cls);
  b.type = 'button';
  b.onclick = onclick;
  return b;
}

// Which exercise is open is in the address, so that it can be linked to.
const tabs = [...document.querySelectorAll('.rounds a')];
function open(n) {
  tabs.forEach((a, i) => {
    if (i === n) a.setAttribute('aria-current', 'step');
    else a.removeAttribute('aria-current');
    $(`exercise-${i + 1}`).hidden = i !== n;
  });
}
function fromAddress() {
  const m = /^#exercise-([123])$/.exec(location.hash);
  if (!m) return;
  open(m[1] - 1);
  $('tour').scrollIntoView();
}
addEventListener('hashchange', fromAddress);
/** Ticks an exercise off, and gives the way on. */
function won(n) {
  tabs[n].classList.add('won');
  tabs[n].querySelector('[data-state]').textContent = ', solved';
  const next = tabs.findIndex((a) => !a.classList.contains('won'));
  const a = el('a', next < 0 ? 'All three found. Now for real' : `Next: ${['Intercept', 'Repeater', 'Intruder'][next]}`, 'btn primary');
  a.href = next < 0 ? '#install' : `#exercise-${next + 1}`;
  return a;
}

/* 1. Intercept */
const answer = (status, ...parts) => show($('answer'), el('p', status, 'status'), ...parts);
function hold(username, password) {
  const enc = (s) => encodeURIComponent(s).replaceAll('%20', '+');
  $('request').value = `POST /login HTTP/1.1\nHost: shop.lab\nContent-Type: application/x-www-form-urlencoded\n\nusername=${enc(username)}&password=${enc(password)}`;
  $('request').readOnly = false;
  $('forward').disabled = $('help').disabled = false;
  $('holdTitle').textContent = 'Held by Hermaion';
  $('demo').classList.remove('done');
  $('answer').replaceChildren(el('p', 'Nothing yet. The shop is still waiting for the request.', 'dim'));
}
function relogin() {
  hold($('user').value, $('pass').value);
  $('request').focus();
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
  const again = button('Hold it again', relogin);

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
  answer('200 OK', el('p', `Hello ${user.username}.`), el('p', 'FLAG{it-was-only-a-quote}', 'flag'),
    el('p', 'Your quote ended the name inside the database query, so the password was never checked. That is SQL injection.'), won(0));
}
$('login').onclick = relogin;
$('forward').onclick = forward;
$('help').onclick = () => {
  const r = $('request');
  const gap = r.value.indexOf('\n\n');
  r.value = `${gap < 0 ? 'POST /login HTTP/1.1\nHost: shop.lab' : r.value.slice(0, gap)}\n\nusername=admin'--&password=x`;
  $('forward').focus();
};

/* 2. Repeater */
const ORDERS = { 1001: ['morgan', 'Beeswax Candles'], 1002: ['alice', 'Brass Lantern'], 1003: ['robin', 'Wool Blanket'] };
const ORDER = 'GET /api/orders/1002 HTTP/1.1\nHost: shop.lab\nCookie: session=alice-7f3a\nAccept: application/json\n';
function send() {
  const raw = $('request2').value;
  const say = (status, ...parts) => show($('answer2'), el('p', status, 'status'), ...parts);
  $('demo2').classList.add('done');
  const id = /^GET \/api\/orders\/([^\s/?]+) HTTP\/1\.[01]\s*$/m.exec(raw.split('\n')[0])?.[1];
  if (id === undefined) return say('404 Not Found', el('p', 'The shop knows GET /api/orders/ and a number.'));
  if (!/^cookie:.*\bsession=alice-7f3a\b/im.test(raw)) return say('401 Unauthorized', el('p', 'Without the cookie, the shop does not know who you are. Put it back.'));
  const order = Object.hasOwn(ORDERS, id) && ORDERS[id];
  if (!order) return say('404 Not Found', el('p', 'There is no order with that number. They were given out one after the other.'));
  const json = el('pre', JSON.stringify({ id: Number(id), owner: order[0], item: order[1] }, null, 2));
  if (order[0] === 'alice') return say('200 OK', json, el('p', 'That is your own order. The number is in the first line of the request.'));
  say('200 OK', json, el('p', 'FLAG{not-your-lantern}', 'flag'), el('p', 'The shop checked that you are logged in, but not that the order is yours. That is broken access control.'), won(1));
}
$('send2').onclick = send;
$('help2').onclick = () => {
  $('request2').value = ORDER.replace('1002', '1001');
  $('send2').focus();
};

for (const [box, go, run] of [['request', 'forward', forward], ['request2', 'send2', send]]) $(box).onkeydown = (e) => {
  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !$(go).disabled) {
    e.preventDefault();
    run();
  }
};

/* 3. Intruder */
const WORDS = $('words').defaultValue;
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
$('attack').onclick = async () => {
  const words = $('words').value.split('\n').map((w) => w.trim()).filter(Boolean).slice(0, 10);
  const box = $('answer3');
  $('demo3').classList.remove('done');
  if (!words.length) return show(box, el('p', 'Put at least one word in the list, one on each line.'));
  $('attack').disabled = true;
  const list = el('ul', '', 'rows');
  const said = el('p', 'Sending...', 'dim');
  // The lines are not read out one by one: the sentence above them says when it is done.
  show(box, said, list);
  list.setAttribute('aria-live', 'off');
  $('demo3').classList.add('done');
  const slow = !matchMedia('(prefers-reduced-motion: reduce)').matches;
  for (const word of words) {
    const right = word === 'lantern1';
    const row = button('', () => {
      list.querySelectorAll('.picked').forEach((r) => r.classList.remove('picked'));
      row.classList.add('picked');
      if (!right) return void (said.textContent = 'Wrong password. Most of them look just like this one. Which does not?');
      show(box, el('p', '302 Found', 'status'), el('p', 'Welcome back, morgan.'), el('p', 'FLAG{nobody-was-counting}', 'flag'),
        el('p', `${words.length - 1} wrong ${words.length === 2 ? 'guess' : 'guesses'}, and no one stopped you. That is an authentication failure, and the odd answer gave the password away.`), won(2));
    });
    row.append(el('span', word), el('span', right ? '302' : '401'), el('span', right ? '0 B' : '31 B'));
    const li = document.createElement('li');
    li.append(row);
    list.append(li);
    if (slow) await wait(130);
  }
  $('attack').disabled = false;
  if (words.includes('lantern1')) return void (said.textContent = 'Done. One answer is not like the others. Pick it.');
  said.textContent = 'Done, and every answer is the same: the password is not in this list.';
  box.append(button('Bring the words back', () => { $('words').value = WORDS; $('attack').focus(); }));
};

// A browser may bring back what was typed before a reload.
for (const f of document.querySelectorAll('#tour input, #tour textarea')) f.value = f.defaultValue;
$('request').readOnly = false;
fromAddress();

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
