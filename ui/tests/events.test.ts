// The events socket when there are too many windows.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { connectEvents, FULL_RETRY_MS } from '../src/lib/events';

class Socket {
  static all: Socket[] = [];
  onopen?: () => void;
  onmessage?: (m: { data: string }) => void;
  onclose?: (e: { code: number }) => unknown;
  constructor() {
    Socket.all.push(this);
  }
  close() {}
}
const last = () => Socket.all.at(-1)!;
let states: string[] = [];
let resyncs = 0;
let stop: () => void;

beforeEach(() => {
  vi.useFakeTimers();
  Socket.all = [];
  states = [];
  resyncs = 0;
  vi.stubGlobal('WebSocket', Socket);
  vi.stubGlobal('location', { protocol: 'http:', host: 'x' });
  vi.stubGlobal('document', { hidden: false });
  vi.stubGlobal('requestAnimationFrame', (f: () => void) => setTimeout(f, 16));
  vi.stubGlobal('fetch', async () => ({ ok: true }));
  stop = connectEvents({ state: (s) => states.push(s), resync: () => resyncs++, batch: () => {} });
});
afterEach(() => {
  stop();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** Accepted, then closed, as Hermaion does with one socket too many. */
async function turnedAway() {
  last().onopen!();
  await last().onclose!({ code: 4009 });
}

describe('close code 4009', () => {
  it('says there are too many windows at once, asks again slowly and never claims to be live meanwhile', async () => {
    await turnedAway();
    expect(states.at(-1)).toBe('full');
    await vi.advanceTimersByTimeAsync(FULL_RETRY_MS - 1);
    expect(Socket.all).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    states = [];
    await turnedAway();
    expect(states).toEqual(['full']);
    expect(resyncs).toBe(0);
  });
  it('is live and reads again once a socket stays', async () => {
    await turnedAway();
    await vi.advanceTimersByTimeAsync(FULL_RETRY_MS);
    states = [];
    last().onopen!();
    expect(states).toEqual([]);
    await vi.advanceTimersByTimeAsync(600);
    expect([states, resyncs]).toEqual([['open'], 1]);
  });
  it('still knows a refused handshake by the API answering', async () => {
    await last().onclose!({ code: 1006 });
    await vi.advanceTimersByTimeAsync(600);
    await last().onclose!({ code: 1006 });
    expect(states.at(-1)).toBe('full');
  });
});
