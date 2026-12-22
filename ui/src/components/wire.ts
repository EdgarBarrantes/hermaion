// CodeMirror side of the editing model in lib/http.ts: the document is the message, one
// character per CR and LF, so what is on screen is what is sent.
import { copyLineDown, copyLineUp, defaultKeymap, deleteLine, insertBlankLine, insertNewlineAndIndent, moveLineDown, moveLineUp } from '@codemirror/commands';
import { EditorSelection, EditorState, RangeSet, RangeSetBuilder, RangeValue, StateField, type Extension, type Text } from '@codemirror/state';
import { Decoration, EditorView, ViewPlugin, WidgetType, highlightSpecialChars, keymap, type Command, type DecorationSet, type KeyBinding, type ViewUpdate } from '@codemirror/view';

export type Ending = 'auto' | 'crlf' | 'lf' | 'cr';
export const ENDINGS = { crlf: '\r\n', lf: '\n', cr: '\r' } as const;

/** Offset where the body starts, or null while no blank line ends the head. Same rule as headLength. */
function findBody(doc: Text): number | null {
  for (let n = 2; n < doc.lines; n++) {
    const line = doc.line(n);
    if (line.length === 0 || (line.length === 1 && line.text === '\r')) return line.to + 1;
  }
  return null;
}
export const bodyStart = StateField.define<number | null>({
  create: (s) => findBody(s.doc),
  update: (v, tr) => (tr.docChanged ? findBody(tr.newDoc) : v),
});

/** True between the CR and the LF of one CRLF, where no cursor should stand. */
function insideCrlf(doc: Text, pos: number): boolean {
  return pos > 0 && pos < doc.length && doc.sliceString(pos - 1, pos + 1) === '\r\n';
}

/** What Enter types at `pos`. Auto is CRLF in the head and, in the body, what the body already uses. */
export function endingAt(state: EditorState, pos: number, choice: Ending): Exclude<Ending, 'auto'> {
  if (choice !== 'auto') return choice;
  const body = state.field(bodyStart, false) ?? null;
  if (body === null || pos < body) return 'crlf';
  const line = state.doc.lineAt(pos);
  // The nearest line break in the body: the one before the cursor, or else the one after.
  const lf = line.from > body ? line.from - 1 : line.to < state.doc.length ? line.to : -1;
  if (lf >= 0) return lf > 0 && state.doc.sliceString(lf - 1, lf) === '\r' ? 'crlf' : 'lf';
  // Multipart boundaries and chunk sizes must end in CRLF.
  return /^(content-type:[ \t]*multipart\/|transfer-encoding:.*chunked)/im.test(state.doc.sliceString(0, body)) ? 'crlf' : 'lf';
}

/** Pasted text that has any CR is taken as it is. Text with only LF breaks gets the ending Enter would type. */
export function pasted(text: string, state: EditorState, choice: Ending): string {
  if (text.includes('\r')) return text;
  return text.replaceAll('\n', ENDINGS[endingAt(state, state.selection.main.from, choice)]);
}

export function typeEnding(state: EditorState, choice: Ending) {
  return state.changeByRange((r) => {
    const insert = ENDINGS[endingAt(state, r.from, choice)];
    return { changes: { from: r.from, to: r.to, insert: state.toText(insert) }, range: EditorSelection.cursor(r.from + insert.length) };
  });
}

// The stock line commands join lines with LF only. That is right while each line keeps its own
// CR, but wrong next to the last line, which has no ending to give.
const notLast = (run: Command): Command => (view) => {
  const { doc, selection } = view.state;
  return doc.lineAt(selection.main.to).number + 1 >= doc.lines ? true : run(view);
};
const removeLine: Command = (view) => {
  const { doc, selection } = view.state;
  let from = doc.lineAt(selection.main.from).from;
  const last = doc.lineAt(selection.main.to);
  if (last.to === doc.length && from > 0) from -= insideCrlf(doc, from - 1) ? 2 : 1;
  view.dispatch({ changes: { from, to: Math.min(doc.length, last.to + 1) }, userEvent: 'delete.line', scrollIntoView: true });
  return true;
};
const REPLACED = new Map<Command, Command | null>([
  [insertNewlineAndIndent, null], [insertBlankLine, null], [deleteLine, removeLine],
  ...[moveLineUp, moveLineDown, copyLineUp, copyLineDown].map((c): [Command, Command] => [c, notLast(c)]),
]);
// Keys step over and delete a CRLF as one. A click must not: CodeMirror would push a click at
// the end of a line on to the next line, so for the pointer only wholeCrlf applies.
let byKey = false;
const keyed = (run: Command | undefined): Command | undefined =>
  run && ((view) => {
    byKey = true;
    try {
      return run(view);
    } finally {
      byKey = false;
    }
  });
const keys = defaultKeymap.flatMap((b): KeyBinding[] => {
  const own = b.run && REPLACED.get(b.run);
  return own === null ? [] : [{ ...b, run: keyed(own ?? b.run), shift: keyed(b.shift) }];
});

class Badge extends WidgetType {
  constructor(readonly text: string, readonly title: string, readonly quiet = false) {
    super();
  }
  eq(o: Badge) {
    return o.text === this.text && o.quiet === this.quiet;
  }
  toDOM() {
    const el = document.createElement('span');
    el.className = this.quiet ? 'cm-wire cm-wire-quiet' : 'cm-wire';
    el.textContent = this.text;
    el.title = this.title;
    return el;
  }
  ignoreEvent() {
    return false;
  }
}
const loneCr = Decoration.replace({ widget: new Badge('CR', 'A lone carriage return (0D), not a line break') });
const bareLf = Decoration.widget({ widget: new Badge('LF', 'This header line ends in LF only (0A), without a CR'), side: 1 });
const bodyCrlf = Decoration.replace({ widget: new Badge('CRLF', 'This body line ends in CRLF (0D 0A)', true) });
const hiddenCr = Decoration.replace({});
class Atom extends RangeValue {}
const atom = new Atom();

