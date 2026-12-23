// Holds loaded flows in the current sort order. Plain class on purpose: 100k deeply
// reactive objects would cost far more than one version counter.
import type { Flow, FlowQuery } from './types';

export type SortKey = 'id' | 'ts' | 'method' | 'host' | 'path' | 'status' | 'resp_len' | 'mime' | 'duration_ms' | 'comment';

export function compareFlows(key: SortKey, dir: 1 | -1) {
  return (a: Flow, b: Flow): number => {
    const x = a[key];
    const y = b[key];
    if (x !== y) {
      // Missing values stay at the bottom in both directions.
      if (x === null) return 1;
      if (y === null) return -1;
      return (x < y ? -1 : 1) * dir;
    }
    return (a.id - b.id) * dir;
  };
}

export class FlowStore {
  rows: Flow[] = [];
  private byId = new Map<number, Flow>();
  key: SortKey = 'id';
  dir: 1 | -1 = -1;
  minId = Infinity;
  maxId = 0;

  get size() {
    return this.rows.length;
  }
  get(id: number) {
    return this.byId.get(id);
  }

  clear() {
    this.rows = [];
    this.byId.clear();
    this.minId = Infinity;
    this.maxId = 0;
  }

  setSort(key: SortKey, dir: 1 | -1) {
    this.key = key;
    this.dir = dir;
    this.rows.sort(compareFlows(key, dir));
  }

  private position(f: Flow): number {
    const cmp = compareFlows(this.key, this.dir);
    let lo = 0;
    let hi = this.rows.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (cmp(this.rows[mid], f) < 0) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }

  indexOf(id: number): number {
    const f = this.byId.get(id);
    return f ? this.position(f) : -1;
  }

  /** Insert or replace many flows. Returns how many rows were added above `anchor`. */
  upsert(flows: Flow[], anchor = 0): number {
    const bulk = flows.length > 64;
    let above = 0;
    const fresh: Flow[] = [];
    const replaced = new Map<number, Flow>();
    for (const f of flows) {
      this.minId = Math.min(this.minId, f.id);
      this.maxId = Math.max(this.maxId, f.id);
      const old = this.byId.get(f.id);
      this.byId.set(f.id, f);
      if (bulk) {
        // Rows are swapped, never mutated, so the table notices the change.
        if (old) replaced.set(f.id, f);
        else fresh.push(f);
        continue;
      }
      if (old) {
        this.byId.set(f.id, old);
        const at = this.position(old);
        this.byId.set(f.id, f);
        if (this.rows[at]?.id !== f.id) continue;
        if (old[this.key] === f[this.key]) this.rows[at] = f;
        else {
          this.rows.splice(at, 1);
          this.rows.splice(this.position(f), 0, f);
        }
      } else {
        const at = this.position(f);
        this.rows.splice(at, 0, f);
        if (at <= anchor + above) above++;
      }
    }
    if (bulk) {
      const before = this.rows[anchor]?.id;
      if (replaced.size) this.rows = this.rows.map((r) => replaced.get(r.id) ?? r);
      for (const f of fresh) this.rows.push(f);
      this.rows.sort(compareFlows(this.key, this.dir));
      if (before !== undefined) above = Math.max(0, this.indexOf(before) - anchor);
    }
    return above;
  }

  /** Drops the flows with the lowest or highest ids. Returns how many were above `anchor`. */
  trim(max: number, end: 'oldest' | 'newest', anchor = 0): number {
    if (this.rows.length <= max) return 0;
    const ids = Float64Array.from(this.rows, (f) => f.id).sort();
    const cut = end === 'oldest' ? ids[ids.length - max] : ids[max - 1];
    let above = 0;
    this.rows = this.rows.filter((f, i) => {
      const keep = end === 'oldest' ? f.id >= cut : f.id <= cut;
      if (!keep) {
        this.byId.delete(f.id);
        if (i < anchor) above++;
      }
      return keep;
    });
    this.minId = end === 'oldest' ? cut : ids[0];
    this.maxId = end === 'newest' ? cut : ids[ids.length - 1];
    return above;
  }

  remove(ids: number[]) {
    const gone = new Set(ids);
    this.rows = this.rows.filter((f) => !gone.has(f.id));
    for (const id of ids) this.byId.delete(id);
  }
}

export function statusMatches(filter: string, status: number | null): boolean {
  const f = filter.trim().toLowerCase();
  if (!f) return true;
  if (status === null) return false;
  if (/^[1-5]xx$/.test(f)) return Math.floor(status / 100) === Number(f[0]);
  return String(status) === f;
}

/** Client copy of the server filter, for live events. Not used for text search (`q`). */
/** The name a flow's host is hidden under. */
export const hostKey = (f: { host: string; port: number }) => `${f.host}:${f.port}`.toLowerCase();

/** The filters that a server from before them ignores: port and what is hidden. */
export function shownHere(f: Flow, query: FlowQuery): boolean {
  if (query.port && f.port !== query.port) return false;
  if (query.hide_source && f.source === query.hide_source) return false;
  if (query.hide_host && query.hide_host.toLowerCase().split(',').includes(hostKey(f))) return false;
  return true;
}

export function flowMatches(f: Flow, query: FlowQuery): boolean {
  if (!shownHere(f, query)) return false;
  if (query.scope_only && !f.in_scope) return false;
  if (query.source && f.source !== query.source) return false;
  if (query.method && f.method.toLowerCase() !== query.method.toLowerCase()) return false;
  if (query.status && !statusMatches(query.status, f.status)) return false;
  if (query.host && f.host.toLowerCase() !== query.host.toLowerCase()) return false;
  if (query.mime && f.mime !== query.mime) return false;
  return true;
}
