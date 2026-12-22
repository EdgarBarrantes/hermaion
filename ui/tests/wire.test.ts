// The user's bytes: nothing changes that was not edited. The model is at the top of src/lib/http.ts.
import { EditorSelection, EditorState } from '@codemirror/state';
import { describe, expect, it } from 'vitest';
import { asGiven, bodyStart, endingAt, isMarked, pasted, typeEnding, wire, type Ending } from '../src/components/wire';
import { b64ToBytes, bytesToB64, bytesToLatin1, decodeWire, encodeWire, latin1ToBytes, utf8 } from '../src/lib/bytes';
import { toCurl } from '../src/lib/curl';
import { chunksMissing, editableBytes, fromEditable, headLength, reframe, removeHeader, setHeader, setHttpVersion, toEditable, updateContentLength, wasDecoded } from '../src/lib/http';
import { clearMarkers, MARK, parsePositions, templateBytes } from '../src/lib/intruder';
import { restoreSend } from '../src/lib/resend';
import type { FlowDetail, Message, RepeaterTab } from '../src/lib/types';
import { ALL, rnd } from './corpus';

const L = latin1ToBytes;
const str = bytesToLatin1;

const state = (raw: Uint8Array, choice: Ending = 'auto') =>
  EditorState.create({ doc: toEditable(raw).text, extensions: wire({ bodyOnly: false, editable: true, choice: () => choice }) });
const saved = (s: EditorState) => fromEditable({ text: s.doc.toString() });
/** Types text at a place given by the text just before it. */
const typeAfter = (raw: Uint8Array, before: string, text: string) => {
  const s = state(raw);
  const at = s.doc.toString().indexOf(before) + before.length;
  return str(saved(s.update({ changes: { from: at, insert: text } }).state));
};
const enterAfter = (raw: Uint8Array, before: string, choice: Ending) => {
  const s = state(raw);
  const at = s.doc.toString().indexOf(before) + before.length;
  const placed = s.update({ selection: { anchor: at } }).state;
  return str(saved(placed.update(typeEnding(placed, choice)).state));
};

describe('no edit, no change', () => {
  it('round trips any bytes through the text and through a CodeMirror document', () => {
    for (const raw of ALL) {
      expect(str(fromEditable(toEditable(raw)))).toBe(str(raw));
      expect(str(saved(state(raw)))).toBe(str(raw));
      expect(str(templateBytes(toEditable(raw)))).toBe(str(raw));
    }
  });
  it('gives every byte its own character and is not confused by lone surrogate escapes in UTF-8', () => {
    expect(decodeWire(L('a\xff\xe2\x82\xac'))).toBe('a\udcff€');
    expect(decodeWire(L('\xed\xb3\xbf'))).toBe('\udced\udcb3\udcbf');
    expect(encodeWire('😀\udc80')).toEqual(L('\xf0\x9f\x98\x80\x80'));
    // The mixed path writes every character as TextEncoder does, half pairs included.
    const chars = 'a\x7f\x80\u07ff\u0800\uffff😀\u{10ffff}\ud800x\udfff';
    expect(str(encodeWire(chars + '\udcff'))).toBe(str(utf8(chars)) + '\xff');
  });
  it('handles a large binary body quickly', () => {
    const big = new Uint8Array(1 << 20).map(() => rnd(256));
    const t = performance.now();
    expect(bytesToB64(encodeWire(decodeWire(big)))).toBe(bytesToB64(big));
    expect(performance.now() - t).toBeLessThan(2000);
  });
});

