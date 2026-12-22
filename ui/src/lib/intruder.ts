import { bytesToB64, utf8 } from './bytes';
import { fromEditable, type EditableMessage } from './http';
import type { AttackMode, AttackResult } from './types';

export const MARK = '§';

export type Position = { from: number; to: number; value: string };

/** Pairs of § in order. `unmatched` is true when one marker has no partner. */
export function parsePositions(text: string): { positions: Position[]; unmatched: boolean } {
  const marks: number[] = [];
  for (let i = text.indexOf(MARK); i >= 0; i = text.indexOf(MARK, i + 1)) marks.push(i);
  const positions: Position[] = [];
  for (let i = 0; i + 1 < marks.length; i += 2) {
    positions.push({ from: marks[i], to: marks[i + 1] + 1, value: text.slice(marks[i] + 1, marks[i + 1]) });
  }
  return { positions, unmatched: marks.length % 2 === 1 };
}

export const clearMarkers = (text: string): string => text.replaceAll(MARK, '');

export function usesOneSet(mode: AttackMode): boolean {
  return mode === 'sniper' || mode === 'battering_ram';
}

export function setsNeeded(mode: AttackMode, positions: number): number {
  return usesOneSet(mode) ? 1 : positions;
}

/** Number of requests an attack will send; 0 when it cannot start. */
export const requestCount = (mode: AttackMode, positions: number, sets: string[][]): number => requestCountOf(mode, positions, sets.map((s) => s.length));

/** The same from the number of payloads in each set. */
export function requestCountOf(mode: AttackMode, positions: number, sizes: number[]): number {
  if (positions === 0) return 0;
  const need = setsNeeded(mode, positions);
  const used = sizes.slice(0, need);
  if (used.length < need || used.some((n) => n === 0)) return 0;
  switch (mode) {
    case 'sniper':
      return positions * used[0];
    case 'battering_ram':
      return used[0];
    case 'pitchfork':
      return used.reduce((n, s) => Math.min(n, s));
    case 'cluster_bomb':
      return used.reduce((n, s) => n * s, 1);
  }
}

/**
 * The template as wire bytes. A § is written as C2 A7, the marker the engine looks for; an
 * original A7 byte is a raw byte in the text, so it is neither a marker nor changed.
 */
export const templateBytes = (e: EditableMessage): Uint8Array<ArrayBuffer> => fromEditable(e);

export function numberRange(from: number, to: number, step: number, pad = 0, limit = 1_000_000): string[] {
  const out: string[] = [];
  if (!Number.isFinite(from) || !Number.isFinite(to) || !step) return out;
  const s = Math.abs(step) * (to >= from ? 1 : -1);
  for (let n = from; s > 0 ? n <= to : n >= to; n += s) {
    out.push((n < 0 ? '-' : '') + String(Math.abs(n)).padStart(pad, '0'));
    if (out.length >= limit) break;
  }
  return out;
}

export type Transform = 'url' | 'base64' | 'upper' | 'lower';

export function transformPayload(p: string, transforms: Transform[]): string {
  return transforms.reduce((v, t) => {
    if (t === 'url') return encodeURIComponent(v).replace(/[!'()*]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase());
    if (t === 'base64') return bytesToB64(utf8(v));
    return t === 'upper' ? v.toUpperCase() : v.toLowerCase();
  }, p);
}

/** The payloads of a list: one per line, a final line break is not one more. */
export function linesOf(text: string): string[] {
  const lines = text.split('\n').map((l) => l.replace(/\r$/, ''));
  if (lines.at(-1) === '') lines.pop();
  return lines;
}

/** How many `linesOf` would give, without building them. */
export function countLines(text: string): number {
  let n = 0;
  for (let i = text.indexOf('\n'); i >= 0; i = text.indexOf('\n', i + 1)) n++;
  return text && !text.endsWith('\n') ? n + 1 : n;
}

export type ResultKey = 'n' | 'payloads' | 'status' | 'resp_len' | 'duration_ms';
export type Usual = { status: number; len: number };

/**
 * The results in table order, extended as they arrive: sorting everything again for each
 * batch would keep the page busy for a whole attack. `epoch` changes when the list is not
 * an extension of the last one.
 */
export class SortedResults {
  private rows: AttackResult[] = [];
  private taken = 0;
  private of = '';
  private counts = new Map<string, number>();
  private best = '';

  update(results: AttackResult[], key: ResultKey, dir: 1 | -1, epoch: number): { rows: AttackResult[]; usual: Usual } {
    const of = `${key} ${dir} ${epoch}`;
    if (of !== this.of || results.length < this.taken) {
      this.of = of;
      this.rows = [];
      this.taken = 0;
      this.counts.clear();
      this.best = '';
    }
    if (results.length > this.taken) {
      const value = (r: AttackResult) => (key === 'payloads' ? r.payloads.join(' ') : (r[key] ?? -1));
      const compare = (a: AttackResult, b: AttackResult) => {
        const x = value(a);
        const y = value(b);
        return x === y ? a.n - b.n : (x < y ? -1 : 1) * dir;
      };
      const fresh = results.slice(this.taken).sort(compare);
      this.taken = results.length;
      for (const r of fresh) {
        const k = `${r.status}/${r.resp_len}`;
        const n = (this.counts.get(k) ?? 0) + 1;
        this.counts.set(k, n);
        // The most common answer is the normal one.
        if (n > (this.counts.get(this.best) ?? 0)) this.best = k;
      }
      const old = this.rows;
      const rows = new Array<AttackResult>(old.length + fresh.length);
      for (let i = 0, j = 0, k = 0; k < rows.length; k++) {
        rows[k] = j >= fresh.length || (i < old.length && compare(old[i], fresh[j]) < 0) ? old[i++] : fresh[j++];
      }
      this.rows = rows;
    }
    const [status, len] = this.best.split('/').map(Number);
    return { rows: this.rows, usual: { status, len } };
  }
}
