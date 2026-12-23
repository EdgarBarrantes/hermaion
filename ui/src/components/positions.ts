// Intruder positions in the editor: highlighted ranges that move with the text. They are not
// part of the document, so they never change a byte and every edit still passes the guard in
// wire.ts.
import { invertedEffects } from '@codemirror/commands';
import { Annotation, StateEffect, StateField, type EditorState, type Extension, type Text, type Transaction } from '@codemirror/state';
import { Decoration, EditorView, WidgetType, type DecorationSet } from '@codemirror/view';
import { mapPositions, normalize, type Change, type Position } from '../lib/positions';

export const setPositions = StateEffect.define<Position[]>();

/**
 * Set on a transaction that moves whole lines: the text [from, to) of the old document is
 * taken out and put back at `at`. Positions inside it go along.
 */
export const relocated = Annotation.define<{ from: number; to: number; at: number }>();

const view = (doc: Text) => ({ length: doc.length, slice: (from: number, to: number) => doc.sliceString(from, to) });

function after(list: Position[], tr: Transaction): Position[] {
  const changes: Change[] = [];
  tr.changes.iterChanges((from, to, _a, _b, text) => changes.push({ from, to, insert: text.length }));
  const text = view(tr.newDoc);
  const block = tr.annotation(relocated);
  if (!block) return mapPositions(list, changes, text);
  const goes = (p: Position) => p.from >= block.from && p.to <= block.to;
  // Where the block starts now: the place it was put, before anything that was put there.
  const start = tr.changes.mapPos(block.at, -1);
  const carried = list.filter(goes).map((p) => ({ from: p.from - block.from + start, to: p.to - block.from + start }));
  return normalize(text, [...mapPositions(list.filter((p) => !goes(p)), changes, text), ...carried]);
}

export const positionsField = StateField.define<Position[]>({
  create: () => [],
  update(list, tr) {
    const set = tr.effects.findLast((e) => e.is(setPositions));
    if (set) return set.value;
    if (tr.docChanged) return list.length ? after(list, tr) : list;
    // The cursor went elsewhere: what is typed next is no longer part of the value.
    const sel = tr.selection?.main;
    if (sel && list.some((p) => p.open && !(sel.empty && sel.head === p.to))) return list.map((p) => (p.open && !(sel.empty && sel.head === p.to) ? { ...p, open: false } : p));
    return list;
  },
});

/** Undo and redo bring back the positions that went with the text they bring back. */
const undoable = invertedEffects.of((tr) => {
  const before = tr.startState.field(positionsField);
  if (!before.length && !tr.state.field(positionsField).length) return [];
  return tr.docChanged || tr.effects.some((e) => e.is(setPositions)) ? [setPositions.of(before)] : [];
});

/** One end of a position, drawn as a bar. It holds no text, so it is never copied. */
class Edge extends WidgetType {
  constructor(readonly kind: 'open' | 'close' | 'empty', readonly n: number) {
    super();
  }
  eq(o: Edge) {
    return o.kind === this.kind && o.n === this.n;
  }
  toDOM() {
    const el = document.createElement('span');
    el.className = `cm-position-edge cm-position-${this.kind}`;
    if (this.kind !== 'close') el.dataset.n = String(this.n);
    el.title = `Position ${this.n}${this.kind === 'empty' ? ', empty: the payload is inserted here' : ''}`;
    return el;
  }
  ignoreEvent() {
    return false;
  }
}
const marked = Decoration.mark({ class: 'cm-position' });

function draw(state: EditorState): DecorationSet {
  return Decoration.set(
    state.field(positionsField).flatMap((p, i) => {
      if (p.from === p.to) return [Decoration.widget({ widget: new Edge('empty', i + 1), side: 1 }).range(p.from)];
      return [
        Decoration.widget({ widget: new Edge('open', i + 1), side: 1 }).range(p.from),
        marked.range(p.from, p.to),
        Decoration.widget({ widget: new Edge('close', i + 1), side: -1 }).range(p.to),
      ];
    }),
    true,
  );
}

export function positions(initial: readonly Position[]): Extension {
  return [
    positionsField.init((state) => normalize(view(state.doc), initial)),
    undoable,
    EditorView.decorations.compute([positionsField], draw),
  ];
}
