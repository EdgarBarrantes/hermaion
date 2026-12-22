// The history holds a window of the flows: older and newer ones come back on scroll.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../src/lib/api';
import type { Flow, ServerEvent } from '../src/lib/types';

const socket = vi.hoisted(() => ({ h: null as any }));
vi.mock('../src/lib/events', () => ({ connectEvents: (h: any) => ((socket.h = h), () => {}) }));
vi.hoisted(() => {
  const g = globalThis as any;
  g.location = { hash: '' };
  g.localStorage = { getItem: () => null, setItem: () => {}, removeItem: () => {} };
  g.addEventListener = () => {};
});
const { app, start } = await import('../src/state/app.svelte');
const { hist, reload, store, loadMore, loadNewer, loadAll, limits } = await import('../src/state/history.svelte');

Object.assign(limits, { page: 10, rows: 30, slack: 0 });
const flow = (id: number): Flow => ({ id, ts: id, source: 'proxy', method: 'GET', scheme: 'https', host: 'h', port: 443, path: '/', http_version: '1.1', status: 200, req_len: 0, resp_len: 1, mime: 'html', duration_ms: 1, in_scope: true, is_websocket: false, edited: false, error: null, comment: '', highlight: null });
let db: Flow[] = [];
let failing = false;
vi.spyOn(api, 'status').mockResolvedValue({ flows: 0 } as any);
vi.spyOn(api, 'intercept').mockResolvedValue({ queue: [] } as any);
vi.spyOn(api, 'flows').mockImplementation(async (p: any) => {
  if (failing) throw new Error('down');
  const all = db.filter((f) => !p.host || f.host === p.host).sort((a, b) => b.id - a.id);
  return { flows: all.filter((f) => f.id < (p.before_id ?? 1e12) && f.id > (p.after_id ?? 0)).slice(0, p.limit), total: all.length };
});
start();
app.connection = 'open';
const emit = (...e: ServerEvent[]) => socket.h.batch(e);
const ids = () => store.rows.map((f) => f.id);
const span = (from: number, to: number) => Array.from({ length: from - to + 1 }, (_, i) => from - i);

describe('history bounds', () => {
  beforeEach(async () => {
    failing = false;
    db = Array.from({ length: 100 }, (_, i) => flow(i + 1));
    await reload();
  });

  it('never holds more than the bound, and both ends come back', async () => {
    await loadAll();
    expect(store.size).toBe(30);
    expect(hist.total).toBe(100);
    while (await loadMore()) expect(store.size).toBeLessThanOrEqual(30);
    expect(ids()).toEqual(span(30, 1));
    expect(hist.slid).toBe(true);
    // New traffic belongs above the window: counted, not inserted.
    db.push(flow(101));
    emit({ type: 'flow.new', flow: flow(101) });
    expect(ids()).toEqual(span(30, 1));
    while (await loadNewer()) expect(store.size).toBeLessThanOrEqual(30);
    expect(hist.slid).toBe(false);
    expect(ids()).toEqual(span(101, 72));
    await loadMore();
    expect(ids().at(-1)).toBeLessThan(72);
  });

  it('live traffic pushes the oldest out, and they are loaded again', async () => {
    for (let i = 101; i <= 200; i++) {
      db.push(flow(i));
      emit({ type: 'flow.new', flow: flow(i) });
    }
    expect(ids()).toEqual(span(200, 171));
    expect(hist.total).toBe(200);
    await loadMore();
    expect(ids()).toEqual(span(190, 161));
  });

  it('newer flows are found across a wide gap of ids that do not match', async () => {
    for (const f of db) f.host = f.id <= 40 || f.id > 95 ? 'a' : 'b';
    hist.query.host = 'a';
    await reload();
    while (await loadMore());
    expect(ids()).toEqual(span(30, 1));
    while (await loadNewer());
    expect(ids()).toEqual([...span(100, 96), ...span(40, 16)]);
    hist.query.host = '';
  });

  it('a reload that fails is tried again, so a deletion does not leave the list empty', async () => {
    vi.useFakeTimers();
    failing = true;
    emit({ type: 'flows.cleared' });
    await vi.advanceTimersByTimeAsync(2000);
    expect(store.size).toBe(0);
    failing = false;
    await vi.advanceTimersByTimeAsync(11_000);
    expect(store.size).toBe(10);
    vi.useRealTimers();
  });
});