describe('an edit changes only what was edited', () => {
  it('keeps every byte before and after a random patch by the app', () => {
    for (const raw of ALL) {
      const s = state(raw);
      const text = s.doc.toString();
      const whole = (p: number) => (/[\ud800-\udbff]/.test(text[p - 1] ?? '') && /[\udc00-\udfff]/.test(text[p] ?? '') ? p - 1 : p);
      const [from, to] = [whole(rnd(text.length + 1)), whole(rnd(text.length + 1))].sort((a, b) => a - b);
      const insert = ['', 'Z', '€', '😀', '\r', '\n', '\r\n', '§'][rnd(8)];
      const got = str(saved(s.update({ changes: { from, to, insert }, annotations: asGiven.of(true) }).state));
      expect(got).toBe(str(encodeWire(text.slice(0, from))) + str(utf8(insert)) + str(encodeWire(text.slice(to))));
      expect(str(raw).startsWith(str(encodeWire(text.slice(0, from))))).toBe(true);
      expect(str(raw).endsWith(str(encodeWire(text.slice(to))))).toBe(true);
    }
  });
  it('never takes or splits half of a CRLF, wherever the edit came from', () => {
    let hits = 0;
    for (const raw of ALL)
      for (const userEvent of ['input.drop', 'delete.line', 'input.type', undefined]) {
        const s = state(raw);
        const text = s.doc.toString();
        const inside = (p: number) => text.slice(p - 1, p + 1) === '\r\n' && p > 0;
        // Often at a line break, where it matters.
        const place = () => (rnd(2) ? rnd(text.length + 1) : Math.max(0, text.indexOf('\n', rnd(text.length + 1))));
        const [from, to] = [place(), rnd(2) ? place() : -1].sort((a, b) => a - b).map((p, _, all) => (p < 0 ? Math.max(...all) : p));
        const insert = ['', 'Z', '\r\n', 'a\nb'][rnd(4)];
        if (inside(from) || inside(to)) hits++;
        const after = s.update({ changes: { from, to, insert }, userEvent }).state;
        const start = inside(from) ? from - 1 : from;
        const end = !inside(to) ? to : inside(from) ? to - 1 : to + 1;
        const doc = after.doc.toString();
        expect(doc).toBe(text.slice(0, start) + insert + text.slice(end));
        const { anchor, head } = after.selection.main;
        for (const p of [anchor, head]) expect(p > 0 && doc.slice(p - 1, p + 1) === '\r\n').toBe(false);
      }
    expect(hits).toBeGreaterThan(500);
  });
  it('refuses every change to a read-only view but the app\'s own', () => {
    const s = EditorState.create({ doc: 'a\r\nb', extensions: wire({ bodyOnly: false, editable: false, choice: () => 'auto' }) });
    for (const userEvent of ['delete.line', 'input.type', 'input.replace.all', 'move.line', undefined])
      expect(s.update({ changes: { from: 0, to: 3, insert: 'x' }, userEvent }).state.doc.toString()).toBe('a\r\nb');
    expect(s.update({ changes: { from: 0, insert: 'x' }, annotations: asGiven.of(true) }).state.doc.toString()).toBe('xa\r\nb');
  });
  it('stops marking characters when too many come in at once', () => {
    const s = state(L('a'));
    expect(isMarked(s.update({ changes: { from: 0, insert: '\x01'.repeat(4000) } }).state)).toBe(true);
    expect(isMarked(s.update({ changes: { from: 0, insert: '\x01'.repeat(6000) } }).state)).toBe(false);
  });
  it('finding: editing anything turns every lone CR into a line break', () => {
    const raw = L('POST /x HTTP/1.1\r\nHost: a\r\nX-Smuggle: a\rb\r\n\r\nline1\rline2');
    expect(state(raw).doc.lines).toBe(5);
    expect(typeAfter(raw, '/x', 'Z')).toBe('POST /xZ HTTP/1.1\r\nHost: a\r\nX-Smuggle: a\rb\r\n\r\nline1\rline2');
  });
  it('finding: fromEditable rewrites line endings the user did not touch', () => {
    const raw = L('POST / HTTP/1.1\r\nHost: a\nX: 1\r\n\r\na\nb\r\nc');
    expect(typeAfter(raw, 'X: 1', '2')).toBe('POST / HTTP/1.1\r\nHost: a\nX: 12\r\n\r\na\nb\r\nc');
    expect(str(templateBytes(toEditable(raw)))).toBe(str(raw));
  });
  it('finding: one character above U+00FF re-encodes a whole binary body', () => {
    const raw = L('POST / HTTP/1.1\r\n\r\nx=1&bin=\xff\xfe\x80');
    expect(typeAfter(raw, 'x=1', '€')).toBe('POST / HTTP/1.1\r\n\r\nx=1\xe2\x82\xac&bin=\xff\xfe\x80');
  });
});

