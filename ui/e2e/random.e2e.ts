// Random sequences of real input events on awkward messages. After every step: no cursor inside
// a CRLF, no byte changed but the edited ones, and the read-only view beside the editor as it was.
import { afterAll, beforeAll, expect, it } from 'vitest';
import { bytesToB64, bytesToLatin1, encodeWire, decodeWire } from '../src/lib/bytes';
import { ALL, CORPUS } from '../tests/corpus';
import { Tab, unb64, type View } from './browser';

const SEQUENCES = Number(process.env.E2E_SEQUENCES ?? 300);
const STEPS = 12;
let seed = Number(process.env.E2E_SEED ?? Date.now() % 2147483646) + 1;
const rnd = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
const pick = <T>(a: readonly T[]) => a[rnd(a.length)];

let t: Tab;
beforeAll(async () => void (t = await Tab.open()));
afterAll(() => t?.close());

const MOVES = ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'Control+ArrowLeft', 'Control+ArrowRight', 'Control+Home', 'Control+End', 'PageUp', 'PageDown'];
const DELETES = ['Backspace', 'Delete', 'Shift+Backspace', 'Control+Backspace', 'Control+Delete', 'Control+Shift+Backspace', 'Control+Shift+Delete'];
const LINES = ['Control+Shift+k', 'Alt+ArrowUp', 'Alt+ArrowDown', 'Shift+Alt+ArrowUp', 'Shift+Alt+ArrowDown'];
const TEXTS = ['a', ' ', 'Z', '§', 'é', '€', '😀', '\ufffd'];
const OUTSIDE = ['x', 'A: 1\nB: 2\n', 'A: 1\r\n', '\n', '\0\x01', 'q\u2028'];

/**
 * Notes, in the page, how Chrome ran the composition under way, for the failure message. A
 * second start, or an end before the last update, means something made Chrome commit early.
 */
const RECORD = `(() => {
  const w = window;
  if (!w.__ime) {
    const caret = () => { const s = getSelection(); return s.anchorNode ? JSON.stringify(s.anchorNode.textContent.slice(0, 40)) + '@' + s.anchorOffset : 'none'; };
    for (const type of ['compositionstart', 'compositionupdate', 'compositionend', 'beforeinput', 'focusout'])
      document.addEventListener(type, (e) => w.__ime.push([type, e.inputType ?? '', JSON.stringify(e.data ?? ''), caret()].join(' ')), true);
  }
  w.__ime = [];
})()`;

const inside = (doc: string, p: number) => p > 0 && doc.slice(p - 1, p + 1) === '\r\n';
const lineOf = (doc: string, p: number) => {
  const from = p === 0 ? 0 : doc.lastIndexOf('\n', p - 1) + 1;
  const lf = doc.indexOf('\n', p);
  return { from, to: lf < 0 ? doc.length : lf + 1 };
};
/** What one step may do: it gives back the expected document, or a check on it. */
type Step = { name: string; run: () => Promise<unknown>; check: (before: View, after: View) => void };

const same = (before: View, after: View) => expect(after.doc).toBe(before.doc);
/** The selection, or nothing at the cursor, is replaced by `text`. */
const replaced = (text: string) => (before: View, after: View) => expect(after.doc).toBe(before.doc.slice(0, before.from) + text + before.doc.slice(before.to));
const endings = (text: string) => (before: View, after: View) => {
  const { from, to, doc } = before;
  // Any one ending is right here; which one is for tests/wire.test.ts.
  expect(['\r\n', '\n'].map((e) => doc.slice(0, from) + text.replaceAll('\n', e) + doc.slice(to))).toContain(after.doc);
};
const deleted = (before: View, after: View) => {
  const { doc, from, to } = before;
  if (from < to) return replaced('')(before, after);
  if (after.doc === doc) return;
  // One piece is gone, it touches the cursor, and it holds no half of a CRLF.
  const gone = doc.length - after.doc.length;
  const places = [from - gone, from].filter((p) => p >= 0 && doc.slice(0, p) + doc.slice(p + gone) === after.doc);
  expect(gone, 'length').toBeGreaterThan(0);
  expect(places.some((p) => !inside(doc, p) && !inside(doc, p + gone)), 'one whole piece at the cursor').toBe(true);
};
/** Whole lines go, change places or are doubled, each with its own ending. The last one, without an ending, stays put. */
const lines = (key: string) => (before: View, after: View) => {
  const { doc, from, to } = before;
  const first = lineOf(doc, from).from;
  const cut = lineOf(doc, to);
  if (key === 'Control+Shift+k') {
    const last = !doc.slice(cut.from, cut.to).endsWith('\n');
    const body = /\n\r?\n/.exec(doc);
    const kept = last && !(body && first === body.index + body[0].length) ? doc.slice(0, first).replace(/\r?\n$/, '') : doc.slice(0, first);
    return expect(after.doc).toBe(kept + doc.slice(cut.to));
  }
  const end = lineOf(doc, from < to ? to - 1 : to).to;
  const block = doc.slice(first, end);
  if (!block.endsWith('\n')) return same(before, after);
  if (key.startsWith('Shift')) return expect(after.doc).toBe(doc.slice(0, first) + block + block + doc.slice(end));
  if (key.endsWith('Up')) {
    const above = first === 0 ? '' : doc.slice(lineOf(doc, first - 1).from, first);
    return expect(after.doc).toBe(doc.slice(0, first - above.length) + block + above + doc.slice(end));
  }
  const below = doc.slice(end, lineOf(doc, end).to);
  if (!below.endsWith('\n')) return same(before, after);
  expect(after.doc).toBe(doc.slice(0, first) + below + block + doc.slice(end + below.length));
};

