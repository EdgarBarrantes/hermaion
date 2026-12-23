// Split, parse and patch raw HTTP messages without normalising them.
//
// The editing model. A message is bytes, and its editor text is a one to one image of them:
// 1. Every byte has its own place in the text. Valid UTF-8 shows as characters, any other byte
//    as a lone surrogate (see decodeWire), and CR and LF are both ordinary characters. Only LF
//    breaks a line on screen, so a lone CR or a bare LF can be seen, kept and deleted.
// 2. Text to bytes is the exact inverse. No line ending, encoding or missing blank line is
//    "fixed", so no edit means no change, and an edit changes only the bytes edited.
//    To an edit a CRLF is one thing: it is deleted whole, nothing goes between its halves, and
//    no cursor stands there. Only search and replace can name one half. One guard in
//    components/wire.ts holds every change to this, and keeps read-only views as they are.
// 3. New line endings are chosen when they are typed (components/wire.ts), never on the way out.
//    Text pasted or dropped from another program is taken as it is when it has any CR. With LF
//    only, it gets the ending Enter would type at that place. A copy made in Hermaion carries the
//    exact text along and goes in unchanged (from the Pretty view, which lays the message out
//    again, by the rule for other programs).
// 4. Header-only actions patch the bytes in place with the functions below, and the body
//    never goes through text.
// 5. Intruder positions are ranges kept beside the text (lib/positions.ts), never characters in
//    it. No character means anything special.
import { b64ToBytes, bytesToLatin1, concatBytes, decodeWire, encodeWire, latin1ToBytes, utf8 } from './bytes';
import type { Message, Source, Target } from './types';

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

type HeaderLine = { from: number; next: number; valueFrom: number; valueTo: number; folded: boolean };

/**
 * Header lines called `name`, as offsets. Lines end at LF; a lone CR is part of its line.
 * As in the sender, spaces around the name do not hide a header. The lines a folded header
 * goes on in (they start with a space or tab) belong to it and to its value.
 */