/** Lone CR is always shown. With `ends`, so is every line ending that is unusual for its place. */
const lineEnds = (ends: boolean) =>
  ViewPlugin.fromClass(
    class {
      deco: DecorationSet = Decoration.none;
      atoms: RangeSet<Atom> = RangeSet.empty;
      constructor(view: EditorView) {
        this.build(view);
      }
      update(u: ViewUpdate) {
        if (u.docChanged || u.viewportChanged) this.build(u.view);
      }
      build(view: EditorView) {
        const { doc } = view.state;
        const body = view.state.field(bodyStart, false) ?? Infinity;
        const deco = new RangeSetBuilder<Decoration>();
        const atoms = new RangeSetBuilder<Atom>();
        for (const { from, to } of view.visibleRanges) {
          const s = doc.sliceString(from, Math.min(doc.length, to + 1));
          for (let i = 0; i < s.length; i++) {
            const c = s.charCodeAt(i);
            const at = from + i;
            if (c === 13 && s.charCodeAt(i + 1) === 10) {
              deco.add(at, at + 1, ends && at >= body ? bodyCrlf : hiddenCr);
              atoms.add(at, at + 2, atom);
              i++;
            } else if (c === 13) deco.add(at, at + 1, loneCr);
            else if (c === 10 && ends && at < body) deco.add(at, at, bareLf);
          }
        }
        this.deco = deco.finish();
        this.atoms = atoms.finish();
      }
    },
    {
      decorations: (v) => v.deco,
      provide: (p) => EditorView.atomicRanges.of((view) => (byKey && view.plugin(p)?.atoms) || RangeSet.empty),
    },
  );

/** A cursor between CR and LF would split the pair with the next key, so it moves before the CR. */
const wholeCrlf = EditorState.transactionFilter.of((tr) => {
  if (!tr.selection && !tr.docChanged) return tr;
  const doc = tr.newDoc;
  const fix = (p: number) => (insideCrlf(doc, p) ? p - 1 : p);
  const sel = tr.newSelection;
  if (!sel.ranges.some((r) => insideCrlf(doc, r.head) || insideCrlf(doc, r.anchor))) return tr;
  return [tr, { selection: EditorSelection.create(sel.ranges.map((r) => EditorSelection.range(fix(r.anchor), fix(r.head))), sel.mainIndex), sequential: true }];
});

// The clipboard cannot carry raw bytes, and does not say which text came from here. Keeping
// the last copy lets a copy and paste between editors stay exact.
let copied = { out: '', exact: '' };
const copyOut = (text: string) => {
  copied = { out: text.replace(/[\udc80-\udcff]/gu, '\ufffd'), exact: text };
  return copied.out;
};

/**
 * Each marked character is its own element, and the editor draws a long line whole before it
 * can trim it: a quarter of a million of them take a minute. CRLF pairs are not counted.
 */
const MARKS_MAX = 5000;
export function tooManyMarks(doc: string): boolean {
  const marked = /\r(?!\n)|[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u00ad\u061c\u200b\u200e\u200f\u2028\u2029\u202d\u202e\u2066\u2067\u2069\ufeff\ufff9-\ufffc\udc80-\udcff]/g;
  for (let n = 0; marked.test(doc); ) if (++n > MARKS_MAX) return true;
  return false;
}

/** `ends` shows unusual line endings; editors always do, a viewer only when asked. */
export type WireOptions = { bodyOnly: boolean; editable: boolean; ends?: boolean; marks?: boolean; choice: () => Ending };

export function wire({ bodyOnly, editable, ends = editable, marks = true, choice }: WireOptions): Extension {
  return [
    // Only LF splits lines. The default also splits at CR and writes every break back as LF.
    EditorState.lineSeparator.of('\n'),
    bodyOnly ? [] : bodyStart,
    marks ? [lineEnds(ends), highlightSpecialChars({
      // Everything CodeMirror marks except CR, which lineEnds draws.
      specialChars: /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u00ad\u061c\u200b\u200e\u200f\u2028\u2029\u202d\u202e\u2066\u2067\u2069\ufeff\ufff9-\ufffc]/gu,
      addSpecialChars: /[\udc80-\udcff]/gu,
      render: (code, description, placeholder) => {
        const raw = code >= 0xdc80 && code <= 0xdcff;
        const byte = raw ? code - 0xdc00 : code;
        const el = document.createElement('span');
        el.className = 'cm-specialChar';
        el.textContent = raw || code < 0x20 || code === 0x7f ? '\\x' + byte.toString(16).padStart(2, '0') : placeholder;
        el.title = raw ? `Byte ${byte.toString(16).toUpperCase()}, not valid UTF-8. Sent as it is.` : (description ?? '');
        return el;
      },
    })] : [],
    wholeCrlf,
    EditorView.clipboardOutputFilter.of(copyOut),
    EditorView.clipboardInputFilter.of((text, state) => (text === copied.out ? copied.exact : pasted(text, state, choice()))),
    keymap.of([{ key: 'Enter', run: (v) => enter(v, choice()), shift: (v) => enter(v, choice()) }, ...keys]),
  ];
}
function enter(view: EditorView, choice: Ending): boolean {
  if (view.state.readOnly) return false;
  view.dispatch(typeEnding(view.state, choice), { userEvent: 'input', scrollIntoView: true });
  return true;
}
