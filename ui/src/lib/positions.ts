// Intruder positions: ranges of the template, kept beside the text and never written into it.
// In the editor they are offsets into its text; the backend takes byte offsets into the
// template. Both go through the editing model of lib/http.ts, one character for each byte or
// UTF-8 sequence.
import { decodeWire, encodeWire } from './bytes';

/**
 * One position. `open` means that its value is being written: the last edit was inside it, so
 * what is typed at its end belongs to it too. Moving the cursor closes it.
 */
export type Position = { from: number; to: number; open?: boolean };
/** A replaced piece of the old text and the length of what took its place, as CodeMirror lists them. */
export type Change = { from: number; to: number; insert: number };

export const OVERLAP = 'Positions cannot overlap. Select text outside the ones already marked.';

const high = (c: number) => c >= 0xd800 && c <= 0xdbff;
const low = (c: number) => c >= 0xdc00 && c <= 0xdfff;

/** A string, or a view of a document that need not be copied to be looked at. */
export type Text = { readonly length: number; slice(from: number, to: number): string };

/** True between the two halves of a character or of a CRLF, where no position may begin or end. */
export function splits(text: Text, at: number): boolean {
  if (at <= 0 || at >= text.length) return false;
  const pair = text.slice(at - 1, at + 1);
  const a = pair.charCodeAt(0);
  const b = pair.charCodeAt(1);
  return (a === 13 && b === 10) || (high(a) && low(b));
}

/**
 * The list as it may be used on `text`: in order, no two overlapping, no end inside a CRLF or
 * a character. An end found there moves outward, so the position takes the whole of it.
 */
export function normalize(text: Text, list: readonly Position[]): Position[] {
  const out: Position[] = [];
  let end = 0;
  for (const p of [...list].sort((a, b) => a.from - b.from || a.to - b.to)) {
    let from = Math.max(0, Math.min(text.length, p.from));
    let to = Math.max(from, Math.min(text.length, p.to));
    const empty = from === to;
    if (splits(text, from)) from--;
    if (empty) to = from;
    else if (splits(text, to)) to++;
    from = Math.max(from, end);
    to = Math.max(to, from);
    const last = out.at(-1);
    if (from === to && last && last.from === from && last.to === to) continue;
    out.push({ from, to, open: p.open });
    end = to;
  }
  return out;
}

/** Marks [from, to) as one more position, or says why not. */
export function addPosition(text: Text, list: readonly Position[], from: number, to: number): Position[] | string {
  if (splits(text, from)) from--;
  if (splits(text, to)) to++;
  const clash = list.some((p) => (from === to ? (p.from < from && from < p.to) || (p.from === from && p.to === to) : from < p.to && p.from < to) || (p.from === p.to && from < p.from && p.from < to));
  return clash ? OVERLAP : normalize(text, [...list, { from, to }]);
}

/** Without the positions that the selection touches, or without any when nothing is selected. */
export function removePositions(list: readonly Position[], from: number, to: number): Position[] {
  if (from === to) return [];
  return list.filter((p) => !(p.from === p.to ? from <= p.from && p.from <= to : from < p.to && p.from < to));
}

/**
 * Where one position is after an edit, or null when it went with the text around it.
 * Typed before or after it stays outside, typed inside goes in. Deleting or replacing exactly
 * its text leaves it in place, around what took the text's place. A deletion that reaches
 * beyond it takes it away.
 */
function moved(p: Position, changes: readonly Change[]): Position | null {
  const empty = p.from === p.to;
  let from = p.from;
  let to = p.to;
  let inside = false;
  // How far the changes before have shifted the text.
  let shift = 0;
  for (const c of changes) {
    const [a, b] = [c.from, c.to];
    const start = a + shift;
    const end = start + c.insert;
    const by = c.insert - (b - a);
    shift += by;
    const insertion = a === b;
    if (empty) {
      if (insertion && a === p.from) {
        [from, to, inside] = [start, end, true];
      } else if (a < p.from && b > p.from) return null;
      else if (b <= p.from) {
        from += by;
        to += by;
      }
      continue;
    }
    if (a < p.from && b >= p.to) return null;
    if (a <= p.from && b > p.to) return null;
    if (insertion) {
      if (a <= p.from) {
        from += by;
        to += by;
      } else if (a < p.to || (a === p.to && p.open)) {
        to += by;
        inside = true;
      }
    } else if (b <= p.from) {
      from += by;
      to += by;
    } else if (a >= p.to) {
      // After it.
    } else if (a >= p.from && b <= p.to) {
      to += by;
      inside = true;
    } else if (a < p.from) {
      // Across its start: what is left begins after the new text.
      from = end;
      to += by;
    } else {
      // Across its end: what is left stops before the new text.
      to = start;
    }
  }
  return { from, to, open: inside };
}

/** The positions after an edit that left `text`. `changes` are in order, in the old offsets. */
export function mapPositions(list: readonly Position[], changes: readonly Change[], text: Text): Position[] {
  return normalize(text, list.flatMap((p) => moved(p, changes) ?? []));
}

/** The positions as byte offsets into the template that fromEditable makes of `text`. */
export function byteOffsets(text: string, list: readonly Position[]): [number, number][] {
  let chars = 0;
  let bytes = 0;
  const to = (at: number) => {
    bytes += encodeWire(text.slice(chars, at)).length;
    chars = at;
    return bytes;
  };
  return normalize(text, list).map((p) => [to(p.from), to(p.to)]);
}

/**
 * A stored template and its byte offsets as editor text and positions. Each piece is read by
 * itself, so an offset inside a character shows that character as its bytes and stays exact.
 * `moved` is true when an offset was inside a CRLF, which the editor cannot split.
 */
export function fromByteOffsets(template: Uint8Array, offsets: readonly [number, number][]): { text: string; positions: Position[]; moved: boolean } {
  const cuts = [...new Set(offsets.flat().filter((o) => o >= 0 && o <= template.length))].sort((a, b) => a - b);
  const at = new Map<number, number>([[0, 0]]);
  let text = '';
  let last = 0;
  for (const cut of cuts) {
    text += decodeWire(template.subarray(last, cut));
    at.set((last = cut), text.length);
  }
  text += decodeWire(template.subarray(last));
  const wanted = offsets.map(([from, to]) => ({ from: at.get(from) ?? text.length, to: at.get(to) ?? text.length }));
  const positions = normalize(text, wanted);
  const moved = positions.length !== wanted.length || positions.some((p, i) => p.from !== wanted[i].from || p.to !== wanted[i].to);
  return { text, positions, moved };
}
