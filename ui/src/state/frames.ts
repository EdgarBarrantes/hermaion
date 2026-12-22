// The frames of one WebSocket: fetched in pages, extended by live events, capped.
import type { WsMessage } from '../lib/types';

export const FRAME_STEP = 5000;
/** Most payload held for one WebSocket, counted as base64 characters. */
export const FRAME_BYTES = 64 * 1024 * 1024;
const PAGE = 1000;

/** What one request gives. `more` is false on the last page; a short page need not be it. */
type Page = WsMessage[] | { messages: WsMessage[]; more?: boolean };

export class FrameList {
  /** Contiguous from the first frame, in id order. */
  frames: WsMessage[] = [];
  /** True when frames beyond the cap exist. */
  more = false;
  /** Loading gave up: newer frames are missing until a sync works. */
  failed = false;
  /** The byte budget is used up. */
  full = false;
  private cap: number;
  private held = 0;
  /** False while frames may be missing after the last one held. */
  private complete = false;
  private running: Promise<void> | null = null;
  private again = false;
  private waiting: WsMessage[] = [];

  constructor(
    private fetch: (after_id: number, limit: number) => Promise<Page>,
    private changed: () => void,
    private step = FRAME_STEP,
    private retries = [500, 2000],
    private budget = FRAME_BYTES,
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

  /** Frames were recorded and not announced: fetch them before anything newer is added. */
  behind(): Promise<void> {
    this.complete = false;
    return this.sync();
  }

  live(list: WsMessage[]) {
    if (this.running) {
      // Beyond the cap they are dropped here and fetched when asked for.
      for (const f of list) {
        if (this.waiting.length <= this.cap) this.waiting.push(f);
      }
    } else if (this.more || this.failed) {
      return;
    } else if (this.complete) {
      this.append(list);
      this.changed();
    } else this.sync();
  }

  private append(list: WsMessage[]) {
    let last = this.frames.at(-1)?.id ?? 0;
    for (const f of list) {
      if (f.id <= last) continue;
      if (this.frames.length >= this.cap || this.full) {
        this.more = true;
        return;
      }
      if (this.held + f.data_b64.length > this.budget) {
        this.full = this.more = true;
        return;
      }
      this.held += f.data_b64.length;
      this.frames.push(f);
      last = f.id;
    }
  }

  private async page(after: number, limit: number) {
    for (let tried = 0; ; tried++) {
      try {
        const page = await this.fetch(after, limit);
        return Array.isArray(page) ? { messages: page, more: page.length >= limit } : { messages: page.messages, more: page.more ?? page.messages.length >= limit };
      } catch (e) {
        if (tried >= this.retries.length) throw e;
        await new Promise((r) => setTimeout(r, this.retries[tried]));
      }
    }
  }

  private async pages() {
    this.failed = false;
    this.complete = false;
    try {
      do {
        this.again = false;
        let rest = true;
        while (rest && this.frames.length < this.cap && !this.full) {
          const limit = Math.min(PAGE, this.cap - this.frames.length);
          const page = await this.page(this.frames.at(-1)?.id ?? 0, limit);
          this.append(page.messages);
          this.changed();
          rest = page.more && page.messages.length > 0;
        }
        if (this.full) this.more = true;
        else this.more = this.frames.length >= this.cap && (await this.page(this.frames.at(-1)!.id, 1)).messages.length > 0;
      } while (this.again && !this.full);
      this.append(this.waiting);
      this.complete = true;
    } catch {
      this.failed = true;
    } finally {
      this.waiting = [];
      this.changed();
    }
  }
}
