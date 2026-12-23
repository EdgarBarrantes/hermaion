// Runs one JavaScript extension for Hermaion: node host.mjs <file>
// Talks to Hermaion in JSON, one message per line, on stdin and stdout. GUIDE.md describes it.
import { spawnSync } from 'node:child_process';
import { basename, dirname } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const write = process.stdout.write.bind(process.stdout);
const say = (message) => write(JSON.stringify(message) + '\n');
// Stdout belongs to Hermaion: whatever the extension prints goes to its log instead.
process.stdout.write = process.stderr.write.bind(process.stderr);

/** Headers in the order received. Names are matched whatever their case. */
class Headers {
  #lines;
  constructor(lines) {
    this.#lines = lines;
  }
  static #same = (a, b) => a.toLowerCase() === String(b).toLowerCase();
  get(name) {
    return this.#lines.find(([n]) => Headers.#same(n, name))?.[1];
  }
  getAll(name) {
    return this.#lines.filter(([n]) => Headers.#same(n, name)).map(([, v]) => v);
  }
  has(name) {
    return this.get(name) !== undefined;
  }
  set(name, value) {
    const at = this.#lines.findIndex(([n]) => Headers.#same(n, name));
    if (at < 0) return this.append(name, value);
    this.#lines[at] = [this.#lines[at][0], oneLine(value)];
    this.#lines = this.#lines.filter(([n], i) => i <= at || !Headers.#same(n, name));
  }
  append(name, value) {
    this.#lines.push([oneLine(name), oneLine(value)]);
  }
  delete(name) {
    this.#lines = this.#lines.filter(([n]) => !Headers.#same(n, name));
  }
  [Symbol.iterator]() {
    return this.#lines.map((l) => [...l])[Symbol.iterator]();
  }
  toString() {
    return this.#lines.map(([n, v]) => `${n}: ${v}\r\n`).join('');
  }
}
const oneLine = (v) => String(v).replace(/[\r\n]+/g, ' ');

