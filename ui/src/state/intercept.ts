// Held messages: the edits kept for them, and forwarding all of them.
import type { api } from '../lib/api';
import type { InterceptItem } from '../lib/types';

/** Item ids start again when Hermes restarts, so an id alone does not name a message. */
export const sameHeld = (a: InterceptItem, b: InterceptItem) =>
  a.id === b.id && a.flow_id === b.flow_id && a.kind === b.kind && a.message.raw_b64 === b.message.raw_b64;

export class Drafts<T> {
  private map = new Map<number, { item: InterceptItem; value: T }>();
  get(item: InterceptItem): T | undefined {
    const d = this.map.get(item.id);
    return d && sameHeld(d.item, item) ? d.value : undefined;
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
}

/**
 * Forwards the edited messages first, then releases the rest. Any failure throws before the
 * release, which would otherwise send an edited message in its original form.
 */
export async function forwardAll(
  queue: InterceptItem[],
  output: (item: InterceptItem) => string | undefined,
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
