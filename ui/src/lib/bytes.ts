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

/** UTF-8 when the bytes are valid UTF-8 (round trips exactly), otherwise one char per byte. */
export function decodeText(b: Uint8Array): { text: string; encoding: TextEncodingName } {
  try {
    return { text: new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(b), encoding: 'utf-8' };
  } catch {
    return { text: bytesToLatin1(b), encoding: 'latin1' };
  }
}

export function encodeText(s: string, encoding: TextEncodingName): Uint8Array<ArrayBuffer> {
  // Characters above U+00FF cannot be written as latin1, so fall back rather than corrupt them.
  if (encoding === 'latin1' && !/[^\x00-\xff]/.test(s)) return latin1ToBytes(s);
  return utf8(s);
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
