// Re-formatting for the viewers. The input is hostile traffic, so every function here reads
// it once, left to right, and gives up above a size ceiling instead of freezing the page.
import { bytesToLatin1 } from './bytes';

/** Largest text that is re-formatted. */
export const PRETTY_MAX = 2 * 1024 * 1024;
/** Largest formatted result: deep indentation can multiply the input many times over. */
const OUT_MAX = 4 * 1024 * 1024;
/** And the most lines of it: a body of tiny tags makes one line each. */
const LINES_MAX = 200_000;
/** Largest body shown as text at all; Hex shows the rest. */
export const VIEW_MAX = 8 * 1024 * 1024;

const TOO_BIG = Symbol('too big');
type Formatted = string | null | typeof TOO_BIG;

// Re-indenting only: values are copied as written, so big numbers and duplicate keys survive.
function json(src: string, maxIn: number): Formatted {
  if (src.length > maxIn) return TOO_BIG;
  // Laid out first and validated after, so input refused for its size is never parsed.
  // The scan therefore has to cope with anything.
  const out: string[] = [];
  let size = 0;
  let depth = 0;
  const push = (s: string) => {
    size += s.length;
    out.push(s);
  };
  const nl = () => push('\n' + '  '.repeat(Math.max(0, Math.min(depth, 60))));
  const scalarEnd = /[\s{}[\],:"]/;
  let prev = '';
  for (let i = 0; i < src.length; ) {
    // A token and its line break are at most two entries.
    if (size > OUT_MAX || out.length > 2 * LINES_MAX) return TOO_BIG;
    const c = src[i];
    let j = i + 1;
    if (c === ' ' || c === '\n' || c === '\r' || c === '\t') {
      i = j;
      continue;
    }
    if (c === '"') {
      while (j < src.length && src[j] !== '"') j += src[j] === '\\' ? 2 : 1;
      j++;
    } else if (c !== '{' && c !== '}' && c !== '[' && c !== ']' && c !== ',' && c !== ':') {
      while (j < src.length && !scalarEnd.test(src[j])) j++;
    }
    if (c === '}' || c === ']') {
      depth--;
      if (prev !== '{' && prev !== '[') nl();
      push(c);
    } else {
      if (prev === '{' || prev === '[') nl();
      push(c === '"' || j > i + 1 ? src.slice(i, j) : c);
      if (c === '{' || c === '[') depth++;
      else if (c === ',') nl();
      else if (c === ':') push(' ');
    }
    prev = c;
    i = j;
  }
  try {
    JSON.parse(src);
  } catch {
    return null;
  }
  return out.join('');
}

const VOID = new Set(['area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'source', 'track', 'wbr']);
/** Elements whose content is not markup and stays on one token. */
const VERBATIM = ['script', 'style', 'pre', 'textarea'];

function markup(src: string, maxIn: number): Formatted {
  if (src.length > maxIn) return TOO_BIG;
  // Only ASCII is lowered, so offsets match the source.
  const lower = src.replace(/[A-Z]+/g, (s) => s.toLowerCase());
  const n = src.length;
  const out: string[] = [];
  let size = 0;
  let depth = 0;
  const pads = Array.from({ length: 41 }, (_, i) => '  '.repeat(i));
  const tagName = /<[a-zA-Z][\w:-]*/y;
  // Each search that fails once is never repeated: that is what keeps this linear.
  let gt = src.indexOf('>');
  let comments = true;
  const unclosed = new Set<string>();

  /** Offset after the closing tag of `name`, or -1. */
  const closeOf = (name: string, from: number) => {
    const open = '</' + name;
    for (let at = lower.indexOf(open, from); at >= 0; at = lower.indexOf(open, at + 1)) {
      let j = at + open.length;
      while (j < n && /\s/.test(src[j])) j++;
      if (src[j] === '>') return j + 1;
    }
    return -1;
  };

  for (let i = 0, end = 0; i < n; i = end) {
    let verbatim = false;
    end = -1;
    if (src[i] !== '<') {
      end = src.indexOf('<', i);
      if (end < 0) end = n;
    } else {
      if (comments && src.startsWith('<!--', i)) {
        const close = src.indexOf('-->', i + 4);
        if (close < 0) comments = false;
        else end = close + 3;
      }
      if (gt >= 0 && gt < i) gt = src.indexOf('>', i);
      // With no '>' left nothing further is a tag: the rest is one piece of text.
      if (end < 0 && gt < 0) end = n;
      if (end < 0) {
        const name = VERBATIM.find((v) => lower.startsWith(v, i + 1) && !/\w/.test(src[i + 1 + v.length] ?? ''));
        if (name && !unclosed.has(name)) {
          end = closeOf(name, gt + 1);
          if (end < 0) unclosed.add(name);
          else verbatim = true;
        }
        if (end < 0) end = gt + 1;
      }
    }
    const t = src.slice(i, end).trim();
    if (!t) continue;
    if (t.startsWith('</')) depth = Math.max(0, depth - 1);
    const pad = pads[Math.min(depth, 40)];
    size += pad.length + t.length + 1;
    if (size > OUT_MAX || out.length >= LINES_MAX) return TOO_BIG;
    out.push(pad ? pad + t : t);
    if (verbatim || t[0] !== '<' || t.endsWith('/>')) continue;
    tagName.lastIndex = 0;
    if (tagName.test(t) && !VOID.has(t.slice(1, tagName.lastIndex).toLowerCase())) depth++;
  }
  return out.join('\n');
}

function form(src: string, maxIn: number): Formatted {
  if (src.length > maxIn) return TOO_BIG;
  const out = src.replaceAll('&', '\n&');
  return out.length > OUT_MAX ? TOO_BIG : out;
}

const text = (r: Formatted) => (typeof r === 'string' ? r : null);
export const prettyJson = (src: string, maxIn = PRETTY_MAX) => text(json(src, maxIn));
export const prettyMarkup = (src: string, maxIn = PRETTY_MAX) => text(markup(src, maxIn));
export const prettyForm = (src: string, maxIn = PRETTY_MAX) => text(form(src, maxIn));

/** A body formatted by its content type, or unchanged with the reason when that is worth saying. */
export function formatBody(s: string, type: string): { text: string; note: string } {
  const t = type.toLowerCase();
  let r: Formatted = null;
  if (t.includes('json') || /^\s*[[{]/.test(s)) r = json(s, PRETTY_MAX);
  else if (/html|xml|svg/.test(t)) r = markup(s, PRETTY_MAX);
  else if (t.includes('x-www-form-urlencoded')) r = form(s, PRETTY_MAX);
  return { text: typeof r === 'string' ? r : s, note: r === TOO_BIG ? 'Too large to format: shown as it is.' : '' };
}

/** The first part of a longer body as text. A character cut at the end is left out. */
export function decodePrefix(b: Uint8Array): string {
  try {
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(b, { stream: true });
  } catch {
    return bytesToLatin1(b);
  }
}
