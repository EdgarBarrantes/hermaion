// The frames of one WebSocket: fetched in pages, extended by live events, capped.
import type { WsMessage } from '../lib/types';

export const FRAME_STEP = 5000;
const PAGE = 1000;

export class FrameList {
  /** Contiguous from the first frame, in id order. */
  frames: WsMessage[] = [];
  /** True when frames beyond the cap exist. */
  more = false;
  private cap: number;
  private running: Promise<void> | null = null;
  private again = false;
  private waiting: WsMessage[] = [];

  constructor(
    private fetch: (after_id: number, limit: number) => Promise<WsMessage[]>,
    private changed: () => void,
    private step = FRAME_STEP,
  ) {
    this.cap = step;
  }

  /** Fetches whatever follows the last frame held: the first load, and after a reconnect. */
  sync(): Promise<void> {
    if (this.running) {
      this.again = true;
      return this.running;
    }
    this.running = this.pages().finally(() => (this.running = null));
    return this.running;
  }

  loadMore(): Promise<void> {
    this.cap += this.step;
    this.more = false;
    return this.sync();
  }

  live(list: WsMessage[]) {
    if (this.running) {
      // Beyond the cap they are dropped here and fetched when asked for.
      for (const f of list) {
        if (this.waiting.length <= this.cap) this.waiting.push(f);
      }
    } else if (!this.more) {
      this.append(list);
      this.changed();
    }
  }

  private append(list: WsMessage[]) {
    let last = this.frames.at(-1)?.id ?? 0;
    for (const f of list) {
      if (f.id <= last) continue;
      if (this.frames.length >= this.cap) {
        this.more = true;
        return;
      }
      this.frames.push(f);
      last = f.id;
    }
  }

  private async pages() {
    try {
      do {
        this.again = false;
        while (this.frames.length < this.cap) {
          const limit = Math.min(PAGE, this.cap - this.frames.length);
          const page = await this.fetch(this.frames.at(-1)?.id ?? 0, limit);
          this.append(page);
          this.changed();
          if (page.length < limit) break;
        }
        this.more = this.frames.length >= this.cap && (await this.fetch(this.frames.at(-1)!.id, 1)).length > 0;
      } while (this.again);
      this.append(this.waiting);
    } finally {
      this.waiting = [];
      this.changed();
    }
  }
}
