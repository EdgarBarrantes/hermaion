// Intruder positions: ranges that move with the text, and the byte offsets they become.
import { history, redo, undo } from '@codemirror/commands';
import { EditorState, type Transaction, type TransactionSpec } from '@codemirror/state';
import { describe, expect, it } from 'vitest';
import { positions, positionsField, setPositions } from '../src/components/positions';
import { wire } from '../src/components/wire';
import { b64ToBytes, bytesToLatin1, latin1ToBytes as L, utf8 } from '../src/lib/bytes';
import { fromEditable, toEditable } from '../src/lib/http';
import { addPosition, byteOffsets, fromByteOffsets, OVERLAP, removePositions, splits, type Position } from '../src/lib/positions';
import { ALL, CORPUS, rnd } from './corpus';

const str = bytesToLatin1;
const make = (doc: string, at: Position[] = []) =>
  EditorState.create({ doc, extensions: [history(), wire({ bodyOnly: false, editable: true, choice: () => 'auto' }), positions(at)] });
const held = (s: EditorState) => s.field(positionsField).map((p) => [p.from, p.to]);
const values = (s: EditorState) => s.field(positionsField).map((p) => s.sliceDoc(p.from, p.to));
const run = (s: EditorState, ...specs: TransactionSpec[]) => specs.reduce((st, spec) => st.update(spec).state, s);
const back = (s: EditorState, command: typeof undo) => {
  let out = s;
  command({ state: s, dispatch: (tr: Transaction) => (out = tr.state) });
  return out;
};
const type = (from: number, insert: string, to = from): TransactionSpec => ({ changes: { from, to, insert }, selection: { anchor: from + insert.length }, userEvent: 'input.type' });

// ab[cd]ef
const one = () => make('abcdef', [{ from: 2, to: 4 }]);

describe('a position moves with the text', () => {
  it.each<[string, TransactionSpec, string, string[]]>([
    ['typed far before', type(0, 'X'), 'Xabcdef', ['cd']],
    ['typed just before', type(2, 'X'), 'abXcdef', ['cd']],
    ['typed inside', type(3, 'X'), 'abcXdef', ['cXd']],
    ['typed just after', type(4, 'X'), 'abcdXef', ['cd']],
    ['typed after', type(5, 'X'), 'abcdeXf', ['cd']],
    ['its first character deleted', type(2, '', 3), 'abdef', ['d']],
    ['its last character deleted', type(3, '', 4), 'abcef', ['c']],
    ['its value deleted', type(2, '', 4), 'abef', ['']],
    ['its value replaced', type(2, 'XYZ', 4), 'abXYZef', ['XYZ']],
    ['deleted across its start', type(1, '', 3), 'adef', ['d']],
    ['deleted across its end', type(3, '', 5), 'abcf', ['c']],
    ['replaced across its start', type(1, 'XY', 3), 'aXYdef', ['d']],
    ['replaced across its end', type(3, 'XY', 5), 'abcXYf', ['c']],
    ['deleted with text on one side', type(1, '', 4), 'aef', []],
    ['deleted with text on both sides', type(1, '', 5), 'af', []],
    ['all replaced', type(0, 'Z', 6), 'Z', []],
  ])('%s', (_, spec, doc, want) => {
    const s = run(one(), spec);
    expect([s.sliceDoc(), values(s)]).toEqual([doc, want]);
    const undone = back(s, undo);
    expect([undone.sliceDoc(), held(undone)]).toEqual(['abcdef', [[2, 4]]]);
    const redone = back(undone, redo);
    expect([redone.sliceDoc(), values(redone)]).toEqual([doc, want]);
  });

  it('keeps taking what is typed while its value is being written, and no longer', () => {
    // The value is selected and typed over, one key at a time.
    let s = run(one(), { selection: { anchor: 2, head: 4 } }, type(2, 'h', 4), type(3, 'i'), type(4, '!'));
    expect([s.sliceDoc(), values(s)]).toEqual(['abhi!ef', ['hi!']]);
    // The cursor leaves and comes back: now its end is outside again.
    s = run(s, { selection: { anchor: 0 } }, { selection: { anchor: 5 } }, type(5, 'x'));
    expect(values(s)).toEqual(['hi!']);
  });
  it('can be emptied with Backspace and written again', () => {
    const s = run(one(), { selection: { anchor: 4 } }, type(3, '', 4), type(2, '', 3), type(2, 'n'), type(3, 'o'));
    expect([s.sliceDoc(), values(s)]).toEqual(['abnoef', ['no']]);
  });
  it('an empty one takes what is typed at its place, and goes with a deletion around it', () => {
    const s = make('abcd', [{ from: 2, to: 2 }]);
    expect(values(run(s, type(2, 'X')))).toEqual(['X']);
    expect(held(run(s, type(1, '', 3)))).toEqual([]);
    expect(held(run(s, type(1, '', 2)))).toEqual([[1, 1]]);
    expect(held(run(s, type(2, '', 3)))).toEqual([[2, 2]]);
  });
  it('typing between two that touch goes into neither', () => {
    expect(values(run(make('abcd', [{ from: 0, to: 2 }, { from: 2, to: 4 }]), type(2, 'X')))).toEqual(['ab', 'cd']);
  });
  it('adding and clearing can be undone', () => {
    let s = run(make('abcd'), { effects: setPositions.of([{ from: 1, to: 2 }]) }, { effects: setPositions.of([]) });
    s = back(s, undo);
    expect([s.sliceDoc(), held(s)]).toEqual(['abcd', [[1, 2]]]);
    expect(held(back(s, undo))).toEqual([]);
  });
});

