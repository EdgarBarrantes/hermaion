// Split, parse and patch raw HTTP messages without normalising them.
//
// The editing model. A message is bytes, and its editor text is a one to one image of them:
// 1. Every byte has its own place in the text. Valid UTF-8 shows as characters, any other byte
//    as a lone surrogate (see decodeWire), and CR and LF are both ordinary characters. Only LF
//    breaks a line on screen, so a lone CR or a bare LF can be seen, kept and deleted.
// 2. Text to bytes is the exact inverse. No line ending, encoding or missing blank line is
//    "fixed", so no edit means no change, and an edit changes only the bytes edited.
// 3. New line endings are chosen when they are typed (components/wire.ts), never on the way out.
// 4. Header-only actions patch the bytes in place with the functions below, and the body
//    never goes through text.
// 5. In the Intruder a typed § is a marker. An original A7 byte is a raw byte, not a §.
import { b64ToBytes, bytesToLatin1, concatBytes, decodeWire, encodeWire, latin1ToBytes, utf8 } from './bytes';
import type { Message, Target } from './types';

export type Header = [name: string, value: string];

/** Offset where the body starts: after the first blank line, or the whole length. */
export function headLength(raw: Uint8Array): number {
  for (let i = 0; i < raw.length; i++) {
    if (raw[i] !== 10) continue;
    if (raw[i + 1] === 10) return i + 2;
    if (raw[i + 1] === 13 && raw[i + 2] === 10) return i + 3;
  }
  return raw.length;
}

export function splitMessage(raw: Uint8Array, headLen = headLength(raw)) {
  return { head: raw.subarray(0, headLen), body: raw.subarray(headLen) };
}

export function messageBytes(m: Message): { raw: Uint8Array; head: Uint8Array; body: Uint8Array } {
  const raw = b64ToBytes(m.raw_b64);
  return { raw, ...splitMessage(raw, Math.min(m.head_len, raw.length)) };
}

/** True when the body in `raw_b64` was decompressed by the server. */
export const wasDecoded = (m: Message): boolean => m.decoded;

/** The bytes to edit or resend. A decompressed body no longer matches its Content-Encoding. */
export function editableBytes(m: Message): Uint8Array {
  const { raw } = messageBytes(m);
  return wasDecoded(m) ? removeHeader(raw, 'content-encoding') : raw;
}

export function parseHead(head: Uint8Array | string): { startLine: string; headers: Header[] } {
  const text = typeof head === 'string' ? head : bytesToLatin1(head);
  const lines = text.split(/\r?\n/);
  const startLine = lines.shift() ?? '';
  const headers: Header[] = [];
  for (const line of lines) {
    if (line === '') break;
    const colon = line.indexOf(':', line.startsWith(':') ? 1 : 0);
    if (colon < 0) headers.push([line, '']);
    else headers.push([line.slice(0, colon), line.slice(colon + 1).trim()]);
  }
  return { startLine, headers };
}

export function headerValue(headers: Header[], name: string): string | null {
  const n = name.toLowerCase();
  return headers.find((h) => h[0].toLowerCase() === n)?.[1] ?? null;
}

export function parseRequestLine(line: string) {
  const first = line.indexOf(' ');
  const last = line.lastIndexOf(' ');
  if (first < 0) return { method: line, path: '/', version: '' };
  if (last === first) return { method: line.slice(0, first), path: line.slice(first + 1), version: '' };
  return { method: line.slice(0, first), path: line.slice(first + 1, last), version: line.slice(last + 1) };
}

/** Editor text: see the model at the top of this file. */
export type EditableMessage = { text: string };

export const toEditable = (raw: Uint8Array): EditableMessage => ({ text: decodeWire(raw) });
export const fromEditable = (e: EditableMessage): Uint8Array<ArrayBuffer> => encodeWire(e.text);

type HeaderLine = { from: number; next: number; valueFrom: number; valueTo: number };

/**
 * Header lines called `name`, as offsets. Lines end at LF; a lone CR is part of its line.
 * As in the sender, spaces around the name do not hide a header.
 */
