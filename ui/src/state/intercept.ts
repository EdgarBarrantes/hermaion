// Held messages: the edits kept for them, and forwarding all of them.
import type { api } from '../lib/api';
import type { HeldItem, InterceptItem } from '../lib/types';

/** Item ids start again when Hermaion restarts, so an id alone does not name a message. */
export const sameHeld = (a: HeldItem, b: HeldItem) =>
  a.id === b.id && a.flow_id === b.flow_id && a.kind === b.kind && a.summary.ts === b.summary.ts && (!a.message || !b.message || a.message.raw_b64 === b.message.raw_b64);

export class Drafts<T> {
  private map = new Map<number, { item: InterceptItem; value: T }>();
  get size() {
    return this.map.size;
  }
  get(item: HeldItem): T | undefined {
    const d = this.map.get(item.id);
    return d && sameHeld(d.item, item) ? d.value : undefined;
  }
  /** The message the draft was made from, with its content. */
  item(id: number): InterceptItem | undefined {
    return this.map.get(id)?.item;
  }
  set(item: InterceptItem, value: T) {
    this.map.set(item.id, { item, value });
  }
  delete(id: number) {
    this.map.delete(id);
  }
  clear() {
    this.map.clear();
  }
  /** Drops the drafts of messages that are no longer held, however they were released. */
  keep(queue: HeldItem[]) {
    const held = new Map(queue.map((q) => [q.id, q]));
    for (const [id, d] of this.map) {
      const q = held.get(id);
      if (!q || !sameHeld(d.item, q)) this.map.delete(id);
    }
  }
}

/**
 * Forwards the edited messages first, then releases the rest. Any failure throws before the
 * release, which would otherwise send an edited message in its original form.
 */
export async function forwardAll(
  queue: HeldItem[],
  output: (item: HeldItem) => string | undefined,
  send: Pick<typeof api, 'forward' | 'forwardAll'>,
  sent: (id: number) => void = () => {},
) {
  for (const item of [...queue]) {
    try {
      const raw = output(item);
      if (raw === undefined) continue;
      await send.forward(item.id, raw);
    } catch (e) {
      throw new Error(`An edited ${item.kind} was not forwarded, so nothing else was released. ${e instanceof Error ? e.message : String(e)}`);
    }
    sent(item.id);
  }
  return send.forwardAll();
}
