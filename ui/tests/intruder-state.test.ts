// The Intruder's state: counting without transforming, deleted attacks, and its bounds.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError, type AttackSpec } from '../src/lib/api';
import { countLines, linesOf, SortedResults, transformPayload } from '../src/lib/intruder';
import type { Attack, AttackResult, AttackSetup } from '../src/lib/types';

const socket = vi.hoisted(() => ({ h: null as any }));
vi.mock('../src/lib/events', () => ({ connectEvents: (h: any) => ((socket.h = h), () => {}) }));
vi.hoisted(() => {
  const g = globalThis as any;
  g.location = { hash: '' };
  g.localStorage = { getItem: () => null, setItem: () => {}, removeItem: () => {} };
  g.addEventListener = () => {};
});
const { app, start } = await import('../src/state/app.svelte');
const state = await import('../src/state/intruder.svelte');
const { intr, results, limits, select, showPage, removeAttack, plannedCount, setAt, startAttack, loadSetup, repeatAttack } = state;

const attack = (id: number, sent = 0, created = id): Attack => ({ id, name: 'a', state: 'running', mode: 'sniper', target: { scheme: 'http', host: 'h', port: 80 }, total: 1000, sent, created });
const result = (n: number): AttackResult => ({ n, payloads: ['p' + n], flow_id: n, status: 200, resp_len: n % 7, duration_ms: 1, error: null });
const progress = (a: Attack, n: number) => socket.h.batch([{ type: 'intruder.progress', attack: { ...a, sent: n }, result: result(n) }]);
let total = 0;
vi.spyOn(api, 'status').mockResolvedValue({ flows: 0 } as any);
vi.spyOn(api, 'intercept').mockResolvedValue({ queue: [] } as any);
vi.spyOn(api, 'deleteAttack').mockResolvedValue({ ok: true });
vi.spyOn(api, 'attack').mockImplementation(async (id) => ({ attack: attack(id), setup: null, payloads_note: null }));
vi.spyOn(api, 'results').mockImplementation(async (id, after = 0) => ({ attack: attack(id, total), results: Array.from({ length: Math.max(0, Math.min(1000, total - after)) }, (_, i) => result(after + i + 1)) }));
start();

describe('Intruder', () => {
  beforeEach(async () => {
    total = 0;
    intr.attacks = [];
    await select(null);
  });

  it('counts the planned requests without transforming a single payload', () => {
    const enc = vi.spyOn(globalThis, 'encodeURIComponent');
    const b64 = vi.spyOn(globalThis, 'btoa');
    intr.template.text = 'x=a';
    intr.positions = [{ from: 2, to: 3 }];
    Object.assign(setAt(0), { text: '1\n2\n3\n', transforms: ['url', 'base64'] });
    expect(plannedCount()).toBe(3);
    expect([enc.mock.calls.length, b64.mock.calls.length]).toEqual([0, 0]);
    enc.mockRestore();
    b64.mockRestore();
    for (const t of ['', 'a', 'a\n', 'a\n\n', 'a\nb', '\n', 'a\r\nb\r\n']) expect(countLines(t)).toBe(linesOf(t).length);
  });

  it('encodes a very long payload', () => {
    expect(transformPayload('A'.repeat(300_000), ['base64']).length).toBe(400_000);
  });

  it('a progress event queued before a deletion does not bring the attack back', async () => {
    intr.attacks = [attack(1)];
    await removeAttack(1);
    progress(attack(1), 5);
    expect(intr.attacks).toEqual([]);
    // A later attack may be given the same id.
    progress(attack(1, 0, 99), 1);
    expect(intr.attacks.length).toBe(1);
  });

  it('holds one page of results and fetches the others when asked', async () => {
    limits.page = 2000;
    total = 5000;
    intr.attacks = [attack(2, total)];
    await select(2);
    expect([results.length, results[0].n, results.at(-1)!.n]).toEqual([2000, 1, 2000]);
    progress(attack(2), 5001);
    expect(results.length).toBe(2000);
    await showPage(2);
    expect(results.map((r) => r.n)).toEqual([...Array.from({ length: 1000 }, (_, i) => 4001 + i)]);
    progress(attack(2), 5001);
    expect(results.at(-1)!.n).toBe(5001);
    limits.page = 100_000;
  });

  it('keeps results sorted as they arrive, the same as sorting them all', () => {
    const s = new SortedResults();
    const list: AttackResult[] = [];
    for (let batch = 0; batch < 20; batch++) {
      for (let i = 0; i < 37; i++) list.push(result(((batch * 37 + i) * 7919) % 100_003));
      const { rows } = s.update(list, 'resp_len', -1, 0);
      expect(rows.map((r) => r.n)).toEqual([...list].sort((a, b) => (a.resp_len === b.resp_len ? a.n - b.n : (a.resp_len! < b.resp_len! ? 1 : -1))).map((r) => r.n));
    }
    for (let i = 0; i < 100; i++) list.push({ ...result(200_000 + i), status: 404, resp_len: 9 });
    expect(s.update(list, 'resp_len', -1, 0).usual).toEqual({ status: 200, len: expect.any(Number) });
    for (let i = 0; i < 1000; i++) list.push({ ...result(300_000 + i), status: 404, resp_len: 9 });
    expect(s.update(list, 'resp_len', -1, 0).usual).toEqual({ status: 404, len: 9 });
  });
});

