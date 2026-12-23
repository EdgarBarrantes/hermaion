// The stores, with the network and the events socket replaced.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../src/lib/api';
import type { Flow, InterceptItem, ServerEvent, WsMessage } from '../src/lib/types';

const socket = vi.hoisted(() => ({ handlers: null as null | { batch: (e: any[]) => void; state: (s: any) => void; resync: () => void } }));
vi.mock('../src/lib/events', () => ({
  connectEvents: (h: any) => {
    socket.handlers = h;
    return () => {};
  },
}));
const windowListeners = vi.hoisted(() => {
  const map = new Map<string, () => void>();
  const g = globalThis as any;
  g.location = { hash: '' };
  g.localStorage = { getItem: () => null, setItem: () => {} };
  g.addEventListener = (type: string, fn: () => void) => map.set(type, fn);
  return map;
});

const { app, start } = await import('../src/state/app.svelte');
const { hist, loadMore, reload, store } = await import('../src/state/history.svelte');
const { Drafts, forwardAll } = await import('../src/state/intercept');
const { FrameList } = await import('../src/state/frames');

const flow = (id: number, patch: Partial<Flow> = {}): Flow => ({ id, ts: id, source: 'proxy', method: 'GET', scheme: 'https', host: 'h', port: 443, path: '/', http_version: '1.1', status: 200, req_len: 0, resp_len: 1, mime: 'html', duration_ms: 1, in_scope: true, is_websocket: false, edited: false, error: null, comment: '', highlight: null, ...patch });
const emit = (...events: ServerEvent[]) => socket.handlers!.batch(events);
const tick = () => new Promise((r) => setTimeout(r, 0));
const ids = () => store.rows.map((f) => f.id);

type Page = { flows: Flow[]; total: number };
let replies: ((p: Page) => void)[] = [];

vi.spyOn(api, 'status').mockResolvedValue({ flows: 0 } as any);
vi.spyOn(api, 'intercept').mockResolvedValue({ enabled: false, responses: false, scope_only: false, seq: 0, queued: 0, passed: 0, queue: [] });
vi.spyOn(api, 'flows').mockImplementation(() => new Promise<Page>((r) => replies.push(r)));
start();
socket.handlers!.state('open');

async function answer(flows: Flow[], total = flows.length) {
  replies.shift()!({ flows, total });
  await tick();
}

describe('Events that arrive while the history is loading are lost', () => {
  beforeEach(async () => {
    replies = [];
    const p = reload();
    await answer([flow(2), flow(1)]);
    await p;
  });

  it('keeps a new flow and an update that arrive during a filter change', async () => {
    const p = reload();
    emit({ type: 'flow.new', flow: flow(3, { status: null }) });
    emit({ type: 'flow.update', flow: flow(2, { status: 500 }) });
    await answer([flow(2, { status: null }), flow(1)]);
    await p;
    expect(ids()).toEqual([3, 2, 1]);
    expect(store.get(2)!.status).toBe(500);
    expect(hist.total).toBe(3);
  });

  it('keeps them across a resync', async () => {
    socket.handlers!.resync();
    emit({ type: 'flow.new', flow: flow(3) });
    await answer([flow(2), flow(1)]);
    expect(ids()).toEqual([3, 2, 1]);
  });

  it('does not count a flow twice when the reply already has it', async () => {
    const p = reload();
    emit({ type: 'flow.new', flow: flow(3) });
    await answer([flow(3), flow(2), flow(1)]);
    await p;
    expect(hist.total).toBe(3);
  });

  it('keeps an update that arrives while the next page is loading', async () => {
    const p = reload();
    await answer([flow(20), flow(19)], 4);
    await p;
    const more = loadMore();
    emit({ type: 'flow.update', flow: flow(5, { status: 500 }) });
    await answer([flow(5, { status: null }), flow(4)], 4);
    await more;
    expect(store.get(5)!.status).toBe(500);
  });

  it('flows.cleared reloads the list instead of leaving it empty', async () => {
    emit({ type: 'flows.cleared' });
    expect(ids()).toEqual([]);
    await answer([flow(2)]);
    expect(ids()).toEqual([2]);
  });

  it('a list loaded before the events socket opened is loaded again when it opens', async () => {
    app.connection = 'connecting';
    const p = reload();
    await answer([flow(1)]);
    await p;
    socket.handlers!.state('open');
    await answer([flow(2), flow(1)]);
    expect(ids()).toEqual([2, 1]);
  });
});

describe('Forward all sends the original when forwarding an edited message fails', () => {
  const item = (id: number, raw = 'b3JpZw==') => ({ id, flow_id: id, kind: 'request', summary: flow(id), message: { raw_b64: raw, head_len: 0, body_len: 0, truncated: false, content_encoding: null } }) as InterceptItem;

  it('forward fails with 400: forward_all is not called', async () => {
    const calls: string[] = [];
    const run = forwardAll([item(1), item(2)], (q) => (q.id === 2 ? 'ZWRpdA==' : undefined), {
      forward: async (id) => {
        calls.push('forward ' + id);
        throw new Error('bad request');
      },
      forwardAll: async () => (calls.push('all'), { forwarded: 2 }),
    });
    await expect(run).rejects.toThrow(/bad request/);
    expect(calls).toEqual(['forward 2']);
  });

  it('an edit that cannot be encoded also stops it', async () => {
    const all = vi.fn(async () => ({ forwarded: 1 }));
    await expect(forwardAll([item(1)], () => { throw new Error('cannot encode'); }, { forward: async () => ({ ok: true }), forwardAll: all })).rejects.toThrow(/cannot encode/);
    expect(all).not.toHaveBeenCalled();
  });

  it('sends edited ones first, then the rest', async () => {
    const calls: string[] = [];
    const done: number[] = [];
    await forwardAll([item(1), item(2)], (q) => (q.id === 2 ? 'ZWRpdA==' : undefined), {
      forward: async (id) => (calls.push('forward ' + id), { ok: true }),
      forwardAll: async () => (calls.push('all'), { forwarded: 1 }),
    }, (id) => done.push(id));
    expect(calls).toEqual(['forward 2', 'all']);
    expect(done).toEqual([2]);
  });

  it('Small ones: a draft does not apply to a different message with the same id', () => {
    const drafts = new Drafts<string>();
    drafts.set(item(1), 'edited');
    expect(drafts.get(item(1))).toBe('edited');
    expect(drafts.get(item(1, 'b3RoZXI='))).toBeUndefined();
  });
});