/** What the clipboard holds now, as editor text. */
let clip: { text: string; line: boolean } | null = null;
let history: string[] = [];

function step(v: View): Step {
  const n = rnd(100);
  if (n < 12) {
    const text = pick(TEXTS);
    return { name: `type ${text}`, run: () => t.text(text), check: replaced(text) };
  }
  if (n < 17) return { name: 'Enter', run: () => t.key('Enter'), check: endings('\n') };
  if (n < 37) {
    const k = pick(MOVES);
    return { name: k, run: () => t.key(k), check: same };
  }
  if (n < 50) {
    const k = pick(MOVES).replace(/^(Control\+)?/, '$1Shift+');
    return { name: k, run: () => t.key(k), check: same };
  }
  if (n < 66) {
    const k = pick(DELETES);
    return { name: k, run: () => t.key(k), check: deleted };
  }
  if (n < 70) {
    const k = pick(LINES);
    return { name: k, run: () => t.key(k), check: lines(k) };
  }
  if (n < 71) return { name: 'select all', run: () => t.key('Control+a'), check: same };
  if (n < 80) {
    const cut = n < 74;
    const l = v.from === v.to ? lineOf(v.doc, v.from) : v;
    return {
      name: cut ? 'cut' : 'copy',
      run: () => t.key(cut ? 'Control+x' : 'Control+c'),
      check: (before, after) => {
        const text = before.doc.slice(l.from, l.to);
        if (text) clip = { text, line: before.from === before.to };
        expect(after.doc).toBe(cut ? before.doc.slice(0, l.from) + before.doc.slice(l.to) : before.doc);
      },
    };
  }
  if (n < 87) {
    const c = clip;
    return {
      name: 'paste',
      run: () => t.key('Control+v'),
      check: (before, after) => {
        if (!c) return same(before, after);
        if (!c.line || before.from < before.to) return replaced(c.text)(before, after);
        const at = lineOf(before.doc, before.from).from;
        const ends = c.text.endsWith('\n') ? [''] : ['\r\n', '\n'];
        expect(ends.map((e) => before.doc.slice(0, at) + c.text + e + before.doc.slice(at))).toContain(after.doc);
      },
    };
  }
  if (n < 89) {
    const text = pick(OUTSIDE);
    return {
      name: `paste ${JSON.stringify(text)} from outside`,
      run: async () => {
        clip = null;
        await t.setClipboard(text);
        await t.content('Editor').focus();
        await t.key('Control+v');
        // Later pastes repeat it, and those are checked by the rule for text from outside too.
        await t.setClipboard('');
      },
      check: text.includes('\r') ? replaced(text) : endings(text),
    };
  }
  if (n < 94) {
    const k = pick(['Control+z', 'Control+y', 'Alt+Backspace']);
    // Undo and redo only ever go back to a document that was there before.
    return { name: k, run: () => t.key(k), check: (_, after) => expect(history).toContain(after.doc) };
  }
  if (n < 97) {
    const text = pick(OUTSIDE);
    const end = rnd(2) === 1;
    const line = rnd(Math.min(20, v.doc.split('\n').length));
    return {
      name: `drop ${JSON.stringify(text)} at the ${end ? 'end' : 'start'} of line ${line}`,
      run: () => t.drop(text, line, end ? 'end' : 'start', 'Editor'),
      check: (before, after) => {
        const ok = ['\r\n', '\n'].some((e) => {
          const put = text.includes('\r') ? text : text.replaceAll('\n', e);
          for (let p = 0; p <= before.doc.length; p++) if (!inside(before.doc, p) && before.doc.slice(0, p) + put + before.doc.slice(p) === after.doc) return true;
          return false;
        });
        expect(ok, 'the text went in whole, at a place that splits nothing').toBe(true);
      },
    };
  }
  // Chrome itself takes a combining mark that follows the composition along when the input
  // method next changes it, in a textarea too. Nothing of ours, so no composing there.
  if (/^\p{M}/u.test(v.doc.slice(v.to))) return { name: 'type a', run: () => t.text('a'), check: replaced('a') };
  return {
    name: 'compose',
    run: async () => {
      await t.page.evaluate(RECORD);
      await t.compose('に');
      await t.compose('にほ');
      await t.text('日本');
    },
    check: replaced('日本'),
  };
}

