// CodeMirror side of the editing model in lib/http.ts: the document is the message, one
// character per CR and LF, so what is on screen is what is sent.
//
// The rules every change has to keep are enforced in one place, "The guard" below, whatever
// key, menu, drag, input method or command it came from:
// - an edit never takes half of a CRLF, and nothing is ever inserted into one;
// - no cursor and no end of a selection stands between the CR and the LF of one;
// - a read-only view does not change.
// Everything else here only decides what an edit should be, not whether it is safe.
import {
  copyLineDown, copyLineUp, defaultKeymap, deleteCharBackward, deleteCharForward, deleteGroupBackward, deleteGroupForward, deleteLine, insertBlankLine,
  insertNewlineAndIndent, moveLineDown, moveLineUp,
} from '@codemirror/commands';
import { getSearchQuery, type SearchQuery } from '@codemirror/search';
import {
  Annotation, ChangeSet, Compartment, EditorSelection, EditorState, Prec, RangeSet, RangeSetBuilder, RangeValue, StateEffect, StateField, Transaction,
  type ChangeSpec, type Extension, type SelectionRange, type Text, type TransactionSpec,
} from '@codemirror/state';
import {
  Decoration, EditorView, ViewPlugin, WidgetType, highlightSpecialChars, keymap, type Command, type DecorationSet, type KeyBinding, type ViewUpdate,
} from '@codemirror/view';
import { relocated } from './positions';

export type Ending = 'auto' | 'crlf' | 'lf' | 'cr';
export const ENDINGS = { crlf: '\r\n', lf: '\n', cr: '\r' } as const;

const isBlank = (line: string) => line === '' || line === '\r';
/** Offset where the body starts, or null while no blank line ends the head. Same rule as headLength. */
function findBody(doc: Text, from = 2, to = doc.lines): number | null {
  let n = Math.max(2, from);
  // The last line has no ending, so it cannot be the blank one.
  const stop = Math.min(to, doc.lines - 1);
  if (n > stop) return null;
  for (const line of doc.iterLines(n, stop + 1)) {
    if (isBlank(line)) return doc.line(n).to + 1;
    n++;
  }
  return null;
}
export const bodyStart = StateField.define<number | null>({
  create: (s) => findBody(s.doc),
  update(v, tr) {
    if (!tr.docChanged) return v;
    // A large message must not be read again for every key: edits in the body move nothing, and
    // a blank line that was not there before touches the edit that made it.
    let first = Infinity;
    let made: number | null = null;
    const doc = tr.newDoc;
    tr.changes.iterChangedRanges((fromA, _toA, fromB, toB) => {
      first = Math.min(first, fromA);
      if (v === null) made ??= findBody(doc, doc.lineAt(fromB).number - 1, doc.lineAt(toB).number + 1);
    });
    if (v === null) return made;
    return first >= v ? v : findBody(doc);
  },
});

/** True between the CR and the LF of one CRLF, where no cursor should stand. */
function insideCrlf(doc: Text, pos: number): boolean {
  return pos > 0 && pos < doc.length && doc.sliceString(pos - 1, pos + 1) === '\r\n';
}

// The guard.

/** Marks a change made by the app itself, such as a patched header, which is applied as given. */
export const asGiven = Annotation.define<boolean>();

const outside = (doc: Text, pos: number) => (insideCrlf(doc, pos) ? pos - 1 : pos);

/** The selection with no end inside a CRLF, or null when it is right already. */
function wholeSelection(doc: Text, sel: EditorSelection): EditorSelection | null {
  if (!sel.ranges.some((r) => insideCrlf(doc, r.head) || insideCrlf(doc, r.anchor))) return null;
  return EditorSelection.create(sel.ranges.map((r) => EditorSelection.range(outside(doc, r.anchor), outside(doc, r.head))), sel.mainIndex);
}

