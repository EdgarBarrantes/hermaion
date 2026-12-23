<script lang="ts">
  import { untrack } from 'svelte';
  import { api } from '../lib/api';
  import { b64ToBytes } from '../lib/bytes';
  import { CHUNKS_MISSING, chunksMissing, flowUrl, messageBytes, toEditable, type EditableMessage } from '../lib/http';
  import type { InterceptItem } from '../lib/types';
  import CodeEditor from '../components/CodeEditor.svelte';
  import HexView from '../components/HexView.svelte';
  import Split from '../components/Split.svelte';
  import { ApiError } from '../lib/api';
  import { passedNote } from '../lib/format';
  import VirtualList from '../components/VirtualList.svelte';
  import { app, attempt, dequeue as unlist, held, setIntercept, toggleIntercept } from '../state/app.svelte';
  import { isBinary } from '../lib/bytes';
  import { sameHeld } from '../state/intercept';
  import { drafts, forwardEverything, heldOutput, options, release as releaseHeld } from '../state/held.svelte';

  /** A larger binary body would make the text editor slow; it is shown as hex. */
  const BINARY_EDIT_MAX = 256 * 1024;

  let chosen = $state<number | null>(null);
  let editor: CodeEditor | undefined = $state();

  const queue = $derived(held.state.queue);
  const item = $derived(queue.find((q) => q.id === chosen) ?? queue[0] ?? null);

  // Only against a queue that was read: a dropped connection must not throw the edits away.
  $effect(() => {
    if (held.known) drafts.keep(queue);
  });
  let current = $state.raw<{ item: InterceptItem; edit: EditableMessage; hex: boolean } | null>(null);
  function open(it: InterceptItem) {
    const { raw, body } = messageBytes(it.message);
    current = { item: it, edit: drafts.get(it) ?? toEditable(raw), hex: isBinary(body) && body.length > BINARY_EDIT_MAX };
  }
  $effect(() => {
    const it = item;
    // What is shown now is read without depending on it, or one message would be fetched twice.
    const shown = untrack(() => current);
    if (!it) {
      current = null;
      return;
    }
    if (shown && sameHeld(shown.item, it)) return;
    if (it.message) return open(it as InterceptItem);
    // Listed without its content: ask for this one.
    current = null;
    let wanted = true;
    api.interceptItem(it.id).then(
      (full) => wanted && open(full),
      // 404: it left the queue meanwhile, and the step that says so is on its way.
      (e) => wanted && (e instanceof ApiError && e.status === 404 ? unlist(it.id) : attempt(Promise.reject(e))),
    );
    return () => (wanted = false);
  });

  function edited(text: string) {
    if (!current) return;
    current.edit = { ...current.edit, text };
    drafts.set(current.item, current.edit);
    edits++;
  }

  // Drafts are plain objects, so a count says when one has changed.
  let edits = $state(0);
  const unframed = $derived.by(() => {
    void edits;
    const out = current && heldOutput(current.item);
    return !!out && chunksMissing(b64ToBytes(out));
  });

  const release = (kind: 'forward' | 'drop') => item && releaseHeld(item, kind);

  function key(e: KeyboardEvent) {
    if (app.screen !== 'intercept' || app.palette || app.help || app.ask) return;
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && !e.defaultPrevented) {
      e.preventDefault();
      release('forward');
    } else if (e.altKey && e.key.toLowerCase() === 'd') {
      e.preventDefault();
      release('drop');
    }
  }
</script>

<svelte:window onkeydown={key} />