describe('an attack that was run before', () => {
  const setup: AttackSetup = {
    name: 'old', target: { scheme: 'http', host: 'h', port: 8 }, mode: 'pitchfork', template_b64: btoa('a=\xc3\xa9&b=\xc2\xa7'), positions: [[2, 4], [7, 9]],
    payload_sets: [['1', ''], ['x', 'y']], concurrency: 7, delay_ms: 3, update_content_length: false, new_connection_per_request: true,
  };
  const posted: AttackSpec[] = [];
  vi.spyOn(api, 'startAttack').mockImplementation(async (spec) => (posted.push(spec), attack(9)));

  it('is loaded back into the form and starts the same again', async () => {
    intr.detail = { attack: attack(3), setup, payloads_note: null };
    loadSetup();
    expect(intr.template.text).toBe('a=é&b=§');
    expect(intr.positions.map((p) => intr.template.text.slice(p.from, p.to))).toEqual(['é', '§']);
    expect([intr.mode, intr.concurrency, intr.delay, intr.updateLength, intr.newConnection, intr.target.port]).toEqual(['pitchfork', 7, 3, false, true, 8]);
    expect(intr.sets.map((s) => linesOf(s.text))).toEqual(setup.payload_sets);
    await startAttack();
    expect(posted.at(-1)).toEqual(setup);
  });
  it('is repeated as it was, whatever the form says now', async () => {
    intr.detail = { attack: attack(3), setup, payloads_note: null };
    intr.template.text = 'other';
    await repeatAttack();
    expect(posted.at(-1)).toEqual(setup);
  });
  it('without stored payloads is not repeated', async () => {
    const before = posted.length;
    intr.detail = { attack: attack(3), setup: { ...setup, payload_sets: null }, payloads_note: 'too large' };
    await repeatAttack();
    loadSetup();
    expect([posted.length, intr.sets.map((s) => s.text)]).toEqual([before, ['']]);
  });
});

describe('a refused start', () => {
  const refuse = async (message: string, status = 400) => {
    vi.spyOn(api, 'startAttack').mockRejectedValueOnce(new ApiError(message, status));
    intr.template = { text: 'x=a' };
    intr.positions = [{ from: 2, to: 3 }];
    Object.assign(setAt(0), { text: '1', transforms: [] });
    app.toasts = [];
    await startAttack();
    return [intr.targetError?.text ?? null, app.toasts.length];
  };
  it('for its target stays beside the field', async () => {
    for (const m of ['target.host must be a host name (… its xn-- form)', 'cannot resolve nope.lab (the target): it has no address; nothing was sent', "the target is one of Hermaion's own listeners; Hermaion never sends to itself"]) expect(await refuse(m)).toEqual([m, 0]);
  });
  it('for anything else is a toast', async () => {
    expect(await refuse('positions are out of order')).toEqual([null, 1]);
  });
});
