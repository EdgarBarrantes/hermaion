<script lang="ts">
  import { api } from '../lib/api';
  import { b64ToBytes, bytesToB64 } from '../lib/bytes';
  import { CHUNKS_MISSING, chunksMissing, flowUrl, fromEditable, messageBytes, reframe, removeHeader, toEditable, updateContentLength, wasDecoded, type EditableMessage } from '../lib/http';
  import type { HeldItem, InterceptItem } from '../lib/types';
  import CodeEditor from '../components/CodeEditor.svelte';
  import HexView from '../components/HexView.svelte';
  import Split from '../components/Split.svelte';
  import { app, attempt, loadIntercept, setIntercept, toggleIntercept } from '../state/app.svelte';
  import { isBinary } from '../lib/bytes';
  import { Drafts, forwardAll, sameHeld } from '../state/intercept';

  /** A larger binary body would make the text editor slow; it is shown as hex. */
  const BINARY_EDIT_MAX = 256 * 1024;

  let chosen = $state<number | null>(null);
  let updateLength = $state(true);
  let busy = false;
  let editor: CodeEditor | undefined = $state();

  const item = $derived(app.intercept.queue.find((q) => q.id === chosen) ?? app.intercept.queue[0] ?? null);

  // Edits are kept per held message until it leaves the queue.
  const drafts = new Drafts<EditableMessage>();
  $effect(() => drafts.keep(app.intercept.queue));
  let current = $state.raw<{ item: InterceptItem; edit: EditableMessage; hex: boolean } | null>(null);
  function open(it: InterceptItem) {
    const { raw, body } = messageBytes(it.message);
    current = { item: it, edit: drafts.get(it) ?? toEditable(raw), hex: isBinary(body) && body.length > BINARY_EDIT_MAX };
  }
  $effect(() => {
    const it = item;
    if (!it) {
      current = null;
      return;
    }
    if (current && sameHeld(current.item, it)) return;
    if (it.message) return open(it as InterceptItem);
    // Listed without its content: ask for this one.
    current = null;
    let wanted = true;
    attempt(api.interceptItem(it.id)).then((full) => wanted && full && open(full));
    return () => (wanted = false);
  });

  function edited(text: string) {
    if (!current) return;
    current.edit = { ...current.edit, text };
    drafts.set(current.item, current.edit);
    edits++;
  }

  function output(it: HeldItem): string | undefined {
    const draft = drafts.get(it);
    if (!draft) return undefined;
    const { message } = drafts.item(it.id)!;
    const original = messageBytes(message).raw;
    if (draft.text === toEditable(original).text) return undefined;
    let bytes = fromEditable(draft);
    // The editor holds the decompressed body, so it is sent as plain text.
    if (wasDecoded(message)) bytes = removeHeader(bytes, 'content-encoding');
    // The proxy took the chunks off the body it received, and what is sent back is used as given.
    if (updateLength) bytes = updateContentLength(chunksMissing(original) ? reframe(bytes) : bytes);
    return bytesToB64(bytes);
  }

  // Drafts are plain objects, so a count says when one has changed.
  let edits = $state(0);
  const unframed = $derived.by(() => {
    void edits;
    const out = current && output(current.item);
    return !!out && chunksMissing(b64ToBytes(out));
  });

  function dequeue(id: number) {
    drafts.delete(id);
    app.intercept.queue = app.intercept.queue.filter((q) => q.id !== id);
  }

  async function act(kind: 'forward' | 'drop' | 'all') {
    if (busy || (kind !== 'all' && !item)) return;
    busy = true;
    const it = item!;
    try {
      if (kind === 'all') {
        if (await attempt(forwardAll(app.intercept.queue, output, api, dequeue))) drafts.clear();
      } else {
        // Inside an async function, so an edit that cannot be encoded is shown like any error.
        const run = async () => (kind === 'forward' ? api.forward(it.id, output(it)) : api.drop(it.id));
        if (await attempt(run())) dequeue(it.id);
      }
      await loadIntercept();
    } finally {
      busy = false;
    }
  }

  function key(e: KeyboardEvent) {
    if (app.screen !== 'intercept' || app.palette || app.help || app.ask) return;
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && !e.defaultPrevented) {
      e.preventDefault();
      act('forward');
    } else if (e.altKey && e.key.toLowerCase() === 'd') {
      e.preventDefault();
      act('drop');
    }
  }
