// Split, parse and rebuild raw HTTP messages without normalising them.
import { b64ToBytes, concatBytes, decodeText, encodeText, latin1ToBytes, bytesToLatin1, type TextEncodingName } from './bytes';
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

/**
 * True when the server decompressed this body. It names the encoding even when it could
 * not decode, so a body that still starts like gzip or zstd is left as it is.
 */
export function wasDecoded(m: Message): boolean {
  if (!m.content_encoding) return false;
  const { body } = messageBytes(m);
  const gzip = body[0] === 0x1f && body[1] === 0x8b;
  const zstd = body[0] === 0x28 && body[1] === 0xb5 && body[2] === 0x2f && body[3] === 0xfd;
  return !gzip && !zstd;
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

export type EditableMessage = {
  /** Editor text, \n line breaks. */
  text: string;
  encoding: TextEncodingName;
  bodyCrlf: boolean;
};

export function toEditable(raw: Uint8Array): EditableMessage {
  const { body } = splitMessage(raw);
  const bodyCrlf = bytesToLatin1(body).includes('\r\n');
  const { text, encoding } = decodeText(raw);
  return { text: text.replace(/\r\n/g, '\n'), encoding, bodyCrlf };
}

/** Back to wire bytes: head lines end in CRLF, the body keeps the line ending it had. */
export function fromEditable(e: EditableMessage, encode = (s: string) => encodeText(s, e.encoding)): Uint8Array<ArrayBuffer> {
  const text = e.text.replace(/\r\n/g, '\n');
  const blank = text.indexOf('\n\n');
  let head = blank < 0 ? text.replace(/\n+$/, '') : text.slice(0, blank);
  const body = blank < 0 ? '' : text.slice(blank + 2);
  head = head.replace(/\n/g, '\r\n') + '\r\n\r\n';
  // Multipart boundaries must end in CRLF, even in a body typed from scratch.
  const crlf = e.bodyCrlf || /^content-type:[ \t]*multipart\//im.test(head);
  return concatBytes(encode(head), encode(crlf ? body.replace(/\n/g, '\r\n') : body));
}

/**
 * Set Content-Length to the body size. Adds the header only when there is a body,
 * and leaves chunked messages alone.
 */
export function updateContentLength(raw: Uint8Array): Uint8Array<ArrayBuffer> {
  const { head, body } = splitMessage(raw);
  let text = bytesToLatin1(head);
  if (/^transfer-encoding:.*chunked/im.test(text)) return concatBytes(raw);
  if (/^content-length:/im.test(text)) {
    text = text.replace(/^(content-length:[ \t]*)[^\r\n]*/im, `$1${body.length}`);
  } else if (body.length > 0) {
    text = text.replace(/(\r?\n)(\r?\n)$/, `$1Content-Length: ${body.length}$1$2`);
  }
  return concatBytes(latin1ToBytes(text), body);
}

export function removeHeader(raw: Uint8Array, name: string): Uint8Array<ArrayBuffer> {
  const { head, body } = splitMessage(raw);
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const text = bytesToLatin1(head).replace(new RegExp(`^${escaped}:[^\\r\\n]*\\r?\\n`, 'gim'), '');
  return concatBytes(latin1ToBytes(text), body);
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
