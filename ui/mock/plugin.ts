// In-memory stand-in for the Rust backend, served by the Vite dev server when VITE_MOCK=1.
import type { IncomingMessage, ServerResponse } from 'node:http';
import { createHash } from 'node:crypto';
import type { Plugin } from 'vite';
import { WebSocketServer, type WebSocket } from 'ws';
import type { Attack, AttackResult, AttackSetup, Extension, Flow, InterceptItem, Message, RepeaterTab, ReplaceRule, Scope, ServerEvent, Settings, SitemapHost, WsMessage } from '../src/lib/types';
import { shownHere } from '../src/lib/flowstore.ts';
import { detailFor, int, makeFlow, message, requestMessage, rnd, wsFrames, type Stored } from './data.ts';

const EXT_DIR = '/home/me/.local/share/hermaion/extensions';
const OFF = { enabled: false, state: 'off' as const, error: null, hooks: [], tools: [], log: [] };

export function mockBackend(): Plugin {
  const extensions: Extension[] = [
    { ...OFF, name: 'broken', file: `${EXT_DIR}/broken.mjs`, language: 'javascript', description: '' },
    { ...OFF, name: 'secret-spotter', file: `${EXT_DIR}/secret-spotter.mjs`, language: 'javascript', description: 'Marks responses that give away keys.' },
  ];
  const COUNT = Number(process.env.MOCK_FLOWS ?? 600);
  const flows: Stored[] = [];
  let nextId = 1;
  const now = Date.now();
  for (let i = 0; i < COUNT; i++) flows.push(makeFlow(nextId++, now - (COUNT - i) * 700));
  // Fixed examples so the interesting cases are always near the top.
  const special = (patch: Partial<Flow>, mime: string) => {
    const s = makeFlow(nextId++, now);
    Object.assign(s.flow, { scheme: 'https', port: 443, status: 200, error: null, is_websocket: false, in_scope: true, source: 'proxy', edited: false, duration_ms: 42 }, patch);
    s.mime = mime;
    flows.push(s);
    detailFor(s);
  };
  special({ host: 'shop.lab.local', method: 'GET', path: '/admin/reports/0/export', mime: 'binary', req_len: 0 }, 'json');
  const chat = () => special({ host: 'chat.lab.local', method: 'GET', path: '/socket?room=lobby', status: 101, is_websocket: true, mime: 'text', req_len: 0 }, 'text');
  chat();
  special({ host: 'shop.lab.local', method: 'POST', path: '/login', mime: 'html', req_len: 60, edited: true, highlight: 'orange', comment: 'try SQL injection on username' }, 'html');
  special({ host: 'api.shop.lab.local', method: 'GET', path: '/api/v1/users/12', mime: 'json', req_len: 0 }, 'json');

  let scope: Scope = {
    include: [
      { enabled: true, scheme: 'any', host: '*.lab.local', port: null, path_prefix: '' },
      { enabled: true, scheme: 'http', host: '127.0.0.1', port: 3000, path_prefix: '' },
    ],
    exclude: [{ enabled: true, scheme: 'any', host: 'shop.lab.local', port: null, path_prefix: '/logout' }],
  };
  let rules: ReplaceRule[] = [{ id: 1, enabled: false, comment: 'Pretend to be an old browser', target: 'request_head', is_regex: true, find: '^User-Agent: .*$', replace: 'User-Agent: Mozilla/4.0', scope_only: true }];
  let settings: Settings = { upstream_proxy: null, verify_upstream_tls: false, max_body_mb: 10, record_memory_mb: 256, max_project_mb: 4096, intercept_skip_mime: ['image', 'css', 'js'], max_proxy_connections: 512, client_idle_timeout_s: 120, head_timeout_s: 30, connect_timeout_s: 15, response_timeout_s: 120, body_idle_timeout_s: 300 };
  let tabs: RepeaterTab[] = [];
  const intercept = { enabled: false, responses: false, scope_only: false };
  let queue: InterceptItem[] = [];
  let nextItem = 1;
  let seq = 0;
  let passed = 0;
  let storage = { used_bytes: 48 << 20, limit_bytes: 4096 * 1048576, full: false };
  /** Test controls: events not sent, handshakes refused. */
  let lose = 0;
  /** How an events socket is turned away: closed with 4009, or refused at the handshake as before. */
  let full: false | 'close' | 'refuse' = false;
  let churn: NodeJS.Timeout | undefined;
  const frames = new Map<number, WsMessage[]>();
  const framesOf = (f: Flow) => frames.get(f.id) ?? frames.set(f.id, wsFrames(f.id, f.ts)).get(f.id)!;
  const attacks: { attack: Attack; results: AttackResult[]; setup: AttackSetup | null; note: string | null; timer?: NodeJS.Timeout; concurrency: number; make: (n: number) => { payloads: string[]; raw: Buffer } }[] = [];

  const sockets = new Set<WebSocket>();
  const emit = (e: ServerEvent) => {
    const s = JSON.stringify(e);
    for (const ws of sockets) ws.send(s);
  };
  const find = (id: number) => flows.find((s) => s.flow.id === id);
  /** Lists and events cut long texts, as the backend does. */
  const clip = (t: string) => (Buffer.byteLength(t) > 4096 ? Buffer.from(t).subarray(0, 4093).toString().replace(/\ufffd+$/, '') + '…' : t);
  const cut = (f: Flow): Flow => ({ ...f, method: clip(f.method), host: clip(f.host), path: clip(f.path), comment: clip(f.comment) });
  function interceptState(bodies = true) {
    let shown = 0;
    const listed = queue.map((item) => {
      const message = bodies && shown < 16 << 20 ? item.message : null;
      shown += message ? message.head_len + message.body_len : 0;
      return { ...item, summary: cut(item.summary), message };
    });
    return { ...intercept, seq, queued: queue.length, passed, queue: listed };
  }
  function announce(item: InterceptItem | null, removed: number[]) {
    if (lose > 0) return void lose--;
    const added = item && { id: item.id, flow_id: item.flow_id, kind: item.kind, summary: cut(item.summary) };
    emit({ type: 'intercept.changed', ...intercept, seq, queued: queue.length, passed, added, removed });
  }
  function changed_(added: InterceptItem | null, removed: number[]) {
    seq++;
    announce(added, removed);
  }
  /** Takes messages off the queue as one step. */
  function take(which: (i: InterceptItem) => boolean): InterceptItem[] {
    const out = queue.filter(which);
    queue = queue.filter((i) => !which(i));
    return out;
  }

  /** False when the queue is full: the message then passes, and is counted. */
  function hold(s: Stored, kind: 'request' | 'response', msg: Message): boolean {
    if (queue.length >= 500) {
      passed++;
      changed_(null, []);
      return false;
    }
    const item = { id: nextItem++, flow_id: s.flow.id, kind, summary: s.flow, message: msg };
    queue.push(item);
    changed_(item, []);
    return true;
  }
  function add(s: Stored) {
    flows.push(s);
    emit({ type: 'flow.new', flow: cut(s.flow) });
  }
  function complete(s: Stored, status: number | null, resp: number | null, ms: number) {
    Object.assign(s.flow, { status, resp_len: resp, duration_ms: ms });
    s.detail = undefined;
    emit({ type: 'flow.update', flow: cut(s.flow) });
  }
  function liveFlow() {
    const s = makeFlow(nextId++, Date.now());
    const { status, resp_len, duration_ms } = s.flow;
    const held = intercept.enabled && s.flow.source === 'proxy' && !settings.intercept_skip_mime.includes(s.mime) && (!intercept.scope_only || s.flow.in_scope) && !s.flow.is_websocket;
    Object.assign(s.flow, { status: null, resp_len: null, duration_ms: null });
    add(s);
    if (held && hold(s, 'request', requestMessage(s))) return;
    setTimeout(() => complete(s, status, resp_len, duration_ms ?? 0), 40 + int(300));
  }
  function release(item: InterceptItem) {
    const s = find(item.flow_id)!;
    if (item.kind === 'response') return;
    Object.assign(s.flow, { status: 200, resp_len: 120, duration_ms: 90 });
    s.detail = undefined;
    emit({ type: 'flow.update', flow: cut(s.flow) });
    if (intercept.enabled && intercept.responses) hold(s, 'response', detailFor(s).response!);
  }
  /** A new proxied request that stops at intercept. */
  function holdNew(path?: string) {
    const s = makeFlow(nextId++, Date.now());
    Object.assign(s.flow, { status: null, resp_len: null, duration_ms: null, error: null, is_websocket: false, source: 'proxy' }, path ? { path } : {});
    add(s);
    hold(s, 'request', requestMessage(s));
  }

  function send(target: { scheme: 'http' | 'https'; host: string; port: number }, raw: Buffer, source: 'repeater' | 'intruder', fixLength: boolean, http2: boolean): Stored {
    const text = raw.toString('latin1');
    const line = text.split('\r\n')[0].split(' ');
    const headEnd = text.indexOf('\r\n\r\n');
    const body = raw.subarray(headEnd < 0 ? raw.length : headEnd + 4);
    const sql = /('|%27)\s*(\+|%20|\s)*or/i.test(text);
    const admin = /admin|letmein|password123/i.test(body.toString());
    const status = sql ? 500 : /\/users\/(\d+)/.test(line[1] ?? '') && Number(/\/users\/(\d+)/.exec(line[1])![1]) > 90 ? 404 : admin ? 302 : 200;
    const respBody = Buffer.from(JSON.stringify(sql ? { error: "You have an error in your SQL syntax near ''' at line 1" } : { ok: status < 400, echo: (line[1] ?? '').slice(0, 200), received: body.length, pad: 'x'.repeat(admin ? 900 : 40 + int(8)) }));
    const flow: Flow = {
      id: nextId++, ts: Date.now(), source, method: line[0] || 'GET', scheme: target.scheme, host: target.host, port: target.port, path: line[1] ?? '/',
      http_version: http2 ? '2' : '1.1', status, req_len: body.length, resp_len: respBody.length, mime: 'json',
      duration_ms: 8 + int(sql ? 900 : 90), in_scope: target.host.endsWith('lab.local'), is_websocket: false, edited: false, error: null, comment: '', highlight: null,
    };
    let sent = raw;
    if (fixLength) sent = Buffer.concat([Buffer.from(text.slice(0, headEnd + 4).replace(/^(content-length:\s*)\d+/im, `$1${body.length}`), 'latin1'), body]);
    const sentHead = sent.indexOf('\r\n\r\n');
    const request = { raw_b64: sent.toString('base64'), head_len: sentHead < 0 ? sent.length : sentHead + 4, body_len: body.length, truncated: false, content_encoding: null, decoded: false };
    const response = message(`HTTP/${flow.http_version} ${status} ${status === 200 ? 'OK' : status === 302 ? 'Found' : status === 404 ? 'Not Found' : 'Internal Server Error'}\nContent-Type: application/json\nContent-Length: ${respBody.length}`, respBody);
    const s: Stored = { flow, mime: 'json', detail: { ...flow, request, response, original_request: null, original_response: null, tls: target.scheme === 'https' ? { version: 'TLSv1.3', cipher: 'TLS13_AES_256_GCM_SHA384', verified: false } : null, remote_addr: `127.0.0.1:${target.port}` } };
    add(s);
    return s;
  }

  function step(a: (typeof attacks)[number]) {
    if (a.attack.state !== 'running') return;
    for (let i = 0; i < a.concurrency && a.attack.sent < a.attack.total; i++) {
      const n = ++a.attack.sent;
      const { payloads, raw } = a.make(n - 1);
      const s = send(a.attack.target, raw, 'intruder', true, false);
      // Kept connections: all but the first of each lane, and now and then one that had died.
      const flags = { reused: n > a.concurrency, retried: n % 7 === 0 };
      Object.assign(s.flow, flags);
      Object.assign(s.detail!, flags);
      const result: AttackResult = { n, payloads, flow_id: s.flow.id, status: s.flow.status, resp_len: s.flow.resp_len, duration_ms: s.flow.duration_ms, error: null, ...flags };
      a.results.push(result);
      if (a.attack.sent === a.attack.total) a.attack.state = 'done';
      emit({ type: 'intruder.progress', attack: a.attack, result });
    }
    if (a.attack.state === 'done') clearInterval(a.timer);
  }

  /** Payloads above this (as JSON) are not stored. Tests lower it. */
  let storable = 5 * 1024 * 1024;

  /** Attacks above this need `confirm_requests`. Tests lower it. */
  let confirmAbove = 20_000;

  function makeAttack(spec: AttackSetup & { payload_sets: string[][] | null; confirm_requests?: number }) {
    if (/[^\x00-\x7f]/.test(spec.target.host)) return fail(400, 'target.host must be a host name (letters, digits, - . _; an international name in its xn-- form) or an IP address, without a port or path');
    if (spec.target.host.startsWith('nope')) return fail(400, `cannot resolve ${spec.target.host} (the target): it has no address; nothing was sent`);
    if (!spec.payload_sets) return fail(400, 'payload_sets is missing');
    const template = Buffer.from(spec.template_b64, 'base64');
    let end = 0;
    for (const [from, to] of spec.positions) {
      if (from < end || to < from || to > template.length) return fail(400, 'positions are out of order or outside the template');
      end = to;
    }
    if (!spec.positions.length) return fail(400, 'positions is empty');
    const positions = spec.positions.length;
    const sets = spec.payload_sets;
    const total = spec.mode === 'sniper' ? positions * sets[0].length : spec.mode === 'battering_ram' ? sets[0].length : spec.mode === 'pitchfork' ? Math.min(...sets.map((s) => s.length)) : sets.reduce((n, s) => n * s.length, 1);
    const make = (i: number) => {
      let payloads: (string | undefined)[];
      if (spec.mode === 'sniper') {
        payloads = Array(positions);
        payloads[Math.floor(i / sets[0].length)] = sets[0][i % sets[0].length];
      } else if (spec.mode === 'battering_ram') payloads = Array(positions).fill(sets[0][i]);
      else if (spec.mode === 'pitchfork') payloads = sets.map((s) => s[i]);
      else {
        let rest = i;
        payloads = [...sets].reverse().map((s) => { const v = s[rest % s.length]; rest = Math.floor(rest / s.length); return v; }).reverse();
      }
      const parts: Buffer[] = [];
      let at = 0;
      spec.positions.forEach(([from, to], k) => {
        const p = payloads[k];
        parts.push(template.subarray(at, from), p === undefined ? template.subarray(from, to) : Buffer.from(p));
        at = to;
      });
      parts.push(template.subarray(at));
      return { payloads: payloads.filter((p): p is string => p !== undefined), raw: Buffer.concat(parts) };
    };
    if (total > confirmAbove && spec.confirm_requests !== total) return fail(400, `this attack sends ${total} requests: send confirm_requests: ${total} to start it`);
    const attack: Attack = { id: (attacks.at(-1)?.attack.id ?? 0) + 1, name: spec.name, state: 'running', mode: spec.mode, target: spec.target, total, sent: 0, created: Date.now() };
    const stored = JSON.stringify(sets).length <= storable;
    const { confirm_requests: _, ...asked } = spec;
    const setup: AttackSetup = { ...asked, payload_sets: stored ? sets : null };
    const entry = { attack, results: [] as AttackResult[], setup, note: stored ? null : 'The payloads were too large to store (more than 5 MiB). Give them again to repeat this attack.', concurrency: spec.concurrency, make, timer: undefined as NodeJS.Timeout | undefined };
    attacks.push(entry);
    entry.timer = setInterval(() => step(entry), Math.max(150, spec.delay_ms));
    return attack;
  }

  /** `port`, `hide_source` and `hide_host`: not in the contract yet. */
  let narrows = true;

  function list(q: URLSearchParams) {
    const text = q.get('q')?.toLowerCase();
    const status = q.get('status')?.toLowerCase();
    const matched: Flow[] = [];
    for (let i = flows.length - 1; i >= 0; i--) {
      const s = flows[i];
      const f = s.flow;
      if (q.get('scope_only') && !f.in_scope) continue;
      if (q.get('source') && f.source !== q.get('source')) continue;
      if (q.get('method') && f.method.toLowerCase() !== q.get('method')!.toLowerCase()) continue;
      if (status && (status.endsWith('xx') ? Math.floor((f.status ?? 0) / 100) !== Number(status[0]) : String(f.status) !== status)) continue;
      if (q.get('host') && f.host.toLowerCase() !== q.get('host')!.toLowerCase()) continue;
      if (q.get('mime') && f.mime !== q.get('mime')) continue;
      if (narrows && !shownHere(f, { port: Number(q.get('port') ?? 0) || undefined, hide_source: (q.get('hide_source') ?? '') as Flow['source'] | '', hide_host: q.get('hide_host') ?? '' })) continue;
      if (text && !`${f.method} ${f.host}${f.path} ${f.comment}`.toLowerCase().includes(text)) {
        if (!q.get('search_bodies')) continue;
        const d = detailFor(s);
        if (![d.request, d.response].some((m) => m && Buffer.from(m.raw_b64, 'base64').toString().toLowerCase().includes(text))) continue;
      }
      matched.push(f);
    }
    const before = Number(q.get('before_id') ?? Infinity);
    const after = Number(q.get('after_id') ?? 0);
    const limit = Math.min(Number(q.get('limit') ?? 200), 1000);
    return { flows: matched.filter((f) => f.id < before && f.id > after).slice(0, limit).map(cut), total: matched.length };
  }

  function sitemap(scopeOnly: boolean): { hosts: SitemapHost[] } {
    const hosts = new Map<string, SitemapHost>();
    for (const { flow: f } of flows) {
      if (scopeOnly && !f.in_scope) continue;
      const key = `${f.scheme}://${f.host}:${f.port}`;
      let h = hosts.get(key);
      if (!h) hosts.set(key, (h = { scheme: f.scheme, host: f.host, port: f.port, in_scope: f.in_scope, count: 0, paths: [] }));
      h.count++;
      const path = f.path.split('?')[0];
      let p = h.paths.find((x) => x.path === path);
      if (!p) h.paths.push((p = { path, methods: [], count: 0, last_status: null, last_flow_id: f.id }));
      p.count++;
      p.last_status = f.status;
      p.last_flow_id = f.id;
      if (!p.methods.includes(f.method)) p.methods.push(f.method);
    }
    return { hosts: [...hosts.values()] };
  }

  function control(name: string, body: any): unknown {
    if (name === 'reset') {
      clearInterval(churn);
      queue = [];
      Object.assign(intercept, { enabled: false, responses: false, scope_only: false });
      passed = lose = 0;
      full = false;
      narrows = true;
      seq++;
    } else if (name === 'chat') {
      chat();
      return { id: nextId - 1 };
    } else if (name === 'fill') {
      intercept.enabled = true;
      changed_(null, []);
      for (let i = 0; i < body.count; i++) holdNew();
    } else if (name === 'churn') {
      // One leaves and one arrives, `rounds` times.
      let left: number = body.rounds;
      churn = setInterval(() => {
        const [item] = queue.splice(0, 1);
        if (item) {
          changed_(null, [item.id]);
          release(item);
        }
        holdNew();
        if (--left <= 0) clearInterval(churn);
      }, body.ms);
    } else if (name === 'scope') {
      // A change made elsewhere. `bare`: an event that says nothing, as the backend sends today.
      // `silent`: the event is lost.
      if (body.silent) scope = body.scope;
      else if (body.bare) {
        scope = body.scope;
        emit({ type: 'scope.changed' });
      } else setScope(body.scope, body.origin);
    } else if (name === 'storage') {
      storage = { ...storage, ...body };
      emit({ type: 'storage.changed', storage });
    } else if (name === 'note-flow') {
      const s = makeFlow(nextId++, Date.now());
      Object.assign(s.flow, { method: 'GET', path: '/cut', status: 200, error: 'note: not recorded whole (memory)', source: 'proxy', is_websocket: false, reused: true, retried: true });
      add(s);
      return { id: s.flow.id };
    } else if (name === 'filters') {
      narrows = body.on;
    } else if (name === 'attacks') {
      // For attacks from before setups were stored, and for payloads too large to store.
      storable = body.storable ?? 5 * 1024 * 1024;
      confirmAbove = body.confirmAbove ?? 20_000;
      if (body.forget) for (const a of attacks) a.setup = null;
    } else if (name === 'lose') lose = body.events;
    else if (name === 'close') for (const ws of sockets) ws.close(body.code, 'events were lost: reload');
    else if (name === 'full') {
      full = body.on ? (body.refuse ? 'refuse' : 'close') : false;
      if (full) for (const ws of sockets) ws.close(1001);
    } else if (name === 'long-flow') {
      const s = makeFlow(nextId++, Date.now());
      Object.assign(s.flow, { method: 'GET', path: '/long?q=' + 'a'.repeat(6000) + 'END', error: null, status: 200, source: 'proxy', is_websocket: false });
      add(s);
      return { id: s.flow.id };
    } else if (name === 'long-held') {
      intercept.enabled = true;
      holdNew('/long/' + 'segment/'.repeat(60));
    } else if (name === 'ws-send') {
      const s = find(body.flow_id)!;
      const list = framesOf(s.flow);
      const text: string = 'big frame ' + 'y'.repeat(body.size) + ' THE END';
      const frame: WsMessage = { id: list.at(-1)!.id + 1, flow_id: s.flow.id, ts: Date.now(), dir: 'in', opcode: 'text', data_b64: Buffer.from(text).toString('base64'), len: text.length, stored: text.length };
      list.push(frame);
      emit({ type: 'ws.message', message: { ...frame, data_b64: Buffer.from(text.slice(0, 4096)).toString('base64') } });
      return { id: frame.id };
    } else return fail(404, `No control ${name}`);
    return { seq, queued: queue.length, passed, sockets: sockets.size };
  }

  const changed = (type: 'rules.changed' | 'settings.changed' | 'extensions.changed') => emit({ type });
  /** As asked of the backend: who changed the scope, and what it was before. */
  function setScope(next: Scope, origin: 'ui' | 'mcp') {
    const previous = scope;
    scope = next;
    emit({ type: 'scope.changed', origin, previous, scope });
  }

  function route(method: string, path: string, q: URLSearchParams, body: any): unknown {
    let m: RegExpExecArray | null;
    const at = `${method} ${path}`;
    if (method === 'POST' && path.startsWith('/_mock/')) return control(path.slice(7), body);
    if (at === 'GET /status') return { version: '0.1.0-mock', project: 'default', proxy_addr: '127.0.0.1:9080', app_addr: '127.0.0.1:9081', intercept: { enabled: intercept.enabled, responses: intercept.responses, queued: queue.length }, flows: flows.length, storage, ca_sha256: createHash('sha256').update('mock ca').digest('hex'), lab: null };
    if (at === 'GET /flows') return list(q);
    if (at === 'DELETE /flows') {
      const ids: number[] | undefined = body?.ids ?? q.get('ids')?.split(',').map(Number);
      const before = flows.length;
      if (!ids) flows.length = 0;
      else for (let i = flows.length - 1; i >= 0; i--) if (ids.includes(flows[i].flow.id)) flows.splice(i, 1);
      if (!ids) emit({ type: 'flows.cleared' });
      return { deleted: before - flows.length };
    }
    if ((m = /^\/flows\/(\d+)$/.exec(path))) {
      const s = find(Number(m[1]));
      if (!s) return fail(404, 'No such flow.');
      if (method === 'GET') return detailFor(s);
      Object.assign(s.flow, body);
      emit({ type: 'flow.update', flow: cut(s.flow) });
      return s.flow;
    }
    if ((m = /^\/flows\/(\d+)\/ws$/.exec(path))) {
      const s = find(Number(m[1]));
      if (!s) return fail(404, 'No such flow.');
      const after = Number(q.get('after_id') ?? 0);
      const rest = s.flow.is_websocket ? framesOf(s.flow).filter((f) => f.id > after) : [];
      const limit = Math.min(Number(q.get('limit') ?? 500), 5000);
      return { messages: rest.slice(0, limit), more: rest.length > limit };
    }
    if (at === 'GET /sitemap') return sitemap(!!q.get('scope_only'));
    const bodies = q.get('bodies') !== '0';
    if (at === 'GET /intercept') return interceptState(bodies);
    if ((m = /^\/intercept\/(\d+)$/.exec(path))) {
      const item = queue.find((x) => x.id === Number(m![1]));
      return item ?? fail(404, 'That message is no longer held.');
    }
    if (at === 'PUT /intercept') {
      if (body.enabled && !intercept.enabled) passed = 0;
      Object.assign(intercept, body);
      const released = take((i) => body.enabled === false || (body.responses === false && i.kind === 'response'));
      changed_(null, released.map((i) => i.id));
      released.forEach(release);
      return interceptState(bodies);
    }
    if (at === 'POST /intercept/forward_all') {
      const items = take(() => true);
      if (items.length) changed_(null, items.map((i) => i.id));
      items.forEach(release);
      return { forwarded: items.length };
    }
    if ((m = /^\/intercept\/(\d+)\/(forward|drop)$/.exec(path))) {
      const [item] = take((x) => x.id === Number(m![1]));
      if (!item) return fail(404, 'That message is no longer held.');
      changed_(null, [item.id]);
      if (m[2] === 'forward') release(item);
      else {
        const s = find(item.flow_id)!;
        s.flow.error = 'dropped by user';
        emit({ type: 'flow.update', flow: cut(s.flow) });
      }
      return { ok: true };
    }
    if (path === '/scope') {
      if (method === 'PUT') setScope(body, 'ui');
      return scope;
    }
    if (path === '/rules') {
      if (method === 'PUT') {
        let id = Math.max(0, ...rules.map((r) => r.id));
        rules = (body as ReplaceRule[]).map((r) => ({ ...r, id: r.id || ++id }));
        changed('rules.changed');
      }
      return rules;
    }
    if (path === '/settings') {
      if (method === 'PUT') {
        settings = body;
        changed('settings.changed');
      }
      return settings;
    }
    if (at === 'POST /send') {
      if (body.target.host.startsWith('nope')) return fail(502, 'connect: name or service not known');
      return send(body.target, Buffer.from(body.raw_b64, 'base64'), 'repeater', body.update_content_length, body.http2).detail;
    }
    if (path === '/repeater/tabs') {
      if (method === 'PUT') tabs = body;
      return tabs;
    }
    if (at === 'GET /intruder/attacks') return attacks.map((a) => a.attack);
    if (at === 'POST /intruder/attacks') return makeAttack(body);
    if ((m = /^\/intruder\/attacks\/(\d+)(?:\/(\w+))?$/.exec(path))) {
      const i = attacks.findIndex((a) => a.attack.id === Number(m![1]));
      const a = attacks[i];
      if (!a) return fail(404, 'No such attack.');
      if (method === 'DELETE') {
        clearInterval(a.timer);
        attacks.splice(i, 1);
        return { ok: true };
      }
      if (method === 'PATCH') {
        a.attack.name = body.name;
        return a.attack;
      }
      if (method === 'GET' && !m[2]) return { attack: a.attack, setup: a.setup, payloads_note: a.note };
      if (m[2] === 'results') {
        const after = Number(q.get('after_n') ?? 0);
        return { attack: a.attack, results: a.results.filter((r) => r.n > after).slice(0, Number(q.get('limit') ?? 1000)) };
      }
      if (a.attack.state === 'running' || a.attack.state === 'paused') a.attack.state = m[2] === 'pause' ? 'paused' : m[2] === 'resume' ? 'running' : 'stopped';
      emit({ type: 'intruder.progress', attack: a.attack, result: null });
      return a.attack;
    }
    if (at === 'GET /extensions') return { dir: EXT_DIR, extensions };
    if (at === 'POST /extensions') {
      if (extensions.some((e) => e.name === body.name)) return fail(409, `there is an extension named ${body.name} already`);
      const file = `${EXT_DIR}/${body.name}.${body.language === 'python' ? 'py' : 'mjs'}`;
      extensions.push({ ...OFF, name: body.name, file, language: body.language, description: body.idea });
      changed('extensions.changed');
      return { file };
    }
    if ((m = /^\/extensions\/([\w-]+)$/.exec(path))) {
      const e = extensions.find((e) => e.name === m![1]);
      if (!e) return fail(404, 'no such extension');
      Object.assign(e, OFF, { enabled: body.enabled });
      if (body.enabled && e.name === 'broken') Object.assign(e, { state: 'failed', error: 'SyntaxError: Unexpected token (line 2 of broken.mjs: let = ;)' });
      else if (body.enabled) Object.assign(e, { state: 'on', hooks: ['flow'], tools: [{ name: 'list_forms', description: 'List forms.', input: {} }], log: [{ ts: Date.now(), kind: 'note', text: 'Running', flow_id: null }, { ts: Date.now(), kind: 'flag', text: 'password in the response', flow_id: flows[0]?.flow.id ?? 1 }] });
      changed('extensions.changed');
      return { dir: EXT_DIR, extensions };
    }
    if (at === 'POST /lab/start') return { http: 9082, https: 9083 };
    if (at === 'POST /browser/launch') return { ok: true, pid: 4242 };
    return fail(404, `No route ${at}`);
  }

  class Failure {
    constructor(readonly status: number, readonly error: string) {}
  }
  const fail = (status: number, error: string) => new Failure(status, error);

  async function handle(req: IncomingMessage, res: ServerResponse) {
    const url = new URL(req.url ?? '/', 'http://x');
    const method = req.method ?? 'GET';
    const reply = (status: number, value: unknown) => {
      res.statusCode = status;
      res.setHeader('Content-Type', 'application/json');
      res.end(JSON.stringify(value));
    };
    const download = method === 'GET' && (url.pathname === '/ca.pem' || url.pathname === '/ca.der');
    if (!download && req.headers['x-hermaion'] !== '1') return reply(403, { error: 'This request needs the header X-Hermaion: 1.' });
    if (download) {
      res.setHeader('Content-Type', 'application/x-pem-file');
      return res.end('-----BEGIN CERTIFICATE-----\nbW9jaw==\n-----END CERTIFICATE-----\n');
    }
    const chunks: Buffer[] = [];
    for await (const c of req) chunks.push(c as Buffer);
    const raw = Buffer.concat(chunks).toString();
    const out = route(method, url.pathname, url.searchParams, raw ? JSON.parse(raw) : undefined);
    if (out instanceof Failure) return reply(out.status, { error: out.error });
    reply(200, out);
  }

  return {
    name: 'hermaion-mock',
    configureServer(server) {
      server.middlewares.use('/api', (req, res) => {
        handle(req, res).catch((e) => {
          res.statusCode = 500;
          res.end(JSON.stringify({ error: String(e) }));
        });
      });
      const wss = new WebSocketServer({ noServer: true });
      server.httpServer?.on('upgrade', (req, socket, head) => {
        if (req.url !== '/api/events') return;
        if (full === 'refuse') return void socket.end('HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n');
        wss.handleUpgrade(req, socket, head, (ws) => {
          if (full) return ws.close(4009, 'too many windows');
          sockets.add(ws);
          ws.on('close', () => sockets.delete(ws));
        });
      });
      const trickle = setInterval(() => {
        if (sockets.size && rnd() < 0.7) liveFlow();
      }, Number(process.env.MOCK_INTERVAL ?? 900));
      server.httpServer?.on('close', () => {
        clearInterval(trickle);
        clearInterval(churn);
        attacks.forEach((a) => clearInterval(a.timer));
      });
    },
  };
}
