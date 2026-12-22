// The WebSocket frame list: no hidden holes.
import { describe, expect, it } from 'vitest';
import { FrameList } from '../src/state/frames';
import type { WsMessage } from '../src/lib/types';

const frame = (id: number, data = ''): WsMessage => ({ id, flow_id: 1, ts: id, dir: 'in', opcode: 'text', data_b64: data, len: 0, stored: 0 });
const many = (n: number) => Array.from({ length: n }, (_, i) => frame(i + 1));
const unbroken = (l: FrameList) => l.frames.every((f, i) => f.id === i + 1);
const make = (all: WsMessage[], fails: (call: number) => boolean, step?: number) => {
  let calls = 0;
  return new FrameList(async (after, limit) => {
    if (fails(++calls)) throw new Error('network');
    return all.filter((f) => f.id > after).slice(0, limit);
  }, () => {}, step, [0, 0]);
};

describe('WebSocket frames', () => {
  it('a page that fails once is asked for again', async () => {
    const list = make(many(3000), (n) => n === 2);
    await list.sync();
    expect([list.frames.length, list.failed]).toEqual([3000, false]);
  });

  it('a page that keeps failing leaves a marked end, not a hole, and retry fills it', async () => {
    const all = many(3000);
    let down = true;
    const list = make(all, (n) => down && n > 1);
    await list.sync();
    expect([list.frames.length, list.failed]).toEqual([1000, true]);
    all.push(frame(3001));
    list.live([frame(3001)]);
    expect(list.frames.length).toBe(1000);
    expect(unbroken(list)).toBe(true);
    down = false;
    await list.sync();
    expect([list.frames.length, list.failed]).toEqual([3001, false]);
    expect(unbroken(list)).toBe(true);
  });

  it('a short page with more to come is not taken for the last one', async () => {
    const all = many(50);
    const list = new FrameList(async (after) => {
      const messages = all.filter((f) => f.id > after).slice(0, 7);
      return { messages, more: (messages.at(-1)?.id ?? 50) < 50 };
    }, () => {});
    await list.sync();
    expect(list.frames.length).toBe(50);
  });

  it('frames recorded without an event are fetched before later ones are added', async () => {
    const all = many(10);
    const list = make(all, () => false);
    await list.sync();
    for (let i = 11; i <= 300; i++) all.push(frame(i));
    all.push(frame(301));
    list.behind();
    list.live([frame(301)]);
    await list.sync();
    expect(list.frames.length).toBe(301);
    expect(unbroken(list)).toBe(true);
  });

  it('stops at its byte budget', async () => {
    const data = 'A'.repeat(1 << 20);
    const list = new FrameList(async (after) => ({ messages: after < 200 ? [frame(after + 1, data)] : [], more: after < 199 }), () => {}, 5000, [0], 8 << 20);
    await list.sync();
    while (list.more && !list.full) await list.loadMore();
    expect([list.frames.length, list.full]).toEqual([8, true]);
  });
});