describe('typing line endings', () => {
  const mixed = L('POST / HTTP/1.1\r\nHost: a\nX: 1\r\n\r\n');
  it('types the chosen ending and leaves the others', () => {
    expect(enterAfter(mixed, 'X: 1', 'auto')).toBe('POST / HTTP/1.1\r\nHost: a\nX: 1\r\n\r\n\r\n');
    expect(enterAfter(mixed, 'X: 1', 'lf')).toBe('POST / HTTP/1.1\r\nHost: a\nX: 1\n\r\n\r\n');
    expect(enterAfter(mixed, 'X: ', 'cr')).toBe('POST / HTTP/1.1\r\nHost: a\nX: \r1\r\n\r\n');
  });
  it('auto is CRLF in the head and follows the body in the body', () => {
    const end = (raw: string) => {
      const s = state(L(raw));
      return endingAt(s, s.doc.length, 'auto');
    };
    expect(end('GET / HTTP/1.1\nHost: a')).toBe('crlf');
    expect(end('POST / HTTP/1.1\r\n\r\n{')).toBe('lf');
    expect(end('POST / HTTP/1.1\r\n\r\na\r\nb')).toBe('crlf');
    expect(end('POST / HTTP/1.1\r\n\r\na\nb')).toBe('lf');
    expect(end('POST / HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=x\r\n\r\n--x')).toBe('crlf');
    expect(end('POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n5')).toBe('crlf');
  });
  it('finds the body where headLength does', () => {
    for (const raw of ALL) {
      const s = state(raw);
      const body = s.field(bodyStart);
      const n = headLength(raw);
      const ended = /\n\r?\n$/.test(str(raw.subarray(0, n)));
      expect(body === null ? null : encodeWire(s.sliceDoc(0, body)).length).toBe(ended ? n : null);
    }
  });
  it('still finds it after edits, which do not read the whole message again', () => {
    for (const raw of ALL) {
      let s = state(raw);
      for (let i = 0; i < 4; i++) {
        const [from, to] = [rnd(s.doc.length + 1), rnd(s.doc.length + 1)].sort((a, b) => a - b);
        s = s.update({ changes: { from, to: rnd(2) ? from : to, insert: ['', '\n', '\r', '\r\n\r\n', 'x'][rnd(5)] }, annotations: asGiven.of(true) }).state;
        expect(s.field(bodyStart)).toBe(EditorState.create({ doc: s.doc, extensions: bodyStart }).field(bodyStart));
      }
    }
  });
  it('never leaves the cursor between CR and LF', () => {
    const s = state(mixed);
    const at = s.doc.line(1).to;
    expect(s.update({ selection: { anchor: at } }).state.selection.main.head).toBe(at - 1);
    expect(s.update({ selection: EditorSelection.single(0, at) }).state.selection.main.to).toBe(at - 1);
  });
  it('pastes text with a CR exactly, and LF-only text with the ending Enter would type', () => {
    const s = state(mixed);
    expect(pasted('A: 1\r\nB: 2\n', s, 'auto')).toBe('A: 1\r\nB: 2\n');
    expect(pasted('A: 1\nB: 2\n', s, 'auto')).toBe('A: 1\r\nB: 2\r\n');
    expect(pasted('A: 1\nB: 2', s, 'lf')).toBe('A: 1\nB: 2');
  });
});