/** A request or a response. Change `body`, `headers` and the rest in place. */
class Message {
  #head;
  #first;
  #read;
  #bytes;
  #changed = false;
  #text;
  constructor({ head, body_b64 }) {
    this.#head = head;
    const lines = head.replace(/(\r?\n)+$/, '').split(/\r?\n/);
    this.#first = lines.shift() ?? '';
    this.#read = [this.#first];
    const headers = [];
    for (const line of lines) {
      const colon = line.indexOf(':');
      if (colon > 0 && !/^\s/.test(line)) headers.push([line.slice(0, colon), line.slice(colon + 1).trim()]);
      // A folded line belongs to the one before it.
      else if (headers.length) headers.at(-1)[1] += ' ' + line.trim();
    }
    this.headers = new Headers(headers);
    this.#read.push(String(this.headers));
    this.#bytes = body_b64 == null ? null : Buffer.from(body_b64, 'base64');
  }
  get firstLine() {
    return this.#first;
  }
  set firstLine(v) {
    this.#first = oneLine(v);
  }
  /** False when the body is a stream, or too large to be shown here. */
  get hasBody() {
    return this.#bytes !== null;
  }
  get bytes() {
    return this.#bytes ?? Buffer.alloc(0);
  }
  set bytes(v) {
    this.#bytes = Buffer.from(v);
    this.#text = undefined;
    this.#changed = true;
  }
  /** The body as text. Bytes that are not UTF-8 are read as Latin-1, and written back so. */
  get body() {
    return (this.#text ??= decode(this.bytes)).text;
  }
  set body(v) {
    const text = String(v);
    const latin = this.#bytes && (this.#text ??= decode(this.#bytes)).latin;
    // eslint-disable-next-line no-control-regex
    this.bytes = Buffer.from(text, latin && /^[\x00-\xff]*$/.test(text) ? 'latin1' : 'utf8');
  }
  json() {
    return JSON.parse(this.body);
  }
  /** @internal */
  _changes() {
    const out = {};
    if (this.#first !== this.#read[0] || String(this.headers) !== this.#read[1]) out.head = `${this.#first}\r\n${this.headers}\r\n`;
    if (this.#changed) out.body_b64 = this.#bytes.toString('base64');
    return Object.keys(out).length ? out : null;
  }
}
function decode(bytes) {
  try {
    return { text: new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes), latin: false };
  } catch {
    return { text: bytes.toString('latin1'), latin: true };
  }
}

class Request extends Message {
  #part(i, v) {
    const parts = this.firstLine.split(' ');
    if (v === undefined) return parts[i] ?? '';
    parts[i] = encodeURI(String(v)).replace(/%25/g, '%');
    this.firstLine = parts.join(' ');
  }
  get method() {
    return this.#part(0);
  }
  set method(v) {
    this.#part(0, v);
  }
  /** Path and query, such as /search?q=1 */
  get path() {
    return this.#part(1);
  }
  set path(v) {
    this.#part(1, v);
  }
}
class Response extends Message {
  get status() {
    return Number(this.firstLine.split(' ')[1]);
  }
  set status(v) {
    this.firstLine = this.firstLine.replace(/^(\S+ )\d+/, `$1${Number(v)}`);
  }
}

const address = (f) => {
  const usual = f.scheme === 'https' ? 443 : 80;
  const host = f.host.includes(':') && !f.host.startsWith('[') ? `[${f.host}]` : f.host;
  return `${f.scheme}://${host}${f.port === usual ? '' : ':' + f.port}${f.path}`;
};
const describe = (f) => Object.assign(f, { url: address(f) });

/** One recorded request and its response. */
function makeFlow({ request, response, ...rest }) {
  const flow = describe(rest);
  flow.request = new Request(request);
  flow.response = response ? new Response(response) : null;
  flow.flag = (text, color = 'yellow') => ask('flag', { flow_id: flow.id, text: String(text), color });
  return flow;
}

let asks = 0;
const waiting = new Map();
function ask(what, data) {
  const n = ++asks;
  const answer = new Promise((resolve, reject) => waiting.set(n, { resolve, reject }));
  // Flagging without `await` is fine: a refusal is then only logged.
  answer.catch((e) => what === 'flag' && console.error(`flag: ${e.message}`));
  say({ ask: n, do: what, data });
  return answer;
}

globalThis.hermaion = {
  /** Sends a request and gives back the finished flow. The site has to be in scope. */
  async send({ url, method = 'GET', headers = {}, body }) {
    const u = new URL(url);
    const all = [...(Symbol.iterator in Object(headers) ? headers : Object.entries(headers))];
    const has = (name) => all.some(([n]) => n.toLowerCase() === name);
    if (body && typeof body === 'object' && !ArrayBuffer.isView(body)) {
      body = JSON.stringify(body);
      if (!has('content-type')) all.push(['Content-Type', 'application/json']);
    }
    if (!has('host')) all.unshift(['Host', u.host]);
    const head = `${oneLine(method)} ${u.pathname}${u.search} HTTP/1.1\r\n${new Headers(all.map(([n, v]) => [oneLine(n), oneLine(v)]))}\r\n`;
    const raw = Buffer.concat([Buffer.from(head), Buffer.from(body ?? '')]);
    const scheme = u.protocol.replace(':', '');
    return makeFlow(
      await ask('send', {
        target: { scheme, host: u.hostname, port: Number(u.port) || (scheme === 'https' ? 443 : 80) },
        raw_b64: raw.toString('base64'),
      }),
    );
  },
  /** One flow from History, with its request and response. */
  flow: async (id) => makeFlow(await ask('flow', { id: Number(id) })),
  /** Flows from History, newest first, without their messages. Filters: host, method, status, q, limit... */
  flows: async (filter = {}) => (await ask('flows', filter)).map(describe),
  log: (...a) => console.error(...a),
};

const file = process.argv[2];
/** The error and where in the extension it happened, without the lines of this file. */
const explain = (e) =>
  e instanceof Error
    ? [String(e), ...String(e.stack).split('\n').filter((l) => /^\s+at /.test(l) && !l.includes('host.mjs') && !l.includes('node:')).slice(0, 4)].join('\n').replaceAll(pathToFileURL(dirname(file)).href + '/', '')
    : String(e);

function schema(input = {}) {
  if (input.type === 'object' && input.properties) return input;
  const properties = {};
  const required = [];
  for (const [key, v] of Object.entries(input)) {
    const name = key.replace(/\?$/, '');
    properties[name] = typeof v === 'string' ? { type: v } : v;
    if (name === key) required.push(name);
  }
  return { type: 'object', properties, required };
}

/** The line of a syntax error, which Node tells only when it checks the file itself. */
function where() {
  const { stderr } = spawnSync(process.execPath, ['--check', file], { encoding: 'utf8', timeout: 5000 });
  const at = /^(?:file:\/\/)?(.+):(\d+)\n(.*)/.exec(stderr ?? '');
  return at ? ` (line ${at[2]} of ${basename(at[1])}: ${at[3].trim()})` : '';
}

const HOOKS = ['flow', 'request', 'response'];
let ext;
try {
  ext = await import(pathToFileURL(file).href);
  // `export default { flow() {} }` works as well as `export function flow() {}`.
  if (ext.default && typeof ext.default === 'object') ext = { ...ext.default, ...ext };
} catch (e) {
  say({ fatal: explain(e) + (e instanceof SyntaxError ? where() : '') });
  process.exitCode = 1;
}
if (ext) {
  const tools = ext.tools ?? {};
  say({
    hello: {
      hooks: HOOKS.filter((h) => typeof ext[h] === 'function'),
      tools: Object.entries(tools).map(([name, t]) => ({ name, description: t.description ?? '', input: schema(t.input) })),
    },
  });

  const calls = {
    flow: async (d) => void (await ext.flow(makeFlow(d))),
    request: (d) => change(ext.request, new Request(d), d.flow),
    response: (d) => change(ext.response, new Response(d), d.flow),
    tool: async (d) => (await tools[d.name].run(d.arguments)) ?? null,
  };
  async function change(hook, message, flow) {
    message.flow = describe(flow);
    message.url = message.flow.url;
    await hook(message);
    return message._changes();
  }

  // An error in a timer or a forgotten promise is worth a line, not the end.
  process.on('unhandledRejection', (e) => console.error(explain(e)));
  process.on('uncaughtException', (e) => console.error(explain(e)));
  createInterface({ input: process.stdin, crlfDelay: Infinity })
    .on('line', async (line) => {
      const m = JSON.parse(line);
      if (m.ask) {
        const w = waiting.get(m.ask);
        waiting.delete(m.ask);
        if (m.error !== undefined) w?.reject(new Error(m.error));
        else w?.resolve(m.result);
        return;
      }
      try {
        say({ id: m.id, result: await calls[m.call](m.data) });
      } catch (e) {
        say({ id: m.id, error: explain(e) });
      }
    })
    .on('close', () => process.exit());
}