describe('After a reconnect the open flow and its WebSocket frames are not reloaded; frames stop at 1000', () => {
  const frame = (id: number) => ({ id, flow_id: 1, ts: id, dir: 'in', opcode: 'text', data_b64: '', len: 0 }) as WsMessage;
  let server: WsMessage[] = [];
  const fetch = async (after: number, limit: number) => server.filter((f) => f.id > after).slice(0, Math.min(limit, 1000));
  const fill = (n: number) => (server = Array.from({ length: n }, (_, i) => frame(i + 1)));
  const last = (l: InstanceType<typeof FrameList>) => l.frames.at(-1)?.id;

  it('a 1500 frame flow shows the last frame', async () => {
    fill(1500);
    const l = new FrameList(fetch, () => {});
    await l.sync();
    expect(last(l)).toBe(1500);
    expect(l.more).toBe(false);
  });

  it('fetches what was missed on resync, without duplicates', async () => {
    fill(1200);
    const l = new FrameList(fetch, () => {});
    await l.sync();
    fill(2500);
    await l.sync();
    expect(l.frames.length).toBe(2500);
    expect(new Set(l.frames.map((f) => f.id)).size).toBe(2500);
  });

  it('stops at the cap, says there is more, and loads more on request', async () => {
    fill(2600);
    const l = new FrameList(fetch, () => {}, 1000);
    await l.sync();
    expect(l.frames.length).toBe(1000);
    expect(l.more).toBe(true);
    l.live([frame(2601)]);
    expect(l.frames.length).toBe(1000);
    await l.loadMore();
    expect(l.frames.length).toBe(2000);
    await l.loadMore();
    expect(last(l)).toBe(2600);
    expect(l.more).toBe(false);
  });

  it('the live array does not grow past the cap', async () => {
    fill(0);
    const l = new FrameList(fetch, () => {}, 100);
    await l.sync();
    for (let i = 1; i <= 500; i++) l.live([frame(i)]);
    expect(l.frames.length).toBe(100);
    expect(l.more).toBe(true);
  });

  it('keeps frames that arrive while the history is loading', async () => {
    fill(2);
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const l = new FrameList(async (after, limit) => {
      const page = await fetch(after, limit);
      await gate;
      return page;
    }, () => {});
    const p = l.sync();
    l.live([frame(3)]);
    release();
    await p;
    expect(l.frames.map((f) => f.id)).toEqual([1, 2, 3]);
  });
});

describe('requests to the backend', () => {
  it('all carry X-Hermaion, reads too', async () => {
    const calls: RequestInit[] = [];
    vi.stubGlobal('fetch', async (_: string, init: RequestInit) => (calls.push(init), new Response('{}')));
    await api.scope();
    await api.flow(1);
    await api.setIntercept({ enabled: true });
    vi.unstubAllGlobals();
    expect(calls.map((c) => [c.method, new Headers(c.headers).get('x-hermaion')])).toEqual([['GET', '1'], ['GET', '1'], ['PUT', '1']]);
  });
});

describe('Small ones: repeater', () => {
  it('the save on page close outlives the page', async () => {
    const { rep, save } = await import('../src/state/repeater.svelte');
    const calls: RequestInit[] = [];
    vi.stubGlobal('fetch', async (_: string, init: RequestInit) => (calls.push(init), new Response('[]')));
    rep.loaded = true;
    rep.tabs = [];
    save();
    windowListeners.get('pagehide')!();
    expect(calls[0]?.keepalive).toBe(true);
    // The delayed save must not send it a second time.
    await new Promise((r) => setTimeout(r, 500));
    expect(calls.length).toBe(1);
    vi.unstubAllGlobals();
  });
});

describe('the default intruder template', () => {
  it('uses CRLF for every line, and follows the target in its Host header', async () => {
    const { intr, setTargetHost } = await import('../src/state/intruder.svelte');
    const sent = () => intr.template.text;
    const values = () => intr.positions.map((p) => sent().slice(p.from, p.to));
    expect(sent()).toContain('POST /login HTTP/1.1\r\nHost: target.lab\r\n');
    expect(sent()).toContain('\r\n\r\nusername=');
    expect(sent().match(/(?<!\r)\n/g)).toBeNull();
    setTargetHost('other.lab');
    expect(sent()).toContain('\r\nHost: other.lab\r\n');
    expect(values()).toEqual(['admin', 'secret']);
    // A Host header edited by hand to differ from the target is left alone.
    intr.template.text = intr.template.text.replace('Host: other.lab', 'Host: evil.example');
    setTargetHost('third.lab');
    expect(sent()).toContain('\r\nHost: evil.example\r\n');
  });
});
