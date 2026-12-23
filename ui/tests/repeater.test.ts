// The Repeater's per-tab switches and the saving of tabs.
import { describe, expect, it, vi } from 'vitest';
import type { RepeaterTab } from '../src/lib/types';

const local = vi.hoisted(() => {
  const g = globalThis as any;
  const map = new Map<string, string>([['hermaion.repeater', JSON.stringify({ 1: { updateLength: false, http2: false }, 2: { updateLength: false, http2: true } })]]);
  g.location = { hash: '' };
  g.localStorage = { getItem: (k: string) => map.get(k) ?? null, setItem: (k: string, v: string) => map.set(k, v), removeItem: (k: string) => map.delete(k) };
  g.addEventListener = () => {};
  return map;
});

const tab = (id: number): RepeaterTab => ({ id, name: 'T' + id, target: { scheme: 'http', host: 'a', port: 80 }, raw_b64: 'R0VU', history: [] });
const fake = vi.hoisted(() => ({ server: [] as any[], hold: false, held: [] as (() => void)[], puts: [] as any[] }));
vi.mock('../src/lib/api', () => ({
  api: {
    tabs: async () => structuredClone(fake.server),
    setTabs: (t: any[]) => {
      fake.puts.push(structuredClone(t));
      const done = () => ((fake.server = structuredClone(t)), t);
      return fake.hold ? new Promise((ok) => fake.held.push(() => ok(done()))) : Promise.resolve(done());
    },
  },
}));
fake.server = [tab(1), tab(2)];

// Each page load imports the module again, which is slow on a busy machine.
vi.setConfig({ testTimeout: 30_000 });

const wait = () => new Promise((r) => setTimeout(r, 500));
/** A page load: the module starts again, the server and localStorage stay. */
async function open() {
  vi.resetModules();
  const m = await import('../src/state/repeater.svelte');
  await m.loadTabs();
  return m;
}
const flags = (m: Awaited<ReturnType<typeof open>>) => m.rep.tabs.map((t) => [m.tabUi(t).updateLength, m.tabUi(t).http2]);

describe('Repeater switches', () => {
  it('toggling one tab after a reload leaves the others as they were', async () => {
    let m = await open();
    expect(flags(m)).toEqual([[false, false], [false, true]]);
    m.setUi(m.rep.tabs[0], { updateLength: true });
    m.setUi(m.rep.tabs[0], { updateLength: false });
    await wait();
    m = await open();
    expect(flags(m)).toEqual([[false, false], [false, true]]);
    // They moved from the browser to the tabs, which the project stores.
    expect(local.has('hermaion.repeater')).toBe(false);
    expect(fake.server.map((t) => [t.update_length, t.http2])).toEqual([[false, false], [false, true]]);
  });

  it('a new HTTP/2 tab is stored as one before anything is toggled', async () => {
    const m = await open();
    await m.newTab(undefined, true);
    await wait();
    expect(fake.server.at(-1)!.http2).toBe(true);
  });

  it('never has two saves in flight, so an older list cannot land last', async () => {
    const m = await open();
    await wait();
    fake.puts.length = 0;
    fake.hold = true;
    m.rep.tabs[0].name = 'first';
    m.save();
    await wait();
    m.rep.tabs[0].name = 'second';
    m.save();
    await wait();
    expect(fake.puts.length).toBe(1);
    fake.hold = false;
    fake.held.shift()!();
    await wait();
    expect(fake.puts.length).toBe(2);
    expect(fake.server[0].name).toBe('second');
  });
});
