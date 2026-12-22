// Random interleavings of traffic, filter changes, paging, resync, failed requests and deletion
// against a model server with latency. FUZZ_RUNS=2000 for a long run.
import { expect, it, vi } from 'vitest';
import { api } from '../src/lib/api';
import { flowMatches } from '../src/lib/flowstore';
import type { Flow, FlowQuery } from '../src/lib/types';

const socket = vi.hoisted(() => ({ h: null as any }));
vi.mock('../src/lib/events', () => ({ connectEvents: (h: any) => ((socket.h = h), () => {}) }));
vi.hoisted(() => {
  const g = globalThis as any;
  g.location = { hash: '' };
  g.localStorage = { getItem: () => null, setItem: () => {}, removeItem: () => {} };
  g.addEventListener = () => {};
});
vi.useFakeTimers();
const { app, start } = await import('../src/state/app.svelte');
const { hist, reload, store, loadMore, limits } = await import('../src/state/history.svelte');

const RUNS = Number(process.env.FUZZ_RUNS ?? 100);
const PAGE = 5;
limits.page = PAGE;
let seed = 1;
const rnd = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
let db: any[] = [];
let next = 1;
let queue: any[] = [];
let failing = 0;
const match = (f: Flow, p: FlowQuery) => flowMatches(f, p) && (!p.q || f.path.includes(p.q));
vi.spyOn(api, 'status').mockResolvedValue({ flows: 0 } as any);
vi.spyOn(api, 'intercept').mockResolvedValue({ queue: [] } as any);
vi.spyOn(api, 'flows').mockImplementation((p: any, sig?: AbortSignal) => new Promise((ok, no) => {
  sig?.addEventListener('abort', () => no(new Error('aborted')));
  const read = rnd(80);
  const back = rnd(80);
  const fail = failing > 0 && rnd(3) === 0;
  if (fail) failing--;
  setTimeout(() => {
    if (fail) return no(new Error('network'));
    const all = db.filter((f) => match(f, p)).sort((a, b) => b.id - a.id);
    const flows = all.filter((f) => f.id < (p.before_id ?? 1e12) && f.id > (p.after_id ?? 0)).slice(0, Math.min(PAGE, p.limit ?? PAGE)).map((f) => ({ ...f }));
    setTimeout(() => ok({ flows, total: all.length }), back);
  }, read);
}));
const ev = (e: unknown) => queue.push(JSON.parse(JSON.stringify(e)));
start();
app.connection = 'open';
setInterval(() => {
  const b = queue;
  queue = [];
  if (b.length) setTimeout(() => socket.h.batch(b), 5);
}, 50);

for (const mode of ['plain', 'filter', 'search']) {
  it(`history stays right under random traffic: ${mode}`, async () => {
    let wrong = 0;
    const kinds: Record<string, number> = {};
    let sample = '';
    seed = Number(process.env.FUZZ_SEED ?? 1);
    for (let run = 0; run < RUNS; run++) {
      db = [];
      queue = [];
      store.clear();
      hist.total = 0;
      failing = 0;
      Object.assign(hist.query, { q: mode === 'search' ? 'x' : '', status: mode === 'filter' ? '500' : '' });
      for (let i = 0, n = rnd(14); i < n; i++) db.push({ id: next++, status: [200, 500][rnd(2)], path: ['x', 'y'][rnd(2)], method: 'GET', host: 'h', ts: 1, comment: '' });
      reload();
      await vi.advanceTimersByTimeAsync(rnd(200));
      const log: string[] = [];
      for (let k = 0; k < 14; k++) {
        const op = rnd(13);
        if (op < 5) {
          const f = { id: next++, status: null as number | null, path: ['x', 'y'][rnd(2)], method: 'GET', host: 'h', ts: 1, comment: '' };
          db.push(f);
          ev({ type: 'flow.new', flow: f });
          log.push('new ' + f.id);
          setTimeout(() => {
            if (!db.includes(f)) return;
            f.status = [200, 500][rnd(2)];
            ev({ type: 'flow.update', flow: f });
          }, 10 + rnd(1200));
        } else if (op < 7 && db.length) {
          const f = db[rnd(db.length)];
          f.comment = 'c' + k;
          ev({ type: 'flow.update', flow: f });
          log.push('annotate ' + f.id);
        } else if (op === 7) {
          loadMore();
          log.push('more');
        } else if (op === 8) {
          reload();
          log.push('reload');
        } else if (op === 9) {
          socket.h.resync();
          log.push('resync');
        } else if (op === 10 && db.length) {
          db.splice(rnd(db.length), 1);
          ev({ type: 'flows.cleared' });
          log.push('delete one');
        } else if (op === 11 && process.env.FUZZ_FAIL !== '0') {
          failing = 1 + rnd(2);
          log.push('fail');
        }
        await vi.advanceTimersByTimeAsync(rnd(250));
      }
      failing = 0;
      await vi.advanceTimersByTimeAsync(30_000);
      const want = db.filter((f) => match(f, hist.query)).sort((a, b) => b.id - a.id);
      const got = store.rows;
      const min = got.length ? got.at(-1)!.id : Infinity;
      const k = new Set<string>();
      if (new Set(got.map((f) => f.id)).size !== got.length) k.add('duplicate row');
      for (const f of want.filter((f) => f.id >= min)) {
        const g = store.get(f.id);
        if (!g) k.add('missing row');
        else if (g.status !== f.status) k.add(g.status === null ? 'stuck pending' : 'stale status');
        else if (g.comment !== f.comment) k.add('stale comment');
      }
      if (want.length && !got.length) k.add('empty list');
      for (const g of got) if (!want.some((f) => f.id === g.id)) k.add('extra row');
      if (hist.total !== want.length) k.add('wrong total');
      if (k.size) {
        wrong++;
        for (const x of k) kinds[x] = (kinds[x] ?? 0) + 1;
        if (!sample) sample = [...k] + ' | ' + log.join(', ');
      }
    }
    expect({ wrong, kinds, sample }).toEqual({ wrong: 0, kinds: {}, sample: '' });
  }, 600_000);
}
