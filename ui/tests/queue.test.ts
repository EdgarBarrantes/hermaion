// The held queue kept by steps: it has to end equal to Hermaion's own, whatever was lost or late.
import { describe, expect, it, vi } from 'vitest';
import { applyStep, emptyQueue, QueueSync } from '../src/state/queue';
import type { Flow, InterceptState, InterceptStep } from '../src/lib/types';

const summary = (id: number) => ({ id, flow_id: id, kind: 'request' as const, summary: {} as Flow });

/** Hermaion's side: a queue that changes and says so. */
class Server {
  state = emptyQueue();
  ids = 0;
  private step(added: ReturnType<typeof summary> | null, removed: number[]): InterceptStep {
    const { queue, ...rest } = this.state;
    return { ...rest, added, removed };
  }
  add() {
    const item = summary(++this.ids);
    this.state = { ...this.state, seq: this.state.seq + 1, queue: [...this.state.queue, { ...item, message: null }] };
    this.state.queued = this.state.queue.length;
    return this.step(item, []);
  }
  remove(ids: number[]) {
    this.state = { ...this.state, seq: this.state.seq + 1, queue: this.state.queue.filter((q) => !ids.includes(q.id)) };
    this.state.queued = this.state.queue.length;
    return this.step(null, ids);
  }
  pass() {
    this.state = { ...this.state, seq: this.state.seq + 1, passed: this.state.passed + 1 };
    return this.step(null, []);
  }
}
const ids = (s: InterceptState) => s.queue.map((q) => q.id);
const flush = async () => {
  for (let i = 0; i < 5; i++) await Promise.resolve();
};

describe('one step', () => {
  const server = new Server();
  const one = server.add();
  const s = applyStep(emptyQueue(), one) as InterceptState;
  it('the next number adds at the end, without a message', () => {
    expect([s.seq, s.queued, ids(s), s.queue[0].message]).toEqual([1, 1, [1], null]);
  });
  it('an older number is already in the state', () => {
    expect(applyStep({ ...s, seq: 5 }, one)).toEqual({ ...s, seq: 5 });
  });
  it('the same number is in the state too', () => {
    expect(applyStep(s, { ...one, passed: 9, removed: [1] })).toBe(s);
  });
  it('a passed message takes a number of its own', () => {
    const after = applyStep(s, server.pass()) as InterceptState;
    expect([after.seq, after.passed, after.queue]).toEqual([2, 1, s.queue]);
  });
  it('a number further on is a gap', () => {
    expect(applyStep(emptyQueue(), { ...one, seq: 2 })).toBe('gap');
  });
});

describe('random adds, removes, losses and late answers', () => {
  let seed = 1;
  const rnd = (n: number) => (seed = (seed * 48271) % 2147483647) % n;

  for (let run = 1; run <= 300; run++)
    it(`run ${run}`, async () => {
      seed = run * 7919;
      const server = new Server();
      const wire: InterceptStep[] = [];
      /** Answers asked for and not yet given: each was read when it was asked for. */
      const asked: (() => void)[] = [];
      let loads = 0;
      const sync = new QueueSync(
        () => {
          loads++;
          const answer = structuredClone(server.state);
          return new Promise((r) => asked.push(() => r(answer)));
        },
        () => {},
      );
      sync.load();
      let lost = 0;
      for (let i = 0; i < 200; i++) {
        const what = rnd(10);
        if (what < 4) wire.push(server.add());
        else if (what < 6 && server.state.queue.length) wire.push(server.remove(ids(server.state).filter(() => !rnd(3))));
        else if (what === 6) wire.push(server.pass());
        else if (what === 7 && wire.length) {
          wire.splice(rnd(wire.length), 1);
          lost++;
        } else if (what === 8) sync.steps(wire.splice(0, 1 + rnd(wire.length + 1)));
        else if (asked.length) {
          asked.splice(rnd(asked.length), 1)[0]();
          await flush();
        }
      }
      // One more change, so that a loss at the very end shows as a gap.
      wire.push(server.add());
      sync.steps(wire.splice(0));
      for (let i = 0; asked.length && i < 20; i++) {
        asked.shift()!();
        await flush();
      }
      expect(asked.length).toBe(0);
      expect(ids(sync.state)).toEqual(ids(server.state));
      expect([sync.state.seq, sync.state.queued, sync.state.passed]).toEqual([server.state.seq, server.state.queued, server.state.passed]);
      // One read at the start, then at most one for each lost step.
      expect(loads).toBeLessThanOrEqual(1 + lost);
    });
});

describe('loading', () => {
  it('asks once for a gap, however many steps follow it', async () => {
    const server = new Server();
    const answers: (() => void)[] = [];
    const fetch = vi.fn(() => {
      const answer = structuredClone(server.state);
      return new Promise<InterceptState>((r) => answers.push(() => r(answer)));
    });
    const sync = new QueueSync(fetch, () => {});
    sync.load();
    answers.shift()!();
    await flush();
    server.add();
    sync.steps([server.add()]);
    for (let i = 0; i < 20; i++) sync.steps([server.add()]);
    expect(fetch).toHaveBeenCalledTimes(2);
    answers.shift()!();
    await flush();
    expect(ids(sync.state)).toEqual(ids(server.state));
  });

  it('after a reconnect takes the answer of a Hermaion that counts from the start again', async () => {
    let server = new Server();
    const sync = new QueueSync(async () => structuredClone(server.state), () => {});
    await sync.load();
    sync.steps([server.add(), server.add()]);
    server = new Server();
    await sync.restart();
    expect([sync.state.seq, ids(sync.state)]).toEqual([0, []]);
    sync.steps([server.add()]);
    expect(ids(sync.state)).toEqual([1]);
  });

  it('forgets everything when the socket closes, a read under way included', async () => {
    let server = new Server();
    const answers: (() => void)[] = [];
    const sync = new QueueSync(() => {
      const answer = structuredClone(server.state);
      return new Promise<InterceptState>((r) => answers.push(() => r(answer)));
    }, () => {});
    server.add();
    server.add();
    sync.load();
    sync.forget();
    answers.shift()!();
    await flush();
    expect([sync.known, sync.state.seq, ids(sync.state)]).toEqual([false, 0, []]);
    // A Hermaion that counts from the start again: its low numbers are not "old".
    server = new Server();
    const again = sync.restart();
    answers.shift()!();
    await again;
    sync.steps([server.add()]);
    expect([sync.known, ids(sync.state)]).toEqual([true, [1]]);
  });

  it('retries a failed read and keeps the steps meanwhile', async () => {
    vi.useFakeTimers();
    const server = new Server();
    let down = true;
    const failed = vi.fn();
    const sync = new QueueSync(
      async () => {
        if (down) throw new Error('no');
        return structuredClone(server.state);
      },
      () => {},
      failed,
      [10],
    );
    await sync.load();
    sync.steps([server.add()]);
    await vi.advanceTimersByTimeAsync(30);
    down = false;
    await vi.advanceTimersByTimeAsync(30);
    vi.useRealTimers();
    expect([ids(sync.state), failed.mock.calls.length]).toEqual([[1], 1]);
  });
});