describe('header-only actions patch the bytes', () => {
  const raw = L('POST / HTTP/1.1\r\nHost:  old \r\nX: a\rHost: no\nY: \xff\r\n\r\nHost: b\n\xff\r\n\xa7');
  it('finding: HTTP/2 box and "Match target" leave everything else alone', () => {
    expect(str(setHttpVersion(raw, '2'))).toBe(str(raw).replace('HTTP/1.1', 'HTTP/2'));
    expect(str(setHttpVersion(setHttpVersion(raw, '2'), '1.1'))).toBe(str(raw));
    expect(str(setHeader(raw, 'host', 'new:8080'))).toBe(str(raw).replace('old ', 'new:8080'));
    expect(str(removeHeader(raw, 'y'))).toBe(str(raw).replace('Y: \xff\r\n', ''));
    for (const r of ALL) if (!/^[^\n]* HTTP\/(1\.1|2)\r?(\n|$)/.test(str(r))) expect(str(setHttpVersion(r, '2'))).toBe(str(r));
    for (const r of ALL) expect(str(setHeader(r, 'nope', 'x'))).toBe(str(r));
  });
  it('finding: updateContentLength rewrites requests that have Transfer-Encoding', () => {
    for (const te of ['Transfer-Encoding: chunked', 'Transfer-Encoding : chunked', 'Transfer-Encoding: gzip', 'transfer-encoding:\tx', ' Transfer-Encoding: chunked', 'X: a\rTransfer-Encoding: chunked', 'X: a\nTransfer-Encoding: chunked',
      'Transfer-Encoding\0: chunked', 'Transfer-Encoding chunked', 'X: a\x0bTransfer-Encoding: chunked', '"Transfer-Encoding": x']) {
      const r = `POST / HTTP/1.1\r\nContent-Length: 4\r\n${te}\r\n\r\nabcdefg`;
      expect(str(updateContentLength(L(r)))).toBe(r);
    }
  });
  it('changes only the first Content-Length, and adds one as the sender does', () => {
    expect(str(updateContentLength(L('POST / HTTP/1.1\nX: a\rb\nContent-Length:  9\r\nContent-Length: 1\r\n\r\na\n\xff')))).toBe('POST / HTTP/1.1\nX: a\rb\nContent-Length:  3\r\nContent-Length: 1\r\n\r\na\n\xff');
    expect(str(updateContentLength(L('POST / HTTP/1.1\r\n\r\n')))).toBe('POST / HTTP/1.1\r\nContent-Length: 0\r\n\r\n');
    expect(str(updateContentLength(L('GET / HTTP/1.1\nA: b\n\nxy')))).toBe('GET / HTTP/1.1\nA: b\nContent-Length: 2\n\nxy');
    expect(str(updateContentLength(L('POST / HTTP/1.1\r\nHost: a')))).toBe('POST / HTTP/1.1\r\nHost: a');
  });
});

describe('odd heads', () => {
  it('finding 12: leaves the length of a message with no blank line alone, as the sender does', () => {
    for (const r of ['POST / HTTP/1.1\r\nContent-Length: 9\r\nabc', 'POST / HTTP/1.1\nContent-Length: 9\n', 'POST / HTTP/1.1', '']) expect(str(updateContentLength(L(r)))).toBe(r);
  });
  it('finding 12: takes a folded header as a whole', () => {
    const r = (lines: string) => `GET / HTTP/1.1\r\nSet-Cookie: a\r\n${lines}X: 1\r\n\r\nabc`;
    const folded = r('Content-Encoding:\r\n gzip\r\n\t, br\n');
    expect(str(removeHeader(L(folded), 'content-encoding'))).toBe(r(''));
    expect(str(setHeader(L(folded), 'content-encoding', 'br'))).toBe(r('Content-Encoding:br\n'));
    expect(str(setHeader(L(r('Host: a\r\n b\r\n')), 'host', 'c'))).toBe(r('Host: c\r\n'));
    expect(str(updateContentLength(L(r('Content-Length:\r\n 5\r\n'))))).toBe(r('Content-Length:\r\n 5\r\n'));
    // A line that only looks folded is still found by its own name, as in the sender.
    expect(str(removeHeader(L(r(' Y: 2\r\n')), 'y'))).toBe(r(''));
    // The blank line is never taken for part of a header.
    expect(str(removeHeader(L('GET / HTTP/1.1\r\nY: 1\r\n \r\n\r\n b'), 'y'))).toBe('GET / HTTP/1.1\r\n\r\n b');
  });
});