function headerLines(raw: Uint8Array, name: string): HeaderLine[] {
  const end = headLength(raw);
  const found: HeaderLine[] = [];
  const blank = (c: number) => c === 32 || c === 9;
  const lineAfter = (from: number) => {
    const lf = raw.indexOf(10, from);
    return lf < 0 || lf >= end ? end : lf + 1;
  };
  let from = raw.indexOf(10) + 1;
  while (from > 0 && from < end) {
    let next = lineAfter(from);
    const colon = raw.subarray(from, next).indexOf(58);
    if (colon >= 0 && bytesToLatin1(raw.subarray(from, from + colon)).trim().toLowerCase() === name.toLowerCase()) {
      const first = next;
      while (next < end && blank(raw[next])) next = lineAfter(next);
      let valueTo = next;
      if (raw[valueTo - 1] === 10) valueTo--;
      if (raw[valueTo - 1] === 13) valueTo--;
      let valueFrom = from + colon + 1;
      while (valueFrom < valueTo && blank(raw[valueFrom])) valueFrom++;
      found.push({ from, next, valueFrom, valueTo, folded: next > first });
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
 * As loose as the sender: any control byte but the tab may end a line, and in what stands
 * before a colon only the letters count.
 */
function mayHaveTransferEncoding(head: string): boolean {
  return head
    .slice(head.indexOf('\n') + 1)
    .split(/[\r\n\x0b\x0c]/)
    .some((line) => line.split(':', 1)[0].replace(/[^a-z]/gi, '').toLowerCase().includes('transferencoding'));
}

/**
 * Same rule as the sender: replace the first Content-Length, or add one when there is a body
 * or the method implies one. A message with no blank line after its headers, or with anything
 * that some parser might take for Transfer-Encoding, is never touched. Nor is a Content-Length
 * folded over several lines, which nobody writes by accident.
 */
export function updateContentLength(raw: Uint8Array): Uint8Array<ArrayBuffer> {
  const { head, body } = splitMessage(raw);
  const text = bytesToLatin1(head);
  const blank = /\n(\r?\n)$/.exec(text);
  if (!blank || mayHaveTransferEncoding(text)) return concatBytes(raw);
  const [length] = headerLines(raw, 'content-length');
  if (length) return length.folded ? concatBytes(raw) : setHeader(raw, 'content-length', String(body.length));
  if (!body.length && !/^(POST|PUT|PATCH) /.test(text)) return concatBytes(raw);
  const at = head.length - blank[1].length;
  const eol = raw[raw.indexOf(10) - 1] === 13 ? '\r\n' : '\n';
  return splice(raw, at, at, latin1ToBytes(`Content-Length: ${body.length}${eol}`));
}

/** True when `body` is complete chunked framing: sizes, data, the last chunk and any trailers. */
function isChunkFramed(body: Uint8Array): boolean {
  let at = 0;
  for (;;) {
    const lf = body.indexOf(10, at);
    // A size line is short. Anything longer than this is not one.
    if (lf < 0 || lf - at > 4096) return false;
    const size = /^([0-9a-f]{1,8})[ \t]*(;[^\r]*)?\r?$/i.exec(bytesToLatin1(body.subarray(at, lf)));
    if (!size) return false;
    const n = parseInt(size[1], 16);
    at = lf + 1;
    if (n === 0) break;
    at += n;
    if (body[at] === 13) at++;
    if (body[at] !== 10) return false;
    at++;
  }
  // Trailer lines, and the blank line that ends them all.
  for (;;) {
    const lf = body.indexOf(10, at);
    if (lf < 0) return false;
    const blank = lf === at || (lf === at + 1 && body[at] === 13);
    at = lf + 1;
    if (blank) return at === body.length;
  }
}

/**
 * True when the head says chunked and the body is not chunk-encoded. Hermaion stores and shows
 * bodies without their chunks and sends an edited message as it is given, so such a message
 * would not be understood at the other end.
 */
export function chunksMissing(raw: Uint8Array): boolean {
  const { head, body } = splitMessage(raw);
  if (!/\n\r?\n$/.test(bytesToLatin1(head.subarray(-3)))) return false;
  const last = headerLines(raw, 'transfer-encoding').at(-1);
  return !!last && /(^|[,\s])chunked$/i.test(bytesToLatin1(raw.subarray(last.valueFrom, last.valueTo)).trim()) && !isChunkFramed(body);
}

/**
 * Replaces the Transfer-Encoding of a message whose chunks were removed by the Content-Length
 * of the body it has now. Only a single plain "chunked" with no Content-Length beside it is
 * taken for what the proxy received; every other combination may be a smuggling test and is
 * left as typed.
 */
export function reframe(raw: Uint8Array): Uint8Array<ArrayBuffer> {
  const coding = headerLines(raw, 'transfer-encoding');
  const [h] = coding;
  const { head, body } = splitMessage(raw);
  const plain = coding.length === 1 && !h.folded && /^chunked[ \t]*$/i.test(bytesToLatin1(raw.subarray(h.valueFrom, h.valueTo)));
  if (!plain || !chunksMissing(raw) || headerLines(raw, 'content-length').length) return concatBytes(raw);
  // Another line that some parser may take for the header would be left behind.
  const without = concatBytes(raw.subarray(0, h.from), raw.subarray(h.next, head.length));
  if (mayHaveTransferEncoding(bytesToLatin1(without))) return concatBytes(raw);
  return splice(raw, h.from, h.valueTo, latin1ToBytes(`Content-Length: ${body.length}`));
}

/** A captured request to edit and send again. What Hermaion sent itself is copied as it was sent. */
export const copyToSend = (source: Source, raw: Uint8Array): Uint8Array => (source === 'proxy' ? reframe(raw) : raw);

export const CHUNKS_MISSING = 'The headers say chunked, but the body is not chunk-encoded. It is sent as shown, so the other end may wait or answer with an error.';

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

/**
 * Lists and events cut a flow's long texts and end them in `…`. Such a row is for reading only:
 * anything that uses the text takes it from `GET /flows/{id}`.
 */
export const isCut = (f: { method: string; host: string; path: string; comment: string }) => [f.method, f.host, f.path, f.comment].some((t) => t.endsWith('…'));