it(`${SEQUENCES} random sequences of input events`, async () => {
  const start = seed - 1;
  await t.goto('/e2e/bench.html');
  await t.page.waitForFunction(() => 'bench' in window);
  type Bench = { bench: { load(b: string): void; saved(): string } };
  const kinds = new Set<string>();
  console.log(`random input events: E2E_SEED=${start}`);
  let i = 0;
  let log: string[] = [];
  let states = '';
  let message = '';
  try {
    for (; i < SEQUENCES; i++) {
      const raw = i < CORPUS.length ? CORPUS[i] : ALL[rnd(ALL.length)];
      await t.page.evaluate((b) => (window as unknown as Bench).bench.load(b), bytesToB64(raw));
      await t.content('Editor').focus();
      clip = null;
      await t.setClipboard('');
      const text = decodeWire(raw);
      message = text;
      history = [text];
      log = [];
      states = '';
      let before = await t.view('Editor');
      expect(before.doc).toBe(text);
      for (let k = 0; k < STEPS; k++) {
        const s = step(before);
        log.push(s.name);
        await s.run();
        // An input method's text and a drop arrive a moment later.
        let after = await t.view('Editor');
        if (/^(compose|drop|type)/.test(s.name)) for (const until = Date.now() + 2000; after.doc === before.doc && Date.now() < until; ) after = await t.view('Editor');
        states = `before ${JSON.stringify(before)}\nafter  ${JSON.stringify(after)}`;
        s.check(before, after);
        for (const p of [after.anchor, after.head]) expect(inside(after.doc, p), 'cursor inside a CRLF').toBe(false);
        expect((await t.view('Viewer')).doc).toBe(text);
        history.push(after.doc);
        before = after;
        kinds.add(s.name.split(' ')[0]);
      }
      log.push('leave the editor');
      // And the text that left the editor is that document, as bytes.
      await expect.poll(async () => unb64(await t.page.evaluate(() => (window as unknown as Bench).bench.saved()))).toBe(bytesToLatin1(encodeWire(before.doc)));
      // The viewer has the focus once per sequence.
      await t.content('Viewer').focus();
      await t.keys(pick(DELETES), pick(LINES), 'Enter', 'Control+x');
      await t.text('Z');
      expect((await t.view('Viewer')).doc).toBe(text);
    }
  } catch (e) {
    // The seed and the step are first and last, so that neither end of a cut log loses them.
    const where = `E2E_SEED=${start}, sequence ${i}, step ${log.length} (${log.at(-1) ?? 'load'})`;
    if (log.at(-1) === 'compose') states += `\ncomposition events:\n  ${(await t.page.evaluate('window.__ime.join("\\n  ")')) as string}`;
    throw new Error(`${where}\n${(e as Error).message}\non ${JSON.stringify(message)}\nsteps: ${log.join(', ')}\n${states}\nto run it again: E2E_SEED=${where.slice(9)}`, { cause: e });
  }
  expect(t.errors).toEqual([]);
  console.log(`seed ${start}: ${SEQUENCES} sequences of ${STEPS} steps, ${kinds.size} kinds of step`);
}, 1_800_000);