describe('a chunked message whose chunks the proxy removed', () => {
  const m = (headers: string, body: string) => `POST / HTTP/1.1\r\nHost: a\r\n${headers}\r\nX: 1\r\n\r\n${body}`;
  const framed = (raw: string) => str(reframe(L(raw)));
  it('gets the length of its body in place of the header', () => {
    expect(framed(m('Transfer-Encoding: chunked', 'a=1\xff'))).toBe(m('Content-Length: 4', 'a=1\xff'));
    expect(framed(m('transfer-encoding:Chunked ', ''))).toBe(m('Content-Length: 0', ''));
    expect(framed('HTTP/1.1 200 OK\nTransfer-Encoding: chunked\n\nhi')).toBe('HTTP/1.1 200 OK\nContent-Length: 2\n\nhi');
    const done = L(framed(m('Transfer-Encoding: chunked', 'abc')));
    expect(str(updateContentLength(done))).toBe(str(done));
    expect(chunksMissing(done)).toBe(false);
  });
  it('stays as typed when the body is chunk-encoded by hand', () => {
    for (const body of ['0\r\n\r\n', '3\r\nabc\r\n0\r\n\r\n', 'A;x=y\r\n0123456789\r\n0\r\nTrailer: 1\r\n\r\n', '1\n\n\n0\n\n']) {
      expect(framed(m('Transfer-Encoding: chunked', body))).toBe(m('Transfer-Encoding: chunked', body));
      expect(chunksMissing(L(m('Transfer-Encoding: chunked', body)))).toBe(false);
    }
  });
  it('stays as typed, with a warning, when the headers may be a smuggling test', () => {
    for (const h of ['Transfer-Encoding: chunked\r\nContent-Length: 4', 'Transfer-Encoding: x\r\nTransfer-Encoding: chunked', 'Transfer-Encoding: gzip, chunked', 'Transfer-Encoding:\r\n chunked', 'Transfer-Encoding: chunked\r\nX: a\rTransfer-Encoding: x']) {
      expect(framed(m(h, 'abc'))).toBe(m(h, 'abc'));
      expect(chunksMissing(L(m(h, 'abc')))).toBe(true);
    }
  });
  it('sees what is not whole framing, and leaves other messages alone', () => {
    for (const body of ['abc', '3\r\nabc\r\n', '3\r\nabcd\r\n0\r\n\r\n', '0\r\n\r\nGET /', '0\r\n', 'ffffffff\r\nabc', '-1\r\n\r\n']) expect(chunksMissing(L(m('Transfer-Encoding: chunked', body)))).toBe(true);
    for (const r of [m('Content-Length: 1', 'abc'), m('Transfer-Encoding: identity', 'abc'), 'POST / HTTP/1.1\r\nTransfer-Encoding: chunked', '']) {
      expect(framed(r)).toBe(r);
      expect(chunksMissing(L(r))).toBe(false);
    }
    for (const r of ALL) if (!/transfer-encoding/i.test(str(r))) expect(str(reframe(r))).toBe(str(r));
  });
});

describe('decoded bodies', () => {
  const message = (encoding: string, decoded: boolean, body: string): Message => {
    const head = `POST / HTTP/1.1\r\nContent-Encoding: ${encoding}\r\nX: a\rb\r\n\r\n`;
    return { raw_b64: bytesToB64(L(head + body)), head_len: head.length, body_len: body.length, truncated: false, content_encoding: encoding, decoded };
  };
  it('finding: the decoded field of the contract is ignored', () => {
    const br = message('br', false, '\x0b\x02\x80');
    expect(wasDecoded(br)).toBe(false);
    expect(bytesToB64(editableBytes(br))).toBe(br.raw_b64);
    // A decoded body may itself start like gzip.
    expect(str(editableBytes(message('br', true, '\x1f\x8b')))).toBe('POST / HTTP/1.1\r\nX: a\rb\r\n\r\n\x1f\x8b');
  });
  it('finding: "Copy as curl" sends the decoded body with Content-Encoding still set', () => {
    const cmd = toCurl(editableBytes(message('gzip', true, 'plain')), { scheme: 'http', host: 'a', port: 80 });
    expect(cmd).toContain(`--data-raw 'plain'`);
    expect(cmd).not.toContain('Content-Encoding');
  });
});

