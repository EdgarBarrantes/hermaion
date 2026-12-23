<script lang="ts">
  // A short field whose value may hold line breaks, typed and shown as in the message editors:
  // Enter is CRLF, and every line ending has its mark.
  import { history, historyKeymap } from '@codemirror/commands';
  import { EditorState } from '@codemirror/state';
  import { EditorView, drawSelection, keymap, placeholder as hint } from '@codemirror/view';
  import { untrack } from 'svelte';
  import { theme } from './editor';
  import { asGiven, dispatchGuarded, wire } from './wire';

  let { value, label, placeholder = '', onchange }: { value: string; label: string; placeholder?: string; onchange: (v: string) => void } = $props();

  let host: HTMLDivElement;
  let view: EditorView | undefined;

  $effect(() => {
    view = new EditorView({
      parent: host,
      dispatchTransactions: dispatchGuarded,
      state: EditorState.create({
        doc: untrack(() => value),
        extensions: [
          drawSelection(),
          history(),
          keymap.of(historyKeymap),
          wire({ bodyOnly: true, editable: true, every: true, choice: () => 'crlf' }),
          theme,
          EditorView.lineWrapping,
          hint(placeholder),
          EditorView.contentAttributes.of({ 'aria-label': label, spellcheck: 'false' }),
          EditorView.updateListener.of((u) => {
            if (u.docChanged && !u.transactions.some((tr) => tr.annotation(asGiven))) onchange(u.state.sliceDoc());
          }),
        ],
      }),
    });
    return () => view?.destroy();
  });
  $effect(() => {
    const next = value;
    if (view && view.state.sliceDoc() !== next) view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: view.state.toText(next) }, annotations: asGiven.of(true) });
  });
</script>

<div class="wire-field" bind:this={host}></div>

<style>
  .wire-field { flex: 1; min-width: 170px; max-height: 9em; overflow: auto; border: 1px solid var(--line); border-radius: 4px; background: var(--bg); }
  .wire-field :global(.cm-editor) { height: auto; }
  .wire-field :global(.cm-content) { padding: 2px 0; min-height: 0; }
  .wire-field:focus-within { outline: 2px solid var(--focus); outline-offset: -1px; }
</style>
