// Decoder steps. All work on bytes so binary survives a chain.
import { b64ToBytes, bytesToB64, bytesToLatin1, concatBytes, decodeText, latin1ToBytes, utf8 } from './bytes';
import { md5 } from './md5';

const text = (b: Uint8Array) => new TextDecoder().decode(b);

export function hexEncode(b: Uint8Array): string {
  let s = '';
  for (const c of b) s += c.toString(16).padStart(2, '0');
  return s;
}

export function hexDecode(s: string): Uint8Array<ArrayBuffer> {
  const clean = s.replace(/0x|\\x|[\s:,]/gi, '');
  if (clean.length % 2 || /[^0-9a-f]/i.test(clean)) throw new Error('Not hex: needs pairs of 0-9 and a-f.');
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  return out;
}

export function base64Decode(s: string): Uint8Array<ArrayBuffer> {
  let clean = s.replace(/\s/g, '').replace(/-/g, '+').replace(/_/g, '/');
  // A loop, because /=+$/ rescans a long run of '=' from every position.
  let end = clean.length;
  while (clean[end - 1] === '=') end--;
  clean = clean.slice(0, end);
  if (/[^A-Za-z0-9+/]/.test(clean) || clean.length % 4 === 1) throw new Error('Not Base64.');
  clean += '='.repeat((4 - (clean.length % 4)) % 4);
  return b64ToBytes(clean);
}

export const base64UrlEncode = (b: Uint8Array) =>
  bytesToB64(b).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

export function urlEncode(b: Uint8Array): string {
  let s = '';
  for (const c of b) {
    const ch = String.fromCharCode(c);
    s += /[A-Za-z0-9\-._~]/.test(ch) ? ch : '%' + c.toString(16).toUpperCase().padStart(2, '0');
  }
  return s;
}

export function urlDecode(b: Uint8Array): Uint8Array<ArrayBuffer> {
  const out: number[] = [];
  for (let i = 0; i < b.length; i++) {
    if (b[i] === 37 && i + 2 < b.length) {
      const h = String.fromCharCode(b[i + 1], b[i + 2]);
      if (/^[0-9a-f]{2}$/i.test(h)) {
        out.push(parseInt(h, 16));
        i += 2;
        continue;
      }
    }
    out.push(b[i] === 43 ? 32 : b[i]);
  }
  return new Uint8Array(out);
}

const ENTITIES: Record<string, string> = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00a0', copy: '©', reg: '®' };

export const htmlEncode = (s: string) =>
  s.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!);

/** `write` turns a decoded character into the form of the surrounding string. */
export const htmlDecode = (s: string, write = (c: string) => c) =>
  s.replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (all, e: string) => {
    if (e[0] !== '#') {
      const name = e.toLowerCase();
      return Object.hasOwn(ENTITIES, name) ? write(ENTITIES[name]) : all;
    }
    const n = e[1].toLowerCase() === 'x' ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10);
    return n <= 0x10ffff ? write(String.fromCodePoint(n)) : all;
  });

export const unicodeEscape = (s: string) =>
  s.replace(/[^\x20-\x7e]/g, (c) => '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0'));

// A surrogate pair is matched whole, so it can be encoded as the one character it is.
export const unicodeUnescape = (s: string, write = (c: string) => c) =>
  s.replace(/\\u(d[89ab][0-9a-f]{2})\\u(d[c-f][0-9a-f]{2})|\\u\{([0-9a-f]{1,6})\}|\\u([0-9a-f]{4})|\\x([0-9a-f]{2})/gi, (all, high, low, a, b, c) => {
    if (high) return write(String.fromCharCode(parseInt(high, 16), parseInt(low, 16)));
    const n = parseInt(a ?? b ?? c, 16);
    return n <= 0x10ffff ? write(String.fromCodePoint(n)) : all;
  });

// Byte for byte: only the matched sequences change, so bytes that are not UTF-8 survive.
const onBytes = (b: Uint8Array, change: (s: string) => string) => latin1ToBytes(change(bytesToLatin1(b)));
const asUtf8 = (c: string) => bytesToLatin1(utf8(c));

/** A small compressed input can expand without limit. */
const PIPE_MAX = 32 * 1024 * 1024;

async function pipe(b: Uint8Array, stream: CompressionStream | DecompressionStream) {
  const reader = new Blob([concatBytes(b)]).stream().pipeThrough(stream).getReader();
  const parts: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return concatBytes(...parts);
    size += value.length;
    if (size > PIPE_MAX) {
      await reader.cancel();
      throw new Error('The result is over 32 MiB, too large for this page.');
    }
    parts.push(value);
  }
}

export function jwtDecode(token: string): string {
  const parts = token.trim().replace(/^bearer\s+/i, '').split('.');
  if (parts.length < 2) throw new Error('Not a JWT: expected header.payload.signature.');
  const part = (p: string) => {
    const t = text(base64Decode(p));
    try {
      return JSON.stringify(JSON.parse(t), null, 2);
    } catch {
      return t;
    }
  };
  return `Header\n${part(parts[0])}\n\nPayload\n${part(parts[1])}\n\nSignature (not verified)\n${parts[2] || '(empty)'}`;
}

export type Step = { id: string; label: string; run: (b: Uint8Array<ArrayBuffer>) => Uint8Array<ArrayBuffer> | Promise<Uint8Array<ArrayBuffer>> };

const digest = (algo: string) => async (b: Uint8Array<ArrayBuffer>) =>
  utf8(hexEncode(new Uint8Array(await crypto.subtle.digest(algo, b))));

export const STEPS: Step[] = [
  { id: 'url-dec', label: 'URL decode', run: urlDecode },
  { id: 'url-enc', label: 'URL encode', run: (b) => utf8(urlEncode(b)) },
  { id: 'b64-dec', label: 'Base64 decode', run: (b) => base64Decode(text(b)) },
  { id: 'b64-enc', label: 'Base64 encode', run: (b) => utf8(bytesToB64(b)) },
  { id: 'b64url-dec', label: 'Base64url decode', run: (b) => base64Decode(text(b)) },
  { id: 'b64url-enc', label: 'Base64url encode', run: (b) => utf8(base64UrlEncode(b)) },
  { id: 'hex-dec', label: 'Hex decode', run: (b) => hexDecode(text(b)) },
  { id: 'hex-enc', label: 'Hex encode', run: (b) => utf8(hexEncode(b)) },
  { id: 'html-dec', label: 'HTML entities decode', run: (b) => onBytes(b, (s) => htmlDecode(s, asUtf8)) },
  { id: 'html-enc', label: 'HTML entities encode', run: (b) => onBytes(b, htmlEncode) },
  { id: 'uni-dec', label: 'Unicode unescape', run: (b) => onBytes(b, (s) => unicodeUnescape(s, asUtf8)) },
  { id: 'uni-enc', label: 'Unicode escape', run: (b) => utf8(unicodeEscape(decodeText(b).text)) },
  { id: 'gz-dec', label: 'Gzip decompress', run: (b) => pipe(b, new DecompressionStream('gzip')) },
  { id: 'gz-enc', label: 'Gzip compress', run: (b) => pipe(b, new CompressionStream('gzip')) },
  { id: 'jwt', label: 'JWT decode', run: (b) => utf8(jwtDecode(text(b))) },
  { id: 'md5', label: 'MD5 hash', run: (b) => utf8(hexEncode(md5(b))) },
  { id: 'sha1', label: 'SHA-1 hash', run: digest('SHA-1') },
  { id: 'sha256', label: 'SHA-256 hash', run: digest('SHA-256') },
];