describe('curl', () => {
  const target = { scheme: 'http', host: 'a', port: 80 };
  it('finding: URL globbing changes what is requested', () => {
    expect(toCurl(L('GET /{a,b}[1-9] HTTP/1.1\r\n\r\n'), target)).toBe(`curl -g -i -k --path-as-is 'http://a/{a,b}[1-9]'`);
  });
  it('does not let curl invent a Content-Type', () => {
    expect(toCurl(L('POST / HTTP/1.1\r\n\r\nx'), target)).toContain(`-H 'Content-Type:' --data-raw 'x'`);
    expect(toCurl(L('POST / HTTP/1.1\r\nContent-type: a/b\r\n\r\nx'), target)).not.toContain(`'Content-Type:'`);
  });
});

describe('intruder markers', () => {
  it('finding: byte 0xA7 in binary templates is not a position marker', () => {
    const raw = L('POST / HTTP/1.1\r\n\r\nk=\xa7\x01\xa7&\xff');
    const { text } = toEditable(raw);
    expect(parsePositions(text)).toEqual({ positions: [], unmatched: false });
    expect(clearMarkers(text)).toBe(text);
    const marked = text.replace('k', MARK + 'k' + MARK);
    expect(parsePositions(marked).positions.map((p) => p.value)).toEqual(['k']);
    expect(str(templateBytes({ text: marked }))).toBe('POST / HTTP/1.1\r\n\r\n\xc2\xa7k\xc2\xa7=\xa7\x01\xa7&\xff');
  });
});

describe('stepping through Repeater sends', () => {
  const tab = (id: number, raw: string, history: number[] = []): RepeaterTab => ({ id, name: `${id}`, target: { scheme: 'http', host: 'own', port: 1 }, raw_b64: bytesToB64(L(raw)), history });
  const flow = (raw: string, decoded = false) => ({ scheme: 'http', host: 'sent', port: 2, request: { raw_b64: bytesToB64(L(raw)), head_len: headLength(L(raw)), body_len: 0, truncated: false, content_encoding: decoded ? 'gzip' : null, decoded } }) as FlowDetail;
  const setup = () => {
    const tabs = [tab(1, 'A unsent', [11, 12, 13]), tab(2, 'B precious')];
    const at: Record<number, number> = { 1: 2, 2: -1 };
    const waiting: Record<number, (d: FlowDetail) => void> = {};
    const step = (to: number) => {
      at[1] = to;
      return restoreSend(1, to, () => ({ tabs, at: (t) => at[t.id] }), (id) => new Promise((r) => (waiting[id] = r)), (d) => editableBytes(d.request));
    };
    return { tabs, waiting, step, raw: (i: number) => str(b64ToBytes(tabs[i].raw_b64)) };
  };
  it('finding: writes into the tab that stepped, not the active one', async () => {
    const s = setup();
    const done = s.step(1);
    s.waiting[12](flow('GET /12'));
    expect(await done).toBe(true);
    expect([s.raw(0), s.raw(1)]).toEqual(['GET /12', 'B precious']);
    expect([s.tabs[0].target.host, s.tabs[1].target.host]).toEqual(['sent', 'own']);
  });
  it('finding: ignores a reply that lands after a later step, an edit or a close', async () => {
    const s = setup();
    const first = s.step(1);
    const second = s.step(0);
    s.waiting[11](flow('GET /11'));
    expect(await second).toBe(true);
    s.waiting[12](flow('GET /12'));
    expect(await first).toBe(false);
    expect(s.raw(0)).toBe('GET /11');
    const third = s.step(1);
    s.tabs[0].raw_b64 = bytesToB64(L('typed meanwhile'));
    s.waiting[12](flow('GET /12'));
    expect(await third).toBe(false);
    expect(s.raw(0)).toBe('typed meanwhile');
    const fourth = s.step(2);
    s.tabs.shift();
    s.waiting[13](flow('GET /13'));
    expect(await fourth).toBe(false);
  });
  it('finding: restores a decompressed body without its Content-Encoding header', async () => {
    const s = setup();
    const done = s.step(1);
    s.waiting[12](flow('POST / HTTP/1.1\r\nContent-Encoding: gzip\r\nA: b\r\n\r\nplain', true));
    await done;
    expect(s.raw(0)).toBe('POST / HTTP/1.1\r\nA: b\r\n\r\nplain');
  });
});
