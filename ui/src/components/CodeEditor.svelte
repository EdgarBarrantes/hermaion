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
  import { bodyLanguage, httpLanguage, markers, theme } from './editor';
  import { bodyStart, endingAt, tooManyMarks, wire } from './wire';

  let { value, readonly = false, ends = false, wrap = true, marks = false, bodyOnly = false, onchange, onsubmit, label }: {
    value: string;
    readonly?: boolean;
    /** Mark unusual line endings in a read-only view. Fixed for the life of the editor. */
    ends?: boolean;
    wrap?: boolean;
    marks?: boolean;
    bodyOnly?: boolean;
    onchange?: (v: string) => void;
    onsubmit?: () => void;
    label: string;
  } = $props();

  let host: HTMLDivElement;
  let view: EditorView | undefined;
  let applying = false;
  let auto = $state('CRLF');
  let unfinished = $state(false);
  function watch(state: EditorState) {
    auto = endingAt(state, state.selection.main.from, 'auto').toUpperCase();
    unfinished = !bodyOnly && state.field(bodyStart) === null;
  }

  let unmarked = $state(false);

  function make(doc: string) {
    unmarked = tooManyMarks(doc);
    return EditorState.create({
      doc,
      extensions: [
        Prec.highest(keymap.of([{ key: 'Mod-Enter', run: () => (onsubmit?.(), !!onsubmit) }])),
        lineNumbers(),
        drawSelection(),
        history(),
        search({ top: true }),
        keymap.of([...searchKeymap, ...historyKeymap]),
        wire({ bodyOnly, editable: !readonly, ends: ends || !readonly, marks: !unmarked, choice: () => typing.choice }),
        bodyOnly ? bodyLanguage : httpLanguage,
        theme,
        wrap ? EditorView.lineWrapping : [],
        marks ? markers : [],
        EditorState.readOnly.of(readonly),
        EditorView.contentAttributes.of({ 'aria-label': label, spellcheck: 'false' }),
        EditorView.updateListener.of((u) => {
          if (!readonly && (u.docChanged || u.selectionSet)) watch(u.state);
          if (u.docChanged && !applying) onchange?.(u.state.doc.toString());
        }),
      ],
    });
  }

  $effect(() => {
    view = new EditorView({ state: make(untrack(() => value)), parent: host });
    if (!readonly) watch(view.state);
    return () => view?.destroy();
  });
  $effect(() => {
    const next = value;
    if (!view || view.state.doc.toString() === next) return;
    applying = true;
    // A read-only view starts fresh so syntax state and scroll match the new message.
    if (readonly) view.setState(make(next));
    else view.dispatch({ changes: difference(view.state.doc.toString(), next) });
    applying = false;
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
  export function replace(from: number, to: number, insert: string) {
    view?.dispatch({ changes: { from, to, insert }, selection: { anchor: from, head: from + insert.length } });
    view?.focus();
  }
</script>

<div class="editor">
  {#if unmarked}<div class="ends">Too many control characters to mark each one, so none are marked. The bytes are unchanged.</div>{/if}
  <div class="text" bind:this={host}></div>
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
