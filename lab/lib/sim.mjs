// Simulated dangers. Nothing here opens a socket, starts a process or reads a real file.
import { vfs } from './state.mjs';
import { FLAGS } from './exercises.mjs';

// SSRF: the only "hosts" that exist.
const INTERNAL = new Map([
  ['inventory.internal/status', 'inventory: ok\nitems: 6\nneighbours: metadata.internal (try /latest/), printer.internal\n'],
  ['metadata.internal/', 'latest\n'],
  ['metadata.internal/latest', 'credentials\nhostname\n'],
  ['metadata.internal/latest/', 'credentials\nhostname\n'],
  ['metadata.internal/latest/hostname', 'lantern-lab\n'],
  ['metadata.internal/latest/credentials', `role: warehouse\nsecret: ${FLAGS.ssrf}\n`],
  ['printer.internal/', 'printer: out of paper\n'],
  ['localhost/', 'internal status page: nothing secret here\n'],
  ['127.0.0.1/', 'internal status page: nothing secret here\n'],
]);

export function fakeFetch(raw) {
  let url;
  try {
    url = new URL(raw);
  } catch {
    return { ok: false, body: 'not a valid URL' };
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') return { ok: false, body: 'only http and https are supported' };
  const body = INTERNAL.get(url.hostname + url.pathname);
  return body === undefined
    ? { ok: false, body: `could not connect to ${url.host} (this fetcher only knows a few made-up hosts)` }
    : { ok: true, body };
}

// Command injection: a pretend shell over the fake tree.
const commands = {
  ping: (args) => {
    const host = args.filter((a) => !a.startsWith('-') && !/^\d+$/.test(a))[0] ?? '';
    return `PING ${host} (simulated): 56 data bytes\n64 bytes from ${host}: icmp_seq=1 ttl=64 time=0.04 ms\n`;
  },
  whoami: () => 'shopd\n',
  id: () => 'uid=1000(shopd) gid=1000(shopd)\n',
  pwd: () => '/home/shopd\n',
  echo: (args) => `${args.join(' ')}\n`,
  ls: (args) => {
    const dir = args.filter((a) => !a.startsWith('-'))[0] ?? '.';
    const names = vfs.list(vfs.resolve(dir, '/home/shopd'));
    return names ? `${names.join('\n')}\n` : `ls: ${dir}: No such file or directory\n`;
  },
  cat: (args) => args.map((a) => vfs.read(vfs.resolve(a, '/home/shopd')) ?? `cat: ${a}: No such file or directory\n`).join(''),
};

export function fakeShell(line) {
  let out = '';
  for (const segment of line.split(/;|&&|\|\||\||&|\n/).slice(0, 10)) {
    const [name, ...args] = segment.trim().split(/\s+/);
    if (!name) continue;
    out += Object.hasOwn(commands, name) ? commands[name](args) : `sh: ${name}: not found\n`;
    if (out.length > 16384) break;
  }
  return out.slice(0, 16384);
}

// XXE: a tiny "XML parser" that honours SYSTEM entities, against the fake tree only.
export function importXml(xml) {
  const entities = new Map(Object.entries({ amp: '&', lt: '<', gt: '>', quot: '"', apos: "'" }));
  for (const m of xml.matchAll(/<!ENTITY\s+([\w.-]+)\s+(SYSTEM\s+)?(?:"([^"]*)"|'([^']*)')\s*>/g)) {
    const value = m[3] ?? m[4];
    if (!m[2]) entities.set(m[1], value);
    else if (value.startsWith('file://')) entities.set(m[1], vfs.read(value.slice(7)) ?? '');
    else entities.set(m[1], '');
  }
  const body = xml.replace(/<!DOCTYPE[^[>]*(\[[\s\S]*?\])?\s*>/, '');
  let budget = 16384;
  // One pass only: entities inside entity values are not expanded, so no "billion laughs".
  const expand = (text) => text.replace(/&([\w.-]+);/g, (whole, name) => {
    const value = entities.get(name) ?? whole;
    budget -= value.length;
    return budget < 0 ? '' : value;
  });
  return [...body.matchAll(/<(sku|qty|name|note)>([^<]*)<\/\1>/g)].slice(0, 50)
    .map((m) => ({ field: m[1], value: expand(m[2]) }));
}