/** What has to follow a change so that it took or split no half of a CRLF, in the new document's offsets. */
function repairs(tr: Transaction): ChangeSet | null {
  // Replacing in search is the one edit that may name a CR or LF of a pair on purpose.
  if (!tr.docChanged || tr.annotation(asGiven) || tr.isUserEvent('input.replace')) return null;
  const old = tr.startState.doc;
  const fixes: ChangeSpec[] = [];
  tr.changes.iterChanges((fromA, toA, fromB, toB) => {
    const [head, tail] = [insideCrlf(old, fromA), insideCrlf(old, toA)];
    // Between CR and LF at both ends, an insertion among them: the CR left before and the LF
    // left after are one ending again, and what was inserted goes before it.
    if (head && tail) {
      if (fromB < toB) fixes.push({ from: fromB - 1, to: fromB }, { from: toB, insert: '\r' });
    } else if (head) fixes.push({ from: fromB - 1, to: fromB });
    else if (tail) fixes.push({ from: toB, to: toB + 1 });
  });
  return fixes.length ? ChangeSet.of(fixes, tr.newDoc.length, '\n') : null;
}

const guard: Extension = [
  EditorState.changeFilter.of((tr) => !tr.startState.readOnly || !!tr.annotation(asGiven)),
  EditorState.transactionFilter.of((tr) => {
    if (!tr.selection && !tr.docChanged) return tr;
    const step = searchStep(tr);
    if (step) return step;
    const changes = repairs(tr);
    const doc = changes ? changes.apply(tr.newDoc) : tr.newDoc;
    const sel = changes ? tr.newSelection.map(changes, -1) : tr.newSelection;
    const whole = wholeSelection(doc, sel);
    if (!changes && !whole) return tr;
    return [tr, { changes: changes ?? undefined, selection: whole ?? sel, effects: whole && isSearch(tr) ? found.of(sel.main) : [], sequential: true }];
  }),
];

/**
 * Give this to the view as `dispatchTransactions`. Undo and redo skip every filter. Their
 * changes only take back edits that passed the guard, but the cursor they restore may now
 * be inside a CRLF.
 */
export function dispatchGuarded(trs: readonly Transaction[], view: EditorView): void {
  const state = trs.at(-1)?.state;
  const whole = state && wholeSelection(state.doc, state.selection);
  view.update(whole ? [...trs, state.update({ selection: whole, annotations: Transaction.addToHistory.of(false) })] : trs);
}

// Search finds a CR or LF inside a CRLF, but the selection that marks the match cannot end
// there. The exact match is kept beside it, or Replace and Next would find it again for ever.
type Match = { from: number; to: number; precise?: boolean; match?: RegExpExecArray };
const found = StateEffect.define<SelectionRange>();
const foundMatch = StateField.define<SelectionRange | null>({
  create: () => null,
  update: (v, tr) => tr.effects.find((e) => e.is(found))?.value ?? (tr.docChanged || tr.selection ? null : v),
});
const isSearch = (tr: Transaction) => tr.isUserEvent('select.search') || (tr.isUserEvent('input.replace') && !tr.isUserEvent('input.replace.all'));

