// Static files, all generated or embedded here so the lab never touches the disk.
import { crc32, deflateSync } from 'node:zlib';

const CSS = `:root{--ink:#22201c;--paper:#f6f1e7;--line:#d8cfbd;--accent:#8a4b16}
body{font:15px/1.5 system-ui,sans-serif;color:var(--ink);background:var(--paper);margin:0}
header,main{max-width:56rem;margin:0 auto;padding:1rem}
header{border-bottom:1px solid var(--line);display:flex;gap:1rem;align-items:center;flex-wrap:wrap}
a{color:var(--accent)} table{border-collapse:collapse} td,th{border:1px solid var(--line);padding:.3rem .6rem;text-align:left;vertical-align:top}
pre{background:#fff;border:1px solid var(--line);padding:.6rem .8rem;overflow-x:auto} code{background:#ece3d1;padding:0 .2rem}
details{margin:.4rem 0} summary{cursor:pointer}
input,textarea,button{font:inherit;padding:.3rem .5rem;margin:.2rem 0}
.warn{background:#ffe9b0;padding:.5rem .8rem;border:1px solid #c99a1d}
#ticker{font-variant-numeric:tabular-nums}
`;

const APP_JS = `const $ = (s) => document.querySelector(s);
async function load() {
  const list = $('#products');
  if (!list) return;
  const data = await (await fetch('/api/products')).json();
  list.replaceChildren(...data.products.map((p) => {
    const li = document.createElement('li');
    const a = document.createElement('a');
    a.href = '/products/' + p.id;
    a.textContent = p.name + ' (' + p.price + ')';
    li.append(a);
    return li;
  }));
  await fetch('/api/visit', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ page: location.pathname }) });
}
if ($('#ticker')) new EventSource('/events/ticker').onmessage = (e) => { $('#ticker').textContent = e.data; };
if ($('#chat')) {
  const ws = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws/chat');
  ws.onmessage = (e) => { const p = document.createElement('p'); p.textContent = e.data; $('#log').append(p); };
  $('#chat').onsubmit = (e) => { e.preventDefault(); ws.send($('#say').value); $('#say').value = ''; };
}
load();
`;

// Deliberately unsafe: location.hash reaches innerHTML.
const WELCOME_JS = `function greet() {
  const name = decodeURIComponent(location.hash.slice(1) || 'traveller');
  document.getElementById('hello').innerHTML = 'Welcome, ' + name;
}
addEventListener('hashchange', greet);
greet();
`;

const LOGO = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" width="32" height="32"><path d="M11 6h10v3H11zM9 11h14v14H9zM11 27h10v3H11z" fill="#8a4b16"/><circle cx="16" cy="18" r="4" fill="#ffd45a"/></svg>
`;

function png(width, height) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc32(body) >>> 0, body.length + 4);
    return out;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, 2, 0, 0, 0], 8);
  const rows = Buffer.alloc(height * (1 + width * 3));
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      rows.set([120 + (x >> 1) % 120, 70 + y % 90, 30 + ((x ^ y) & 63)], y * (1 + width * 3) + 1 + x * 3);
    }
  }
  return Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), chunk('IHDR', header),
    chunk('IDAT', deflateSync(rows)), chunk('IEND', Buffer.alloc(0))]);
}

const words = (s) => s.trim().split(/\s+/).join('\n') + '\n';
const USERNAMES = words('alex sam jordan taylor casey riley jamie robin drew quinn avery parker rowan sage kit morgan blair devon ellis frankie harper indigo jules kai lane marley nico oakley');
const PASSWORDS = words('123456 password qwerty letmein welcome monkey dragon football iloveyou admin trustno1 baseball master shadow superman michael jennifer hunter buster soccer harley batman andrew tigger summer sunshine princess charlie access starwars whatever freedom ginger pepper joshua maggie cheese computer lantern secret');
const SECRETS = words('secret password changeme jwtsecret supersecret key mysecret token shop shop123 lantern qwerty 123456 admin');

export const ASSETS = {
  '/static/app.css': ['text/css; charset=utf-8', CSS],
  '/static/app.js': ['text/javascript; charset=utf-8', APP_JS],
  '/static/welcome.js': ['text/javascript; charset=utf-8', WELCOME_JS],
  '/static/logo.svg': ['image/svg+xml', LOGO],
  '/static/hero.png': ['image/png', png(480, 120)],
  '/static/wordlists/usernames.txt': ['text/plain; charset=utf-8', USERNAMES],
  '/static/wordlists/passwords.txt': ['text/plain; charset=utf-8', PASSWORDS],
  '/static/wordlists/secrets.txt': ['text/plain; charset=utf-8', SECRETS],
  '/favicon.ico': ['image/svg+xml', LOGO],
  '/robots.txt': ['text/plain; charset=utf-8', 'User-agent: *\nDisallow: /admin/\nDisallow: /staff/\n'],
};
