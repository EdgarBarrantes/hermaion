// Binary-safe helpers. Traffic is bytes; text is only a view of it.
type FromBase64 = { fromBase64?: (s: string) => Uint8Array<ArrayBuffer> };

export function b64ToBytes(b64: string): Uint8Array<ArrayBuffer> {
  const native = (Uint8Array as unknown as FromBase64).fromBase64;
  if (native) return native(b64);
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export function bytesToLatin1(b: Uint8Array): string {
  let s = '';
  for (let i = 0; i < b.length; i += 0x8000) {
    s += String.fromCharCode.apply(null, b.subarray(i, i + 0x8000) as unknown as number[]);
  }
  return s;
}

export function latin1ToBytes(s: string): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i) & 0xff;
  return out;
}

export function bytesToB64(b: Uint8Array): string {
  return btoa(bytesToLatin1(b));
}

const encoder = new TextEncoder();
export const utf8 = (s: string): Uint8Array<ArrayBuffer> => encoder.encode(s) as Uint8Array<ArrayBuffer>;

export type TextEncodingName = 'utf-8' | 'latin1';

/** For viewers only: UTF-8 when the bytes are valid UTF-8, otherwise one char per byte. */
export function decodeText(b: Uint8Array): { text: string; encoding: TextEncodingName } {
  try {
    return { text: new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(b), encoding: 'utf-8' };
  } catch {
    return { text: bytesToLatin1(b), encoding: 'latin1' };
  }
}

/** Length of the valid UTF-8 sequence at `i`, or 0. */
function sequence(b: Uint8Array, i: number): number {
  const c = b[i];
  if (c < 0x80) return 1;
  const n = c >= 0xc2 && c <= 0xdf ? 2 : c >= 0xe0 && c <= 0xef ? 3 : c >= 0xf0 && c <= 0xf4 ? 4 : 0;
  if (!n || i + n > b.length) return 0;
  // Overlong forms, surrogates and code points past U+10FFFF are not UTF-8.
  const low = c === 0xe0 ? 0xa0 : c === 0xf0 ? 0x90 : 0x80;
  const high = c === 0xed ? 0x9f : c === 0xf4 ? 0x8f : 0xbf;
  if (b[i + 1] < low || b[i + 1] > high) return 0;
  for (let k = 2; k < n; k++) if ((b[i + k] & 0xc0) !== 0x80) return 0;
  return n;
}

/**
 * Bytes as editor text, one to one. Valid UTF-8 becomes its characters. Any other byte
 * becomes the lone surrogate U+DC00 + byte, which no valid text contains, so
 * encodeWire(decodeWire(b)) is b for every b.
 */
export function decodeWire(b: Uint8Array): string {
  try {
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(b);
  } catch {
    const units = new Uint16Array(b.length);
    let at = 0;
    for (let i = 0; i < b.length; ) {
      const n = sequence(b, i);
      const c = b[i];
      if (n === 0) units[at++] = 0xdc00 + c;
      else if (n === 1) units[at++] = c;
      else if (n === 2) units[at++] = ((c & 0x1f) << 6) | (b[i + 1] & 0x3f);
      else if (n === 3) units[at++] = ((c & 0x0f) << 12) | ((b[i + 1] & 0x3f) << 6) | (b[i + 2] & 0x3f);
      else {
        const p = (((c & 7) << 18) | ((b[i + 1] & 0x3f) << 12) | ((b[i + 2] & 0x3f) << 6) | (b[i + 3] & 0x3f)) - 0x10000;
        units[at++] = 0xd800 + (p >> 10);
        units[at++] = 0xdc00 + (p & 0x3ff);
      }
      i += n || 1;
    }
    let s = '';
    for (let i = 0; i < at; i += 0x8000) s += String.fromCharCode.apply(null, units.subarray(i, Math.min(at, i + 0x8000)) as unknown as number[]);
    return s;
  }
}

/** Inverse of decodeWire. Characters are written as UTF-8, raw bytes as themselves. */
export function encodeWire(s: string): Uint8Array<ArrayBuffer> {
  // With the u flag this never matches the second half of a real pair.
  if (!/[\udc80-\udcff]/u.test(s)) return utf8(s);
  const out = new Uint8Array(s.length * 3);
  let at = 0;
  for (let i = 0; i < s.length; i++) {
    let c = s.charCodeAt(i);
    if (c < 0x80) out[at++] = c;
    else if (c < 0x800) {
      out[at++] = 0xc0 | (c >> 6);
      out[at++] = 0x80 | (c & 0x3f);
    } else if (c >= 0xdc80 && c <= 0xdcff) out[at++] = c - 0xdc00;
    else {
      const low = c >= 0xd800 && c <= 0xdbff ? s.charCodeAt(i + 1) : 0;
      if (low >= 0xdc00 && low <= 0xdfff) {
        i++;
        c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
        out[at++] = 0xf0 | (c >> 18);
        out[at++] = 0x80 | ((c >> 12) & 0x3f);
      } else {
        // Half a pair is not a character. TextEncoder writes U+FFFD too.
        if (c >= 0xd800 && c <= 0xdfff) c = 0xfffd;
        out[at++] = 0xe0 | (c >> 12);
      }
      out[at++] = 0x80 | ((c >> 6) & 0x3f);
      out[at++] = 0x80 | (c & 0x3f);
    }
  }
  return out.slice(0, at);
}

export function concatBytes(...parts: Uint8Array[]): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export function isBinary(b: Uint8Array): boolean {
  const n = Math.min(b.length, 4096);
  if (n === 0) return false;
  let odd = 0;
  for (let i = 0; i < n; i++) {
    const c = b[i];
    if (c === 0) return true;
    if (c < 32 && c !== 9 && c !== 10 && c !== 13 && c !== 12 && c !== 27) odd++;
  }
  if (odd / n > 0.05) return true;
  // Mostly invalid UTF-8 means compressed or encrypted data rather than latin1 text.
  const sample = new TextDecoder('utf-8').decode(b.subarray(0, n));
  let bad = 0;
  for (let i = 0; i < sample.length; i++) if (sample.charCodeAt(i) === 0xfffd) bad++;
  return bad / sample.length > 0.1;
}

/** The number of bytes base64 text stands for. */
export const b64Size = (b64: string) => (b64.length / 4) * 3 - (b64.endsWith('==') ? 2 : b64.endsWith('=') ? 1 : 0);