describe('a position never splits a CRLF or a character, nor overlaps another', () => {
  it('takes the whole of what it would split', () => {
    expect(addPosition('a\r\n😀b', [], 2, 4)).toEqual([{ from: 1, to: 5, open: undefined }]);
  });
  it('refuses to overlap', () => {
    const list = [{ from: 2, to: 5 }];
    for (const [from, to] of [[0, 3], [3, 4], [4, 8], [2, 5], [0, 8], [3, 3]]) expect(addPosition('abcdefgh', list, from, to)).toBe(OVERLAP);
    for (const [from, to] of [[0, 2], [5, 8], [2, 2], [5, 5]]) expect(addPosition('abcdefgh', list, from, to)).toHaveLength(2);
    expect(addPosition('abcdefgh', [{ from: 3, to: 3 }], 1, 5)).toBe(OVERLAP);
    expect(addPosition('abcdefgh', [{ from: 3, to: 3 }], 3, 3)).toBe(OVERLAP);
  });
  it('removes the ones the selection touches, or all of them', () => {
    const list = [{ from: 0, to: 2 }, { from: 3, to: 3 }, { from: 5, to: 7 }];
    expect(removePositions(list, 4, 4)).toEqual([]);
    expect(removePositions(list, 1, 4)).toEqual([{ from: 5, to: 7 }]);
    expect(removePositions(list, 2, 5)).toEqual([{ from: 0, to: 2 }, { from: 5, to: 7 }].concat().filter((p) => p.from !== 3));
  });
  it('holds after random edits, undo and redo on awkward messages', () => {
    const inserts = ['', 'Z', '§', '😀', '\r', '\n', '\r\n'];
    for (const raw of ALL.slice(0, 600)) {
      const text = toEditable(raw).text;
      let s = make(text);
      for (let k = 0; k < 14; k++) {
        const n = s.doc.length;
        const [a, b] = [rnd(n + 1), rnd(n + 1)].sort((x, y) => x - y);
        const what = rnd(6);
        if (what === 0) {
          const next = addPosition(s.sliceDoc(), s.field(positionsField), a, Math.min(b, a + rnd(6)));
          if (typeof next !== 'string') s = run(s, { effects: setPositions.of(next) });
        } else if (what === 1) s = back(s, undo);
        else if (what === 2) s = back(s, redo);
        else s = run(s, { changes: { from: a, to: Math.min(b, a + rnd(8)), insert: inserts[rnd(inserts.length)] }, userEvent: what === 3 ? 'input.drop' : 'input.type' });
        const doc = s.sliceDoc();
        const list = s.field(positionsField);
        let end = 0;
        for (const p of list) {
          expect(p.from).toBeGreaterThanOrEqual(end);
          expect(p.to).toBeGreaterThanOrEqual(p.from);
          expect(p.to).toBeLessThanOrEqual(doc.length);
          // Undo and redo may bring back a text where a CR and LF joined beside a position; the offsets sent are repaired.
          if (what !== 1 && what !== 2) expect([splits(doc, p.from), splits(doc, p.to)]).toEqual([false, false]);
          end = p.to;
        }
        const bytes = fromEditable({ text: doc });
        for (const [from, to] of byteOffsets(doc, list)) {
          expect(from <= to && to <= bytes.length).toBe(true);
          for (const at of [from, to]) expect(at > 0 && bytes[at - 1] === 13 && bytes[at] === 10).toBe(false);
        }
      }
    }
  });
});