</script>

<svelte:window onkeydown={key} />

<div class="col">
  <div class="bar">
    <button class={['btn', { held: app.intercept.enabled }]} aria-pressed={app.intercept.enabled} onclick={toggleIntercept}>Intercept is {app.intercept.enabled ? 'on' : 'off'} <kbd>Alt I</kbd></button>
    <label class="check"><input type="checkbox" checked={app.intercept.responses} onchange={(e) => setIntercept({ responses: e.currentTarget.checked })} />Hold responses too</label>
    <label class="check"><input type="checkbox" checked={!!app.intercept.scope_only} onchange={(e) => setIntercept({ scope_only: e.currentTarget.checked })} />Only in scope</label>
    <span class="grow"></span>
    <button class="btn primary" disabled={!item} onclick={() => act('forward')}>Forward <kbd>Ctrl Enter</kbd></button>
    <button class="btn" disabled={!item} onclick={() => act('drop')}>Drop <kbd>Alt D</kbd></button>
    <button class="btn" disabled={!app.intercept.queue.length} onclick={() => act('all')}>Forward all</button>
  </div>
  <div class="fill">
    {#if !app.intercept.queue.length}
      <div class="empty">
        {#if app.intercept.enabled}
          <p>Waiting for traffic. The next request through the proxy will stop here.</p>
        {:else}
          <p>Intercept is off, so traffic passes straight through.</p>
          <p class="hint">Turn it on to hold each request before it reaches the server, change it, then forward or drop it.</p>
        {/if}
      </div>
    {:else}
      <Split id="intercept" initial={0.28}>
        {#snippet a()}
          <div class="queue">
            {#each app.intercept.queue as q (q.id)}
              <button class={['held-row', { sel: item?.id === q.id }]} onclick={() => (chosen = q.id)}>
                <span class={q.kind === 'request' ? 'out-title' : 'in-title'}>{q.kind}</span>
                <span class="url">{q.summary.method} {flowUrl(q.summary)}</span>
              </button>
            {/each}
          </div>
        {/snippet}
        {#snippet b()}
          {#if item && current && sameHeld(current.item, item)}
            <div class="col">
              <div class="bar">
                <h2 class={item.kind === 'request' ? 'out-title' : 'in-title'}>Held {item.kind}</h2>
                <span class="mono dim grow">{item.summary.method} {flowUrl(item.summary)}</span>
                <label class="check" title="Content-Length tells the server how many body bytes follow. Leave this on unless you are testing what happens when it is wrong."><input type="checkbox" bind:checked={updateLength} />Update Content-Length</label>
                <button class="btn plain" onclick={() => editor?.find()} disabled={current.hex}>Find</button>
              </div>
              {#if current.item.message.truncated}<div class="bar error">This body is truncated. Editing it would send only the stored part.</div>{/if}
              {#if unframed}<div class="bar hint" role="status">{CHUNKS_MISSING}</div>{/if}
              <div class="fill">
                {#if current.hex}
                  <HexView bytes={messageBytes(current.item.message).raw} />
                {:else}
                  {#key current}
                    <CodeEditor bind:this={editor} value={current.edit.text} onchange={edited} onsubmit={() => act('forward')} label="Held message" />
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
  .queue { position: absolute; inset: 0; overflow: auto; }
  .held-row { display: flex; gap: 10px; width: 100%; text-align: left; background: none; border: 0; border-bottom: 1px solid var(--line); padding: 5px 8px; cursor: pointer; font: 12px var(--mono); }
  .held-row span:first-child { width: 62px; flex: none; }
  .url { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .held-row.sel { background: var(--select); box-shadow: inset 3px 0 0 var(--held); }
</style>
