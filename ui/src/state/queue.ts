// The held queue, kept in step with Hermes. Each `intercept.changed` event is one change with a
// number (`seq`); the queue is loaded whole only at the start, after a reconnect, or when a
// number is missing.
import type { InterceptState, InterceptStep } from '../lib/types';

export const emptyQueue = (): InterceptState => ({ enabled: false, responses: false, scope_only: false, seq: 0, queued: 0, passed: 0, queue: [] });

/** The state after one step; the same object when the step says nothing new; 'gap' when one is missing. */
export function applyStep(s: InterceptState, e: InterceptStep): InterceptState | 'gap' {
  if (e.seq > s.seq + 1) return 'gap';
  if (e.seq < s.seq) return s;
  // Only the count of passed messages moves without a new number, and it only rises.
  if (e.seq === s.seq) return e.passed > s.passed ? { ...s, passed: e.passed } : s;
  // The count has to follow from the step. It does not when a step was lost and what came next
  // only counts a passed message, under the lost step's number.
  if (e.queued !== s.queued + (e.added ? 1 : 0) - e.removed.length) return 'gap';
  let queue = s.queue;
  if (e.removed.length) {
    const gone = new Set(e.removed);
    queue = queue.filter((q) => !gone.has(q.id));
  }
  const added = e.added;
  if (added) {
    queue = queue.some((q) => q.id === added.id) ? queue.filter((q) => q.id !== added.id) : queue.slice();
    queue.push({ ...added, message: null });
  }
  return { enabled: e.enabled, responses: e.responses, scope_only: e.scope_only, seq: e.seq, queued: e.queued, passed: e.passed, queue };
}

/** Steps kept while the queue loads. The oldest go first: losing one that mattered shows as a gap. */
const BUFFER = 2000;

export class QueueSync {
  state = emptyQueue();
  /** False until a whole queue has been read, and again after a reconnect. */
  private known = false;
  private loading = false;
  private generation = 0;
  private buffer: InterceptStep[] = [];
  private timer: ReturnType<typeof setTimeout> | undefined;
  private failures = 0;

  constructor(
    private fetch: () => Promise<InterceptState>,
    private changed: (s: InterceptState) => void,
    private failed: (e: unknown) => void = () => {},
    private delays = [500, 2000, 5000, 10_000],
  ) {}

  private set(s: InterceptState) {
    if (s === this.state) return;
    this.state = s;
    this.changed(s);
  }

  /** Reads the whole queue. Steps that arrive meanwhile are applied to the answer. */
  async load(): Promise<void> {
    const generation = ++this.generation;
    clearTimeout(this.timer);
    this.loading = true;
    let answer: InterceptState;
    try {
      answer = await this.fetch();
    } catch (e) {
      if (generation !== this.generation) return;
      if (!this.failures) this.failed(e);
      this.timer = setTimeout(() => this.load(), this.delays[Math.min(this.failures++, this.delays.length - 1)]);
      return;
    }
    if (generation !== this.generation) return;
    this.failures = 0;
    this.loading = false;
    this.known = true;
    const kept = this.buffer;
    this.buffer = [];
    this.set(answer);
    this.steps(kept);
  }

  /** After a reconnect. Hermes may have restarted, so nothing held here is compared with it. */
  restart(): Promise<void> {
    this.known = false;
    this.buffer = [];
    return this.load();
  }

  steps(list: InterceptStep[]) {
    if (!list.length) return;
    if (this.loading || !this.known) {
      this.keep(list);
      if (!this.loading) this.load();
      return;
    }
    let s = this.state;
    for (let i = 0; i < list.length; i++) {
      const next = applyStep(s, list[i]);
      if (next === 'gap') {
        this.set(s);
        this.keep(list.slice(i));
        this.load();
        return;
      }
      s = next;
    }
    this.set(s);
  }

  private keep(list: InterceptStep[]) {
    this.buffer = this.buffer.concat(list).slice(-BUFFER);
  }

  /** A whole state that came as the reply to a change. */
  adopt(s: InterceptState) {
    // A load under way brings it, or the step that follows the change does.
    if (this.loading || (this.known && s.seq < this.state.seq)) return;
    this.known = true;
    this.set(s.seq === this.state.seq && s.passed < this.state.passed ? { ...s, passed: this.state.passed } : s);
  }

  /** A message known to be gone, taken off before its step arrives. */
  remove(id: number) {
    if (this.state.queue.some((q) => q.id === id)) this.set({ ...this.state, queue: this.state.queue.filter((q) => q.id !== id) });
  }
}
