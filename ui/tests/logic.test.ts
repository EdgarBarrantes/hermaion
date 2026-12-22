import { describe, expect, it } from 'vitest';
import { b64ToBytes, bytesToB64, decodeText, encodeText, isBinary, utf8 } from '../src/lib/bytes';
import { base64Decode, hexDecode, hexEncode, htmlDecode, jwtDecode, STEPS, unicodeEscape, unicodeUnescape, urlDecode, urlEncode } from '../src/lib/codec';
import { toCurl, shellQuote } from '../src/lib/curl';
import { diffLines } from '../src/lib/diff';
import { FlowStore, flowMatches } from '../src/lib/flowstore';
import { fromEditable, headLength, parseHead, parseRequestLine, removeHeader, splitMessage, toEditable, updateContentLength, wasDecoded } from '../src/lib/http';
import { numberRange, parsePositions, requestCount, templateBytes, transformPayload } from '../src/lib/intruder';
import { md5 } from '../src/lib/md5';
import { prettyJson } from '../src/lib/pretty';
import type { Flow } from '../src/lib/types';

const text = (b: Uint8Array) => new TextDecoder().decode(b);
const allBytes = Uint8Array.from({ length: 256 }, (_, i) => i);

describe('bytes and base64', () => {
  it('round trips every byte value', () => {
    expect(b64ToBytes(bytesToB64(allBytes))).toEqual(allBytes);
  });
  it('round trips large input', () => {
    const big = new Uint8Array(200_000).map((_, i) => i * 7);
    expect(b64ToBytes(bytesToB64(big))).toEqual(big);
  });
  it('keeps invalid UTF-8 intact through the editor encoding', () => {
    const { text: t, encoding } = decodeText(allBytes);
    expect(encoding).toBe('latin1');
    expect(encodeText(t, encoding)).toEqual(allBytes);
  });
  it('detects binary', () => {
    expect(isBinary(utf8('hello\r\nworld'))).toBe(false);
    expect(isBinary(Uint8Array.of(0x89, 0x50, 0, 1, 2))).toBe(true);
  });
});

describe('http messages', () => {
  const raw = utf8('POST /a b?x=1 HTTP/1.1\r\nHost: h\r\nX-A:  v: w\r\nContent-Length: 3\r\n\r\nabc');
  it('splits head and body', () => {
    const { head, body } = splitMessage(raw);
    expect(head.length).toBe(headLength(raw));
    expect(text(body)).toBe('abc');
    const parsed = parseHead(head);
    expect(parsed.headers).toEqual([['Host', 'h'], ['X-A', 'v: w'], ['Content-Length', '3']]);
    expect(parseRequestLine(parsed.startLine)).toEqual({ method: 'POST', path: '/a b?x=1', version: 'HTTP/1.1' });
  });
  it('rebuilds the same bytes from the editor form', () => {
    for (const source of [raw, utf8('GET / HTTP/1.1\r\nHost: h\r\n\r\n'), utf8('POST / HTTP/1.1\r\nHost: h\r\n\r\nl1\r\nl2\r\n'), utf8('POST / HTTP/1.1\r\n\r\n{\n "a": 1\n}\n')]) {
      expect(fromEditable(toEditable(source))).toEqual(source);
    }
  });
  it('updates, adds and leaves Content-Length', () => {
    expect(text(updateContentLength(utf8('POST / HTTP/1.1\r\ncontent-length: 99\r\n\r\nab')))).toContain('content-length: 2\r\n\r\nab');
    expect(text(updateContentLength(utf8('POST / HTTP/1.1\r\nHost: h\r\n\r\nab')))).toBe('POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\n\r\nab');
    expect(text(updateContentLength(utf8('GET / HTTP/1.1\r\n\r\n')))).toBe('GET / HTTP/1.1\r\n\r\n');
    const chunked = 'POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n';
    expect(text(updateContentLength(utf8(chunked)))).toBe(chunked);
  });
  it('knows whether the server really decompressed a body', () => {
    const message = (body: number[]) => ({ raw_b64: bytesToB64(Uint8Array.from([...utf8('A: b\r\n\r\n'), ...body])), head_len: 8, body_len: body.length, truncated: false, content_encoding: 'gzip' });
    expect(wasDecoded(message([104, 105]))).toBe(true);
    expect(wasDecoded(message([0x1f, 0x8b, 8]))).toBe(false);
  });
  it('removes a header without touching the body', () => {
    expect(text(removeHeader(utf8('HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nA: b\r\n\r\nContent-Encoding: x'), 'content-encoding'))).toBe('HTTP/1.1 200 OK\r\nA: b\r\n\r\nContent-Encoding: x');
  });
});