describe('byte offsets', () => {
  it('count bytes, not characters, with raw bytes, lone CRs and a literal section sign', () => {
    const raw = L('POST /a HTTP/1.1\r\nX: a\rb\r\n\r\nk=\xc2\xa7\xc2\xa7&bin=\xff\xfe\x80&e=\xe2\x82\xac&f=\xf0\x9f\x98\x80&v=end');
    const { text } = toEditable(raw);
    const mark = (value: string) => ({ from: text.indexOf(value), to: text.indexOf(value) + value.length });
    const list = [mark('a\rb'), mark('§§'), mark('\udcfe'), mark('€'), mark('😀'), mark('end')];
    const template = str(raw);
    expect(byteOffsets(text, list).map(([a, b]) => template.slice(a, b))).toEqual(['a\rb', '\xc2\xa7\xc2\xa7', '\xfe', '\xe2\x82\xac', '\xf0\x9f\x98\x80', 'end']);
  });
  it('agree with the bytes of each value for every message of the corpus', () => {
    for (const raw of CORPUS) {
      const { text } = toEditable(raw);
      let list: Position[] = [];
      for (let i = 0; i < 6; i++) {
        const from = rnd(text.length + 1);
        const next = addPosition(text, list, from, Math.min(text.length, from + rnd(5)));
        if (typeof next !== 'string') list = next;
      }
      const bytes = str(fromEditable({ text }));
      expect(byteOffsets(text, list).map(([a, b]) => bytes.slice(a, b))).toEqual(list.map((p) => str(fromEditable({ text: text.slice(p.from, p.to) }))));
    }
  });
  it('are read back into the same text and positions', () => {
    const template = utf8('a=é&b=€\r\n');
    const got = fromByteOffsets(template, [[2, 4], [7, 10]]);
    expect(got).toMatchObject({ text: 'a=é&b=€\r\n', moved: false });
    expect(got.positions.map((p) => got.text.slice(p.from, p.to))).toEqual(['é', '€']);
  });
  it('stay exact when they are inside a character, and say when they were inside a CRLF', () => {
    const template = utf8('a=é\r\nx');
    const inside = fromByteOffsets(template, [[2, 3]]);
    expect(inside.moved).toBe(false);
    expect(str(fromEditable({ text: inside.text }))).toBe(str(template));
    expect(byteOffsets(inside.text, inside.positions)).toEqual([[2, 3]]);
    const crlf = fromByteOffsets(template, [[2, 5]]);
    expect(crlf.moved).toBe(true);
    expect(byteOffsets(crlf.text, crlf.positions)).toEqual([[2, 6]]);
  });
  it('round trip any bytes at any offsets that are not inside a CRLF', () => {
    for (const raw of ALL.slice(0, 800)) {
      const cuts = Array.from({ length: 4 }, () => rnd(raw.length + 1)).sort((a, b) => a - b);
      if (cuts.some((c) => raw[c - 1] === 13 && raw[c] === 10) || (cuts[1] === cuts[2] && (cuts[0] === cuts[1] || cuts[2] === cuts[3]))) continue;
      const offsets: [number, number][] = [[cuts[0], cuts[1]], [cuts[2], cuts[3]]];
      const got = fromByteOffsets(raw, offsets);
      expect(str(fromEditable({ text: got.text }))).toBe(str(raw));
      expect(byteOffsets(got.text, got.positions)).toEqual(offsets);
      expect(str(b64ToBytes(btoa(str(raw))))).toBe(str(raw));
    }
  });
});