function headerLines(raw: Uint8Array, name: string): HeaderLine[] {
  const end = headLength(raw);
  const found: HeaderLine[] = [];
  let from = raw.indexOf(10) + 1;
  while (from > 0 && from < end) {
    const lf = raw.indexOf(10, from);
    const next = lf < 0 || lf >= end ? end : lf + 1;
    let valueTo = next;
    if (raw[valueTo - 1] === 10) valueTo--;
    if (raw[valueTo - 1] === 13) valueTo--;
    const colon = raw.subarray(from, valueTo).indexOf(58);
    if (colon >= 0 && bytesToLatin1(raw.subarray(from, from + colon)).trim().toLowerCase() === name.toLowerCase()) {
      let valueFrom = from + colon + 1;
      while (valueFrom < valueTo && (raw[valueFrom] === 32 || raw[valueFrom] === 9)) valueFrom++;
      found.push({ from, next, valueFrom, valueTo });
    }
    from = next;
  }
  return found;
}

const splice = (raw: Uint8Array, from: number, to: number, insert: Uint8Array) => concatBytes(raw.subarray(0, from), insert, raw.subarray(to));

/** Replaces the value of the first header called `name`. Without one, nothing changes. */
export function setHeader(raw: Uint8Array, name: string, value: string): Uint8Array<ArrayBuffer> {
  const [h] = headerLines(raw, name);
  return h ? splice(raw, h.valueFrom, h.valueTo, utf8(value)) : concatBytes(raw);
}

export function removeHeader(raw: Uint8Array, name: string): Uint8Array<ArrayBuffer> {
  const parts: Uint8Array[] = [];
  let at = 0;
  for (const h of headerLines(raw, name)) {
    parts.push(raw.subarray(at, h.from));
    at = h.next;
  }
  return concatBytes(...parts, raw.subarray(at));
}

/** Switches a request line between HTTP/1.1 and HTTP/2. Any other version is left alone. */
export function setHttpVersion(raw: Uint8Array, version: '1.1' | '2'): Uint8Array<ArrayBuffer> {
  const lf = raw.indexOf(10);
  const line = bytesToLatin1(raw.subarray(0, lf < 0 ? raw.length : lf));
  const m = / HTTP\/(1\.1|2)\r?$/.exec(line);
  return m ? splice(raw, m.index + 6, m.index + 6 + m[1].length, latin1ToBytes(version)) : concatBytes(raw);
}

/**
 * Same rule as the sender: replace the first Content-Length, or add one when there is a body
 * or the method implies one. A message with Transfer-Encoding is never touched, however that
 * header is disguised (space before the colon, a folded line, after a lone CR).
 */
export function updateContentLength(raw: Uint8Array): Uint8Array<ArrayBuffer> {
  const { head, body } = splitMessage(raw);
  const text = bytesToLatin1(head);
  if (/^[ \t]*transfer-encoding[ \t]*:/im.test(text)) return concatBytes(raw);
  if (headerLines(raw, 'content-length').length) return setHeader(raw, 'content-length', String(body.length));
  const blank = /\n(\r?\n)$/.exec(text);
  if (!blank || (!body.length && !/^(POST|PUT|PATCH) /.test(text))) return concatBytes(raw);
  const at = head.length - blank[1].length;
  const eol = raw[raw.indexOf(10) - 1] === 13 ? '\r\n' : '\n';
  return splice(raw, at, at, latin1ToBytes(`Content-Length: ${body.length}${eol}`));
}

export function defaultPort(scheme: string): number {
  return scheme === 'https' ? 443 : 80;
}

export function authority(t: Target): string {
  const host = t.host.includes(':') && !t.host.startsWith('[') ? `[${t.host}]` : t.host;
  return t.port === defaultPort(t.scheme) ? host : `${host}:${t.port}`;
}

export function flowUrl(f: { scheme: string; host: string; port: number; path: string }): string {
  const path = /^https?:\/\//i.test(f.path) ? f.path.replace(/^https?:\/\/[^/]*/i, '') : f.path;
  return `${f.scheme}://${authority(f as Target)}${path.startsWith('/') ? path : '/' + path}`;
}
