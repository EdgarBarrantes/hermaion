<script lang="ts">
  import { api } from '../lib/api';
  import { bytesToB64 } from '../lib/bytes';
  import { flowUrl, fromEditable, messageBytes, removeHeader, toEditable, updateContentLength, wasDecoded, type EditableMessage } from '../lib/http';
  import type { InterceptItem } from '../lib/types';
  import CodeEditor from '../components/CodeEditor.svelte';
  import HexView from '../components/HexView.svelte';
  import Split from '../components/Split.svelte';
  import { app, attempt, loadIntercept, setIntercept, toggleIntercept } from '../state/app.svelte';
  import { isBinary } from '../lib/bytes';

  let chosen = $state<number | null>(null);
  let updateLength = $state(true);
  let busy = false;
  let editor: CodeEditor | undefined = $state();

  const item = $derived(app.intercept.queue.find((q) => q.id === chosen) ?? app.intercept.queue[0] ?? null);

  // Edits are kept per held message until it leaves the queue.
  const drafts = new Map<number, EditableMessage>();
  let current = $state.raw<{ id: number; edit: EditableMessage; binary: boolean } | null>(null);
  $effect(() => {
    const it = item;
    if (!it) {
      current = null;
      return;
    }
    if (current?.id === it.id) return;
    const { raw, body } = messageBytes(it.message);
    current = { id: it.id, edit: drafts.get(it.id) ?? toEditable(raw), binary: isBinary(body) };
  });

  function edited(text: string) {
    if (!current) return;
    current.edit = { ...current.edit, text };
    drafts.set(current.id, current.edit);
  }

  function output(it: InterceptItem): string | undefined {
    const draft = drafts.get(it.id);
    if (!draft) return undefined;
    const original = messageBytes(it.message).raw;
    if (draft.text === toEditable(original).text) return undefined;
    let bytes = fromEditable(draft);
    // The editor holds the decompressed body, so it is sent as plain text.
    if (wasDecoded(it.message)) bytes = removeHeader(bytes, 'content-encoding');
    if (updateLength) bytes = updateContentLength(bytes);
    return bytesToB64(bytes);
  }

  async function act(kind: 'forward' | 'drop' | 'all') {
    if (busy || (kind !== 'all' && !item)) return;
    busy = true;
    const it = item!;
    if (kind === 'all') {
      // Forward the edited messages first so their changes are not lost.
      for (const q of app.intercept.queue) {
        const raw = output(q);
        if (raw) await attempt(api.forward(q.id, raw));
      }
      if (await attempt(api.forwardAll())) drafts.clear();
    } else {
      const done = await attempt(kind === 'forward' ? api.forward(it.id, output(it)) : api.drop(it.id));
      if (done) {
        drafts.delete(it.id);
        app.intercept.queue = app.intercept.queue.filter((q) => q.id !== it.id);
      }
    }
    await loadIntercept();
    busy = false;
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
          {#if item && current}
            <div class="col">
              <div class="bar">
                <h2 class={item.kind === 'request' ? 'out-title' : 'in-title'}>Held {item.kind}</h2>
                <span class="mono dim grow">{item.summary.method} {flowUrl(item.summary)}</span>
                <label class="check" title="Content-Length tells the server how many body bytes follow. Leave this on unless you are testing what happens when it is wrong."><input type="checkbox" bind:checked={updateLength} />Update Content-Length</label>
                <button class="btn plain" onclick={() => editor?.find()} disabled={current.binary}>Find</button>
              </div>
              {#if item.message.truncated}<div class="bar error">This body is truncated. Editing it would send only the stored part.</div>{/if}
              <div class="fill">
                {#if current.binary}
                  <HexView bytes={messageBytes(item.message).raw} />
                {:else}
                  {#key current.id}
                    <CodeEditor bind:this={editor} value={current.edit.text} onchange={edited} onsubmit={() => act('forward')} label="Held message" />
                  {/key}
                {/if}
              </div>
              {#if current.binary}<div class="bar hint">Binary body: it can be forwarded or dropped, not edited.</div>{/if}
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
