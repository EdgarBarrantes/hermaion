// Edits of held messages live exactly as long as the message is held.
import { describe, expect, it } from 'vitest';
import { Drafts, sameHeld } from '../src/state/intercept';
import type { HeldItem, InterceptItem } from '../src/lib/types';

const item = (id: number, raw = 'b3JpZw=='): InterceptItem => ({ id, flow_id: id, kind: 'request', summary: {} as any, message: { raw_b64: raw, head_len: 0, body_len: 0, truncated: false, content_encoding: null, decoded: false } });
const bare = (id: number): HeldItem => ({ ...item(id), message: null });

describe('intercept drafts', () => {
  it('are dropped when their message was released somewhere else', () => {
    const drafts = new Drafts<string>();
    drafts.set(item(1), 'one');
    drafts.set(item(2), 'two');
    drafts.keep([item(2)]);
    expect([drafts.size, drafts.get(item(2))]).toEqual([1, 'two']);
    // The same id for another message, after a restart.
    drafts.keep([item(2, 'bmV3')]);
    expect(drafts.size).toBe(0);
  });

  it('survive a queue that lists the message without its content', () => {
    const drafts = new Drafts<string>();
    drafts.set(item(1), 'one');
    drafts.keep([bare(1)]);
    expect(drafts.get(bare(1))).toBe('one');
    expect(drafts.item(1)!.message.raw_b64).toBe('b3JpZw==');
    expect(sameHeld(bare(1), bare(2))).toBe(false);
    // The same ids after a restart, for a request of another time.
    expect(sameHeld(bare(1), { ...bare(1), summary: { ts: 2 } as any })).toBe(false);
  });
});
