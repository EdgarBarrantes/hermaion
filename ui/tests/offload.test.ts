// Background jobs: a worker that hangs or dies is reported, and the next job gets a new one.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { offload, JOB_TIMEOUT } from '../src/lib/offload';

class Fake {
  static made: Fake[] = [];
  dead = false;
  onmessage: ((e: any) => void) | null = null;
  onerror: ((e: any) => void) | null = null;
  constructor() {
    Fake.made.push(this);
  }
  postMessage() {}
  terminate() {
    this.dead = true;
  }
}
const job = { op: 'diff', a: 'a', b: 'b', by: 'lines' } as const;

describe('offload', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    Fake.made = [];
  });

  it('gives up on a job that never answers, and starts a new worker for the next', async () => {
    vi.useFakeTimers();
    vi.stubGlobal('Worker', Fake);
    const o = offload();
    const first = expect(o.run(job)).rejects.toThrow(/too long/);
    await vi.advanceTimersByTimeAsync(JOB_TIMEOUT);
    await first;
    expect(Fake.made[0].dead).toBe(true);
    const second = o.run(job);
    Fake.made[1].onmessage!({ data: { ok: { ops: [], note: '' } } });
    await expect(second).resolves.toEqual({ ops: [], note: '' });
  });

  it('reports a crash', async () => {
    vi.stubGlobal('Worker', Fake);
    const o = offload();
    const p = expect(o.run(job)).rejects.toThrow(/background/i);
    Fake.made[0].onerror!({ message: '' });
    await p;
    expect(Fake.made[0].dead).toBe(true);
  });
});