<div class="col">
  <div class="bar">
    <button class={['btn', { held: held.state.enabled }]} aria-pressed={held.state.enabled} onclick={toggleIntercept}>Intercept is {held.state.enabled ? 'on' : 'off'} <kbd>Alt I</kbd></button>
    <label class="check"><input type="checkbox" checked={held.state.responses} onchange={(e) => setIntercept({ responses: e.currentTarget.checked })} />Hold responses too</label>
    <label class="check"><input type="checkbox" checked={held.state.scope_only} onchange={(e) => setIntercept({ scope_only: e.currentTarget.checked })} />Only in scope</label>
    <span class="grow"></span>
    <button class="btn primary" disabled={!item} onclick={() => release('forward')}>Forward <kbd>Ctrl Enter</kbd></button>
    <button class="btn" disabled={!item} onclick={() => release('drop')}>Drop <kbd>Alt D</kbd></button>
    <button class="btn" disabled={!queue.length} onclick={() => forwardEverything()}>Forward all</button>
  </div>
  {#if held.state.passed}
    <div class="bar passed" role="status">{passedNote(held.state.passed)}. They went through unchanged by you.{held.state.enabled && queue.length ? ' Forward or drop some and new ones are held again.' : ''}</div>
  {/if}
  <div class="fill">
    {#if !queue.length}
      <div class="empty">
        {#if held.state.enabled}
          <p>Waiting for traffic. The next request through the proxy will stop here.</p>
        {:else}
          <p>Intercept is off, so traffic passes straight through.</p>
          <p class="hint">Turn it on to hold each request before it reaches the server, change it, then forward or drop it.</p>
        {/if}
      </div>
    {:else}
      <Split id="intercept" initial={0.28}>
        {#snippet a()}
          <VirtualList count={queue.length} rowHeight={27} label="Held messages">
            {#snippet row(i)}
              {const q = $derived(queue[i])}
              {#if q}
                <button class={['held-row', { sel: item?.id === q.id }]} data-held={q.id} onclick={() => (chosen = q.id)}>
                  <span class={q.kind === 'request' ? 'out-title' : 'in-title'}>{q.kind}</span>
                  <span class="url">{q.summary.method} {flowUrl(q.summary)}</span>
                </button>
              {/if}
            {/snippet}
          </VirtualList>
        {/snippet}
        {#snippet b()}
          {#if item && current && sameHeld(current.item, item)}
            <div class="col">
              <div class="bar">
                <h2 class={item.kind === 'request' ? 'out-title' : 'in-title'}>Held {item.kind}</h2>
                <span class="mono dim grow url" data-testid="held-url" title={flowUrl(item.summary)}>{item.summary.method} {flowUrl(item.summary)}</span>
                <label class="check" title="Content-Length tells the server how many body bytes follow. Leave this on unless you are testing what happens when it is wrong."><input type="checkbox" bind:checked={options.updateLength} />Update Content-Length</label>
                <button class="btn plain" onclick={() => editor?.find()} disabled={current.hex}>Find</button>
              </div>
              {#if current.item.message.truncated}<div class="bar error">This body is truncated. Editing it would send only the stored part.</div>{/if}
              {#if unframed}<div class="bar hint" role="status">{CHUNKS_MISSING}</div>{/if}
              <div class="fill">
                {#if current.hex}
                  <HexView bytes={messageBytes(current.item.message).raw} />
                {:else}
                  {#key current}
                    <CodeEditor bind:this={editor} value={current.edit.text} onchange={edited} onsubmit={() => release('forward')} label="Held message" />
                  {/key}
                {/if}
              </div>
              {#if current.hex}<div class="bar hint">Large binary body: it can be forwarded or dropped, not edited.</div>{/if}
            </div>
          {/if}
        {/snippet}
      </Split>
    {/if}
  </div>
</div>

<style>
  .passed { color: var(--warn); }
  .held-row { display: flex; gap: 10px; height: 27px; width: 100%; text-align: left; background: none; border: 0; border-bottom: 1px solid var(--line); padding: 5px 8px; cursor: pointer; font: 12px var(--mono); }
  .held-row span:first-child { width: 62px; flex: none; }
  .url { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .url.grow { min-width: 120px; }
  .held-row.sel { background: var(--select); box-shadow: inset 3px 0 0 var(--held); }
</style>