describe('curl export', () => {
  const target = { scheme: 'https', host: 'h.local', port: 8443 };
  it('quotes single quotes', () => {
    expect(shellQuote("a'b")).toBe(`'a'\\''b'`);
  });
  it('builds a command with headers and a body, without Host and Content-Length', () => {
    const cmd = toCurl(utf8("POST /p?q='x' HTTP/1.1\r\nHost: h.local:8443\r\nCookie: a=1\r\nContent-Length: 5\r\n\r\nv=a'b"), target);
    expect(cmd).toBe(`curl -i -k --path-as-is 'https://h.local:8443/p?q='\\''x'\\''' -H 'Cookie: a=1' --data-raw 'v=a'\\''b'`);
  });
  it('keeps a Host header that differs from the target', () => {
    expect(toCurl(utf8('DELETE / HTTP/1.1\r\nHost: evil\r\n\r\n'), target)).toContain(`-X 'DELETE' 'https://h.local:8443/' -H 'Host: evil'`);
  });
  it('pipes a binary body as bytes', () => {
    const body = utf8('POST / HTTP/1.1\r\n\r\n');
    const cmd = toCurl(Uint8Array.from([...body, 0, 255]), target);
    expect(cmd.startsWith("printf '\\x00\\xff' | curl")).toBe(true);
    expect(cmd).toContain('--data-binary @-');
  });
});

describe('intruder', () => {
  it('finds positions and reports an unpaired marker', () => {
    expect(parsePositions('a=§x§&b=§§').positions.map((p) => p.value)).toEqual(['x', '']);
    expect(parsePositions('a=§x').unmatched).toBe(true);
    expect(parsePositions('none').positions).toEqual([]);
  });
  const two = [['1', '2', '3'], ['a', 'b']];
  it('counts requests for the four modes', () => {
    expect(requestCount('sniper', 2, two)).toBe(6);
    expect(requestCount('battering_ram', 2, two)).toBe(3);
    expect(requestCount('pitchfork', 2, two)).toBe(2);
    expect(requestCount('cluster_bomb', 2, two)).toBe(6);
    expect(requestCount('cluster_bomb', 3, two)).toBe(0);
    expect(requestCount('sniper', 0, two)).toBe(0);
    expect(requestCount('sniper', 1, [[]])).toBe(0);
  });
  it('writes markers as C2 A7 even in a latin1 template', () => {
    const bytes = templateBytes({ text: 'GET /§é§ HTTP/1.1', encoding: 'latin1', bodyCrlf: false });
    expect(hexEncode(bytes)).toContain('c2a7e9c2a7');
  });
  it('makes number ranges and applies transforms in order', () => {
    expect(numberRange(8, 11, 1, 3)).toEqual(['008', '009', '010', '011']);
    expect(numberRange(3, 1, 1)).toEqual(['3', '2', '1']);
    expect(numberRange(1, 3, 0)).toEqual([]);
    expect(transformPayload("a b'", ['url'])).toBe('a%20b%27');
    expect(transformPayload('é', ['base64'])).toBe('w6k=');
  });
});

