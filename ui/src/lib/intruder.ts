import { concatBytes, encodeText, utf8 } from './bytes';
import { fromEditable, type EditableMessage } from './http';
import type { AttackMode } from './types';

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
export function requestCount(mode: AttackMode, positions: number, sets: string[][]): number {
  if (positions === 0) return 0;
  const need = setsNeeded(mode, positions);
  const used = sets.slice(0, need);
  if (used.length < need || used.some((s) => s.length === 0)) return 0;
  switch (mode) {
    case 'sniper':
      return positions * used[0].length;
    case 'battering_ram':
      return used[0].length;
    case 'pitchfork':
      return Math.min(...used.map((s) => s.length));
    case 'cluster_bomb':
      return used.reduce((n, s) => n * s.length, 1);
  }
}

/** The template as wire bytes, with each marker written as C2 A7 whatever the text encoding. */
export function templateBytes(e: EditableMessage): Uint8Array<ArrayBuffer> {
  return fromEditable(e, (s) => {
    const pieces = s.split(MARK);
    return concatBytes(...pieces.flatMap((p, i) => (i ? [utf8(MARK), encodeText(p, e.encoding)] : [encodeText(p, e.encoding)])));
  });
}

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
    if (t === 'base64') return btoa(String.fromCharCode(...utf8(v)));
    return t === 'upper' ? v.toUpperCase() : v.toLowerCase();
  }, p);
}
