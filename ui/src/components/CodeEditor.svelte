<script module lang="ts">
  import type { Ending } from './wire';
  // One choice for every editor, so switching tabs does not change what Enter types.
  const typing = $state({ choice: 'auto' as Ending });
</script>

<script lang="ts">
  import { untrack } from 'svelte';
  import { history, historyKeymap } from '@codemirror/commands';
  import { openSearchPanel, search, searchKeymap } from '@codemirror/search';
  import { EditorState, Prec } from '@codemirror/state';
  import { EditorView, drawSelection, keymap, lineNumbers } from '@codemirror/view';
  import { bodyLanguage, httpLanguage, theme } from './editor';
  import { positions as ranges, positionsField, setPositions } from './positions';
  import { addPosition, removePositions, type Position } from '../lib/positions';
  import { asGiven, bodyStart, dispatchGuarded, endingAt, isMarked, tooManyMarks, wire } from './wire';

  let { value, readonly = false, ends = false, wrap = true, positions, bodyOnly = false, onchange, onsubmit, label }: {
    value: string;
    readonly?: boolean;
    /** Mark unusual line endings in a read-only view. Fixed for the life of the editor. */
    ends?: boolean;
    wrap?: boolean;
    /** Gives the editor positions (ranges beside the text), starting with these. */
    positions?: Position[];
    bodyOnly?: boolean;
    onchange?: (v: string, positions: Position[]) => void;
    onsubmit?: () => void;
    label: string;
  } = $props();

  let host: HTMLDivElement;
  let view: EditorView | undefined;
  /** The text the parent has, or null while it is not told of the last edits yet. */
  let given: string | null = null;
  /** `value` when it was last looked at. Another one means that the parent has moved on. */
  let seen = '';
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** Reading out and encoding megabytes for every key would make typing stutter. */
  const LARGE = 256 * 1024;

  function changed() {
    given = null;
    clearTimeout(timer);
    timer = undefined;
    if (view!.state.doc.length <= LARGE) tell();
    else timer = setTimeout(tell, 400);
  }
  function tell() {
    clearTimeout(timer);
    timer = undefined;
    // Chrome reports the loss of focus while the parent is already replacing this editor. The
    // text belongs to the message it was typed in, so it must not go to the next one.
    if (given !== null || !view || value !== seen) return;
    onchange?.((given = view.state.sliceDoc()), (view.state.field(positionsField, false) ?? []).map(({ from, to }) => ({ from, to })));
    seen = value;
  }
  /** Before anything outside the editor can use the text: a button, a shortcut, closing the page. */
  function tellNow() {
    if (timer !== undefined) tell();
  }
  let auto = $state('CRLF');
  let unfinished = $state(false);
  function watch(state: EditorState) {
    auto = endingAt(state, state.selection.main.from, 'auto').toUpperCase();
    unfinished = !bodyOnly && state.field(bodyStart) === null;
  }

  let unmarked = $state(false);

  function make(doc: string) {
    const mark = !tooManyMarks(doc);
    unmarked = !mark;
    // The positions start the editor off; a later list is the editor's own, told back.
    const start = untrack(() => positions);
    return EditorState.create({
      doc,
      extensions: [
        Prec.highest(keymap.of([{ key: 'Mod-Enter', run: () => (tellNow(), onsubmit?.(), !!onsubmit) }])),
        lineNumbers(),
        drawSelection(),
        history(),
        search({ top: true }),
        keymap.of([...searchKeymap, ...historyKeymap]),
        wire({ bodyOnly, editable: !readonly, ends: ends || !readonly, marks: mark, choice: () => typing.choice }),
        bodyOnly ? bodyLanguage : httpLanguage,
        theme,
        wrap ? EditorView.lineWrapping : [],
        start ? ranges(start) : [],
        EditorView.contentAttributes.of({ 'aria-label': label, spellcheck: 'false' }),
        EditorView.updateListener.of((u) => {
          if (!readonly && (u.docChanged || u.selectionSet)) watch(u.state);
          if (u.docChanged) unmarked = !isMarked(u.state);
          const marked = u.transactions.some((tr) => tr.effects.some((e) => e.is(setPositions)));
          if ((u.docChanged || marked) && !u.transactions.some((tr) => tr.annotation(asGiven))) changed();
        }),
      ],
    });
  }

  $effect(() => {
    given = seen = untrack(() => value);
    view = new EditorView({ state: make(given), parent: host, dispatchTransactions: dispatchGuarded });
    if (!readonly) watch(view.state);
    // Capturing, so it runs before the listener that saves the tabs.
    addEventListener('pagehide', tellNow, true);
    return () => {
      removeEventListener('pagehide', tellNow, true);
      // By now the parent may be showing another message, so late text would land in that one.
      clearTimeout(timer);
      timer = undefined;
      view?.destroy();
      view = undefined;
    };
  });
  $effect(() => {
    const next = (seen = value);
    if (!view || next === given) return;
    // What the parent sets now wins over edits it has not heard of. Undo brings them back.
    clearTimeout(timer);
    timer = undefined;
    given = next;
    const old = view.state.sliceDoc();
    if (old === next) return;
    // A read-only view starts fresh so syntax state and scroll match the new message.
    if (readonly) view.setState(make(next));
    else view.dispatch({ changes: difference(old, next), annotations: asGiven.of(true) });
  });

  /** The changed middle only, so the cursor and undo survive a patched header. */
  function difference(a: string, b: string) {
    const most = Math.min(a.length, b.length);
    let from = 0;
    while (from < most && a[from] === b[from]) from++;
    let tail = 0;
    while (tail < most - from && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail++;
    return { from, to: a.length - tail, insert: b.slice(from, b.length - tail) };
  }

  export function find() {
    if (view) openSearchPanel(view);
  }
  export function selection() {
    const r = view!.state.selection.main;
    return { from: r.from, to: r.to };
  }
  function setRanges(list: Position[]) {
    view?.dispatch({ effects: setPositions.of(list) });
    tellNow();
    view?.focus();
  }
  /** Marks the selection as one more position. Gives back why not, or null. */
  export function markSelection(): string | null {
    if (!view) return null;
    const { from, to } = view.state.selection.main;
    const next = addPosition(view.state.sliceDoc(), view.state.field(positionsField), from, to);
    if (typeof next === 'string') return next;
    setRanges(next);
    return null;
  }
  /** Removes the positions the selection touches, or all of them. The text stays. */
  export function clearPositions() {
    if (!view) return;
    const { from, to } = view.state.selection.main;
    setRanges(removePositions(view.state.field(positionsField), from, to));
  }
</script>

<svelte:window onblur={tellNow} />

<div class="editor">
  {#if unmarked}<div class="ends">Too many control characters to mark each one, so none are marked. The bytes are unchanged.</div>{/if}
  <!-- svelte-ignore a11y_no_static_element_interactions: the editor inside is the control -->
  <div class="text" bind:this={host} onfocusout={tellNow} onkeydown={(e) => !e.defaultPrevented && (e.ctrlKey || e.altKey || e.metaKey) && tellNow()}></div>
  {#if !readonly}
    <div class="ends">
      <label title="What the Enter key adds. Auto: CRLF in the head, and in the body the ending it already uses. Pasted text that has only LF line breaks gets the same ending.">Enter adds
        <select aria-label="Line ending for Enter" bind:value={typing.choice}>
          <option value="auto">Auto: {auto}</option><option value="crlf">CRLF</option><option value="lf">LF only</option><option value="cr">CR only</option>
        </select>
      </label>
      {#if unfinished}<span class="warn">No blank line ends the headers, so the server may keep waiting.</span>{/if}
    </div>
  {/if}
</div>

<style>
  .editor { position: absolute; inset: 0; overflow: hidden; display: flex; flex-direction: column; }
  .text { flex: 1; min-height: 0; }
  .ends { display: flex; flex: none; gap: 12px; align-items: center; padding: 1px 8px; background: var(--panel); border-top: 1px solid var(--line); color: var(--dim); font-size: 12px; }
  .ends select { height: 20px; font-size: 12px; padding: 0 2px; }
  .warn { color: var(--warn); }
</style>