describe('decoder', () => {
  it('url', () => {
    expect(urlEncode(utf8('a b&é'))).toBe('a%20b%26%C3%A9');
    expect(text(urlDecode(utf8('a+b%26%zz%C3%A9')))).toBe('a b&%zzé');
  });
  it('base64, base64url and hex', () => {
    expect(base64Decode('-_8')).toEqual(Uint8Array.of(251, 255));
    expect(() => base64Decode('a!')).toThrow();
    expect(hexDecode('0xde ad')).toEqual(Uint8Array.of(0xde, 0xad));
    expect(() => hexDecode('abc')).toThrow();
  });
  it('html and unicode', () => {
    expect(htmlDecode('&lt;a&#39;&#x41;&bogus;')).toBe("<a'A&bogus;");
    expect(unicodeUnescape(unicodeEscape('héllo 😀'))).toBe('héllo 😀');
  });
  it('jwt', () => {
    const out = jwtDecode('eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig');
    expect(out).toContain('"alg": "HS256"');
    expect(out).toContain('"sub": "1"');
  });
  it('hashes and gzip', async () => {
    expect(hexEncode(md5(utf8('')))).toBe('d41d8cd98f00b204e9800998ecf8427e');
    expect(hexEncode(md5(utf8('The quick brown fox jumps over the lazy dog')))).toBe('9e107d9d372bb6826bd81d3542a419d6');
    const step = (id: string) => STEPS.find((s) => s.id === id)!.run;
    expect(text(await step('sha1')(utf8('abc')))).toBe('a9993e364706816aba3e25717850c26c9cd0d89d');
    expect(text(await step('gz-dec')(await step('gz-enc')(utf8('hello hello'))))).toBe('hello hello');
  });
});

describe('viewing helpers', () => {
  it('pretty prints JSON without changing values', () => {
    expect(prettyJson('{"a":9007199254740993,"b":[],"c":{"d":"}{,"}}')).toBe('{\n  "a": 9007199254740993,\n  "b": [],\n  "c": {\n    "d": "}{,"\n  }\n}');
    expect(prettyJson('not json')).toBeNull();
  });
  it('diffs lines', () => {
    expect(diffLines('a\nb\nc', 'a\nc\nd').map((d) => d.type[0] + d.text)).toEqual(['sa', 'db', 'sc', 'ad']);
  });
});

describe('flow store', () => {
  const flow = (id: number, patch: Partial<Flow> = {}): Flow => ({ id, ts: id, source: 'proxy', method: 'GET', scheme: 'https', host: 'h', port: 443, path: '/', http_version: '1.1', status: 200, req_len: 0, resp_len: 1, mime: 'html', duration_ms: 1, in_scope: true, is_websocket: false, edited: false, error: null, comment: '', highlight: null, ...patch });
  it('keeps newest first and counts rows added above the view', () => {
    const s = new FlowStore();
    s.upsert([flow(2), flow(1)]);
    expect(s.upsert([flow(3)], 1)).toBe(1);
    expect(s.upsert([flow(0)], 1)).toBe(0);
    expect(s.rows.map((f) => f.id)).toEqual([3, 2, 1, 0]);
  });
  it('moves a row when its sort value changes, and keeps bulk updates sorted', () => {
    const s = new FlowStore();
    s.upsert([flow(1, { status: null }), flow(2, { status: 404 }), flow(3, { status: 200 })]);
    s.setSort('status', 1);
    expect(s.rows.map((f) => f.id)).toEqual([3, 2, 1]);
    s.upsert([flow(1, { status: 101 })]);
    expect(s.rows.map((f) => f.id)).toEqual([1, 3, 2]);
    expect(s.indexOf(2)).toBe(2);
    s.upsert(Array.from({ length: 100 }, (_, i) => flow(i + 1, { status: 500 - i })));
    expect(s.size).toBe(100);
    expect(s.rows[0].id).toBe(100);
    s.remove([100]);
    expect(s.rows[0].id).toBe(99);
  });
  it('handles 100,000 rows quickly', () => {
    const s = new FlowStore();
    for (let i = 0; i < 100; i++) s.upsert(Array.from({ length: 1000 }, (_, k) => flow(100_000 - i * 1000 - k)));
    const t = performance.now();
    for (let i = 0; i < 200; i++) s.upsert([flow(100_001 + i)]);
    expect(performance.now() - t).toBeLessThan(500);
    expect(s.size).toBe(100_200);
  });
  it('filters like the server', () => {
    expect(flowMatches(flow(1, { status: 404 }), { status: '4xx', method: 'get', host: 'H' })).toBe(true);
    expect(flowMatches(flow(1), { scope_only: true, mime: 'json' })).toBe(false);
  });
});