function firstMatch(query: SearchQuery, state: EditorState, from: number): Match | null {
  const cursor = query.getCursor(state, from) as Iterator<Match>;
  for (let r = cursor.next(); !r.done; r = cursor.next()) if (r.value.precise !== false) return { ...r.value };
  return null;
}
function replacement(query: SearchQuery, m: Match): string {
  const text = query.literal ? query.replace : query.replace.replace(/\\([nrt\\])/g, (_, c) => ({ n: '\n', r: '\r', t: '\t' })[c as string] ?? '\\');
  const groups = m.match;
  if (!query.regexp || !groups) return text;
  return text.replace(/\$([$&]|\d+)/g, (all, i: string) => {
    if (i === '&') return groups[0];
    if (i === '$') return '$';
    for (let l = i.length; l > 0; l--) {
      const n = Number(i.slice(0, l));
      if (n > 0 && n < groups.length) return (groups[n] ?? '') + i.slice(l);
    }
    return all;
  });
}
/** Replace and Next while the current match has an end inside a CRLF. */
function searchStep(tr: Transaction): TransactionSpec | null {
  const state = tr.startState;
  const at = state.field(foundMatch, false);
  if (!at || tr.docChanged || !isSearch(tr)) return null;
  const query = getSearchQuery(state);
  const now = firstMatch(query, state, at.from);
  if (!now || now.from !== at.from || now.to !== at.to) return null;
  const replacing = tr.isUserEvent('input.replace');
  const raw = tr.newSelection.main;
  if (!replacing && (raw.from !== at.from || raw.to !== at.to)) return null;
  const changes = state.changes(replacing ? { from: at.from, to: at.to, insert: state.toText(replacement(query, now)) } : []);
  const next = firstMatch(query, state, at.to) ?? firstMatch(query, state, 0);
  const left = next && !(replacing && next.from < at.to && next.to > at.from) ? next : null;
  const sel = left ? EditorSelection.single(left.from, left.to).map(changes) : EditorSelection.single(changes.mapPos(at.to, 1));
  const whole = wholeSelection(changes.apply(state.doc), sel);
  return { changes, selection: whole ?? sel, effects: whole && left ? found.of(sel.main) : [], userEvent: replacing ? 'input.replace' : 'select.search', scrollIntoView: true };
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

/** Text from outside that has any CR is taken as it is. With only LF breaks it gets the ending Enter would type at `pos`. */
export function pasted(text: string, state: EditorState, choice: Ending, pos = state.selection.main.from): string {
  if (text.includes('\r')) return text;
  return text.replaceAll('\n', ENDINGS[endingAt(state, Math.min(pos, state.doc.length), choice)]);
}

export function typeEnding(state: EditorState, choice: Ending) {
  return state.changeByRange((r) => {
    const insert = ENDINGS[endingAt(state, r.from, choice)];
    return { changes: { from: r.from, to: r.to, insert: state.toText(insert) }, range: EditorSelection.cursor(r.from + insert.length) };
  });
}

// The stock line commands give and take the LF alone. These work on whole lines, ending
// included, and so do nothing where that would need the last line, which has no ending to give.
const lineBlock = ({ doc, selection: { main } }: EditorState) => {
  const last = doc.lineAt(main.empty ? main.to : main.to - 1);
  return { from: doc.lineAt(main.from).from, to: Math.min(doc.length, last.to + 1), ended: last.to < doc.length };
};
const moveLine = (up: boolean): Command => (view) => {
  const { state } = view;
  if (state.readOnly) return false;
  const { doc } = state;
  const block = lineBlock(state);
  const other = up ? (block.from > 0 ? doc.lineAt(block.from - 1) : null) : block.ended ? doc.lineAt(block.to) : null;
  if (!block.ended || !other || other.to === doc.length) return true;
  const { from, to } = { from: other.from, to: other.to + 1 };
  const by = up ? from - to : to - from;
  const { anchor, head } = state.selection.main;
  view.dispatch({
    changes: [{ from, to }, { from: up ? block.to : block.from, insert: doc.slice(from, to) }],
    selection: { anchor: anchor + by, head: head + by }, userEvent: 'move.line', scrollIntoView: true,
    // It is the other line that is taken out and put back, so positions in it go along.
    annotations: relocated.of({ from, to, at: up ? block.to : block.from }),
  });
  return true;
};
const copyLine = (up: boolean): Command => (view) => {
  const { state } = view;
  if (state.readOnly) return false;
  const { from, to, ended } = lineBlock(state);
  if (!ended) return true;
  const { anchor, head } = state.selection.main;
  const by = up ? 0 : to - from;
  view.dispatch({ changes: { from: up ? to : from, insert: state.doc.slice(from, to) }, selection: { anchor: anchor + by, head: head + by }, userEvent: 'input.copyline', scrollIntoView: true });
  return true;
};
const removeLine: Command = (view) => {
  if (view.state.readOnly) return false;
  const { doc, selection } = view.state;
  let from = doc.lineAt(selection.main.from).from;
  const last = doc.lineAt(selection.main.to);
  // The last line takes the ending before it along, unless that is the blank line that ends the head.
  if (last.to === doc.length && from > 0 && from !== view.state.field(bodyStart, false)) from -= insideCrlf(doc, from - 1) ? 2 : 1;
  view.dispatch({ changes: { from, to: Math.min(doc.length, last.to + 1) }, userEvent: 'delete.line', scrollIntoView: true });
  return true;
};
const REPLACED = new Map<Command, Command | null>([
  [insertNewlineAndIndent, null], [insertBlankLine, null], [deleteLine, removeLine],
  [moveLineUp, moveLine(true)], [moveLineDown, moveLine(false)], [copyLineUp, copyLine(true)], [copyLineDown, copyLine(false)],
]);
// Keys step over and delete a CRLF as one. A click must not: CodeMirror would push a click at
// the end of a line on to the next line, so for the pointer only the guard applies.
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
/** Deletes up to an edge of the line, or the line break when the cursor is at that edge already. */
const deleteTo = (forward: boolean, edge: (view: EditorView, r: SelectionRange) => number): Command => (view) => {
  const { state } = view;
  const r = state.selection.main;
  const pos = outside(state.doc, edge(view, r));
  if (!r.empty || (forward ? pos <= r.head : pos >= r.head)) return (forward ? deleteCharForward : deleteCharBackward)(view);
  view.dispatch({ changes: { from: Math.min(pos, r.head), to: Math.max(pos, r.head) }, userEvent: forward ? 'delete.forward' : 'delete.backward', scrollIntoView: true });
  return true;
};
const toRowStart = keyed(deleteTo(false, (view, r) => view.moveToLineBoundary(r, false).head))!;
const toRowEnd = keyed(deleteTo(true, (view, r) => view.moveToLineBoundary(r, true).head))!;
const toLineStart = keyed(deleteTo(false, ({ state }, r) => state.doc.lineAt(r.head).from))!;
const toLineEnd = keyed(deleteTo(true, ({ state }, r) => state.doc.lineAt(r.head).to))!;

const keys = defaultKeymap.flatMap((b): KeyBinding[] => {
  const own = b.run && REPLACED.get(b.run);
  if (own === null) return [];
  // Up and down aim at a column. Past the end of a shorter line that is inside its CRLF, and
  // stepping over it would skip that line, so there the guard alone puts the cursor right.
  if (/ArrowUp|ArrowDown|Page/.test(b.key ?? '')) return [{ ...b, run: own ?? b.run }];
  return [{ ...b, run: keyed(own ?? b.run), shift: keyed(b.shift) }];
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
const lineEnds = (ends: boolean, every: boolean) =>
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
              deco.add(at, at + 1, every || (ends && at >= body) ? bodyCrlf : hiddenCr);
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

// The clipboard. Plain text cannot carry raw bytes, so a copy also puts the editor text itself
// there, in a format of our own that a reload or a second window can read. It is JSON, which
// writes the lone surrogates of raw bytes as escapes.
const CLIP = 'application/x-hermaion';
/** `line`: copied with nothing selected. `bytes`: from a view that shows the bytes as they are, not laid out again. */
type Clip = { text: string; line: boolean; bytes: boolean };
const plain = (text: string) => text.replace(/[\udc80-\udcff]/gu, '\ufffd');
/** Some clipboards rewrite line breaks or drop NUL. */
const loose = (text: string) => text.replace(/[\r\n\0]/g, '');

function readClip(data: DataTransfer): Clip {
  const text = data.getData('text/plain') || data.getData('text/uri-list');
  try {
    const c = JSON.parse(data.getData(CLIP)) as Clip & { v: number };
    // Any page can put this format on the clipboard. Only what the visible text also says is believed.
    if (c.v === 1 && typeof c.text === 'string' && loose(plain(c.text)) === loose(text)) return { text: c.text, line: c.line === true, bytes: c.bytes === true };
  } catch {
    // Copied somewhere else, or damaged on the way.
  }
  return { text, line: false, bytes: false };
}
const writeClip = (data: DataTransfer, clip: Clip) => data.setData(CLIP, JSON.stringify({ v: 1, ...clip }));

function clipboard(bytes: boolean, choice: () => Ending): Extension {
  // What the drop under way holds and where it lands. CodeMirror moves the text; this says what it is.
  let landing: { clip: Clip | null; pos: number } | null = null;
  const arrive = (clip: Clip, state: EditorState, pos?: number) => (clip.bytes ? clip.text : pasted(clip.text, state, choice(), pos));
  const copy = (e: ClipboardEvent, view: EditorView) => {
    if (!e.clipboardData) return false;
    const { state } = view;
    let { from, to } = state.selection.main;
    const line = from === to;
    if (line) {
      const l = state.doc.lineAt(from);
      [from, to] = [l.from, Math.min(state.doc.length, l.to + 1)];
    }
    if (from === to) return true;
    const text = state.sliceDoc(from, to);
    e.clipboardData.clearData();
    e.clipboardData.setData('text/plain', plain(text));
    writeClip(e.clipboardData, { text, line, bytes });
    if (e.type === 'cut' && !state.readOnly) view.dispatch({ changes: { from, to }, userEvent: 'delete.cut', scrollIntoView: true });
    return true;
  };
  return [
    EditorView.clipboardOutputFilter.of(plain),
    EditorView.clipboardInputFilter.of((text, state) => {
      const l = landing;
      landing = null;
      return arrive(l?.clip ?? { text, line: false, bytes: false }, state, l?.pos);
    }),
    EditorView.domEventHandlers({
      copy,
      cut: copy,
      paste(e, view) {
        const { state } = view;
        if (state.readOnly || !e.clipboardData) return state.readOnly;
        const clip = readClip(e.clipboardData);
        const sel = state.selection.main;
        if (clip.line && sel.empty) {
          const at = state.doc.lineAt(sel.head).from;
          let insert = arrive(clip, state, at);
          // The last line of a message has no ending to bring along.
          if (!insert.endsWith('\n')) insert += ENDINGS[endingAt(state, at, choice() === 'cr' ? 'auto' : choice())];
          view.dispatch({ changes: { from: at, insert: state.toText(insert) }, selection: { anchor: sel.head + insert.length }, userEvent: 'input.paste', scrollIntoView: true });
        } else if (clip.text) view.dispatch(state.replaceSelection(state.toText(arrive(clip, state))), { userEvent: 'input.paste', scrollIntoView: true });
        return true;
      },
      dragstart(e, view) {
        const { from, to } = view.state.selection.main;
        if (e.dataTransfer && from < to) writeClip(e.dataTransfer, { text: view.state.sliceDoc(from, to), line: false, bytes });
        return false;
      },
      dragover(e, view) {
        // Chrome takes no drop on a mark, such as the one for a lone CR, unless it is told to.
        if (!view.state.readOnly && !(e.target as HTMLElement).isContentEditable) e.preventDefault();
        return false;
      },
      drop(e, view) {
        if (view.state.readOnly || !e.dataTransfer) return view.state.readOnly;
        // The text of a dropped file is read later, by CodeMirror.
        landing = { clip: e.dataTransfer.files.length ? null : readClip(e.dataTransfer), pos: view.posAtCoords({ x: e.clientX, y: e.clientY }, false) };
        return false;
      },
    }),
  ];
}

// Selected text that an input method is writing over: out of sight at once, and out of the
// message when the composition ends. Until then it keeps the CR and LF around it apart.
type Span = { from: number; to: number };
const writeOver = StateEffect.define<Span | null>();
const writtenOver = StateField.define<Span | null>({
  create: () => null,
  update(v, tr) {
    for (const e of tr.effects) if (e.is(writeOver)) return e.value;
    if (!v || !tr.docChanged) return v;
    const [from, to] = [tr.changes.mapPos(v.from, 1), tr.changes.mapPos(v.to, -1)];
    return from < to ? { from, to } : null;
  },
  provide: (f) => Prec.highest(EditorView.decorations.from(f, (v) => (v ? Decoration.set(Decoration.replace({}).range(v.from, v.to)) : Decoration.none))),
});

/**
 * Chrome can also edit the page by itself: shortcuts that no binding above takes, menus, and
 * input methods. It knows nothing of the hidden CRs, so each such edit is done here instead,
 * and one that has no meaning in plain text is refused. Only the text of an input method
 * that is still being composed has to go through the page; the guard sees the result.
 */
const nativeEdits = (enterKey: Command): Extension => {
  const commands: Record<string, Command | undefined> = {
    deleteContentBackward: keyed(deleteCharBackward), deleteContentForward: keyed(deleteCharForward),
    deleteWordBackward: keyed(deleteGroupBackward), deleteWordForward: keyed(deleteGroupForward),
    deleteSoftLineBackward: toRowStart, deleteSoftLineForward: toRowEnd, deleteHardLineBackward: toLineStart, deleteHardLineForward: toLineEnd,
    deleteEntireSoftLine: removeLine, insertParagraph: enterKey, insertLineBreak: enterKey,
  };
  const start = EditorView.domEventObservers({
    // An input method writes over the selection through the page. Where that holds a marked
    // character, the line is drawn again under it, Chrome commits what it has and starts over:
    // the first keystroke stays. So the selection goes first, and it composes at a cursor.
    // Between a lone CR and an LF that would make one CRLF of the two, with no place left to
    // compose in. There the selection is hidden first, and goes when the composition ends.
    // An observer, because CodeMirror's own deletes a selection of several lines before any handler.
    compositionstart(_, view) {
      const { state } = view;
      const { from, to, empty } = state.selection.main;
      if (state.readOnly || empty) return;
      if (state.sliceDoc(Math.max(0, from - 1), from) === '\r' && state.sliceDoc(to, to + 1) === '\n') view.dispatch({ selection: { anchor: to }, effects: writeOver.of({ from, to }) });
      else view.dispatch(state.replaceSelection(''), { userEvent: 'input.type.compose' });
    },
  });
  return Prec.highest([start, EditorView.domEventHandlers({
    compositionend(_, view) {
      const over = view.state.field(writtenOver);
      // The same user event as the text itself, so that one undo takes back both.
      if (over) view.dispatch({ changes: over, effects: writeOver.of(null), userEvent: 'input.type.compose' });
      return false;
    },
    beforeinput(e, view) {
      const { state } = view;
      if (state.readOnly) return true;
      const type = e.inputType;
      if (!e.cancelable || e.isComposing || view.compositionStarted || type.startsWith('history')) return false;
      if (type === 'insertText' || type === 'insertReplacementText') {
        const insert = state.toText(pasted(e.data ?? e.dataTransfer?.getData('text/plain') ?? '', state, 'auto'));
        const [r] = type === 'insertReplacementText' ? e.getTargetRanges() : [];
        if (r) view.dispatch({ changes: { from: view.posAtDOM(r.startContainer, r.startOffset), to: view.posAtDOM(r.endContainer, r.endOffset), insert }, userEvent: 'input.type', scrollIntoView: true });
        else view.dispatch(state.replaceSelection(insert), { userEvent: 'input.type', scrollIntoView: true });
      } else commands[type]?.(view);
      return true;
    },
  })]);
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

const marking = new Compartment();
/** False once a message holds too many characters that need a mark. */
export const isMarked = (state: EditorState) => (marking.get(state) as Extension[]).length > 0;
/** Text that comes in later counts too, before it is drawn. */
const stopMarking = EditorState.transactionExtender.of((tr) => {
  if (!tr.docChanged || !isMarked(tr.startState)) return null;
  let added = 0;
  tr.changes.iterChanges((_a, _b, _c, _d, text) => (added += text.length));
  return added > 100 && tooManyMarks(tr.newDoc.toString()) ? { effects: marking.reconfigure([]) } : null;
});

/**
 * `ends` shows unusual line endings and says that the text is an image of the bytes; editors always do both.
 * `every` marks each CRLF too, for a text that is not a message and has no usual ending.
 */
export type WireOptions = { bodyOnly: boolean; editable: boolean; ends?: boolean; every?: boolean; marks?: boolean; choice: () => Ending };

export function wire({ bodyOnly, editable, ends = editable, every = false, marks = true, choice }: WireOptions): Extension {
  const enterKey: Command = (v) => enter(v, choice());
  return [
    // Only LF splits lines. The default also splits at CR and writes every break back as LF.
    EditorState.lineSeparator.of('\n'),
    bodyOnly ? [] : bodyStart,
    marking.of(marks ? [lineEnds(ends, every), highlightSpecialChars({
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
    })] : []),
    stopMarking,
    foundMatch,
    guard,
    writtenOver,
    // A page that cannot be edited cannot be changed by Chrome either. It can still have the focus.
    editable ? [] : [EditorState.readOnly.of(true), EditorView.editable.of(false), EditorView.contentAttributes.of({ tabindex: '0', 'aria-readonly': 'true' })],
    clipboard(ends, choice),
    nativeEdits(enterKey),
    keymap.of([
      { key: 'Enter', run: enterKey, shift: enterKey },
      { key: 'Mod-Shift-Backspace', run: toRowStart },
      { key: 'Mod-Shift-Delete', run: toRowEnd },
      ...keys,
    ]),
  ];
}
function enter(view: EditorView, choice: Ending): boolean {
  if (view.state.readOnly) return false;
  view.dispatch(typeEnding(view.state, choice), { userEvent: 'input', scrollIntoView: true });
  return true;
}
