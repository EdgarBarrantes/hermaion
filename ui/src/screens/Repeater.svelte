<script lang="ts">
  import { api } from '../lib/api';
  import { b64ToBytes, bytesToB64 } from '../lib/bytes';
  import { duration, failureOf, noteOf, RETRIED, REUSED, size, statusClass } from '../lib/format';
  import { authority, CHUNKS_MISSING, chunksMissing, defaultPort, fromEditable, headerValue, parseHead, setHeader, setHttpVersion, splitMessage, toEditable, type EditableMessage } from '../lib/http';
  import { restoreSend } from '../lib/resend';
  import type { FlowDetail, RepeaterTab, Scheme } from '../lib/types';
  import CodeEditor from '../components/CodeEditor.svelte';
  import LineWarning from '../components/LineWarning.svelte';
  import MessageView from '../components/MessageView.svelte';
  import { applyChanges, requestLineProblem } from '../lib/requestline';
  import { sentKnowingly } from '../state/knowingly.svelte';
  import Split from '../components/Split.svelte';
  import { app, ask, attempt, go, openMenu } from '../state/app.svelte';
  import { sendToIntruder } from '../state/intruder.svelte';
  import { closeTab, loadTabs, newTab, rep, requestForEditing, save, send, setUi, tabUi } from '../state/repeater.svelte';

  loadTabs();

  const tab = $derived(rep.tabs.find((t) => t.id === rep.active) ?? null);
  const ui = $derived(tab ? tabUi(tab) : null);

  // The editor's text form of the active tab. The tab's bytes change only when you type.
  let meta: { id: number; b64: string; edit: EditableMessage } | null = null;
  function editable(t: RepeaterTab): EditableMessage {
    if (meta?.id !== t.id || meta.b64 !== t.raw_b64) meta = { id: t.id, b64: t.raw_b64, edit: toEditable(b64ToBytes(t.raw_b64)) };
    return meta.edit;
  }
  const editorText = $derived(tab ? editable(tab).text : '');
  function edited(text: string) {
    if (!tab) return;
    const edit = { ...editable(tab), text };
    tab.raw_b64 = bytesToB64(fromEditable(edit));
    meta = { id: tab.id, b64: tab.raw_b64, edit };
    save();
  }

  const problem = $derived(tab ? requestLineProblem(editorText) : null);
  const warning = $derived(problem && !sentKnowingly.has(problem.line) ? problem : null);
  /** The request line a send was held back for. */
  let stopped = $state('');
  /** Sends, unless the request line has bytes the user has not been told about. */
  function trySend(t: RepeaterTab) {
    // The editor has just told its text, so this is read again here.
    const p = requestLineProblem(editable(t).text);
    if (p && !sentKnowingly.has(p.line)) stopped = p.line;
    else send(t);
  }

  let response = $state.raw<FlowDetail | null>(null);
  $effect(() => {
    const id = tab && ui ? tab.history[ui.at] : undefined;
    if (id === undefined) {
      response = null;
      return;
    }
    if (response?.id === id) return;
    const ctl = new AbortController();
    api.flow(id, ctl.signal).then(
      (d) => (response = d),
      () => !ctl.signal.aborted && (response = null),
    );
    return () => ctl.abort();
  });

  function step(by: number) {
    if (!tab || !ui) return;
    const at = Math.max(0, Math.min(tab.history.length - 1, ui.at + by));
    if (at === ui.at) return;
    setUi(tab, { at });
    // Going back restores what was sent, so it can be edited from there. Undo brings back the text it replaced.
    restoreSend(tab.id, at, () => ({ tabs: rep.tabs, at: (t) => tabUi(t).at }), (id) => attempt(api.flow(id)), requestForEditing).then((done) => done && save());
  }

  function setScheme(scheme: Scheme) {
    if (!tab) return;
    if (tab.target.port === defaultPort(tab.target.scheme)) tab.target.port = defaultPort(scheme);
    tab.target.scheme = scheme;
    save();
  }
  /** Header-only actions change the bytes in place, so the body never goes through text. */
  function patch(change: (raw: Uint8Array) => Uint8Array) {
    if (!tab) return;
    tab.raw_b64 = bytesToB64(change(b64ToBytes(tab.raw_b64)));
    save();
  }
  function setHttp2(on: boolean) {
    if (!tab) return;
    setUi(tab, { http2: on });
    patch((raw) => setHttpVersion(raw, on ? '2' : '1.1'));
  }
  function syncHost() {
    if (tab) patch((raw) => setHeader(raw, 'host', authority(tab.target)));
  }
  // Only the start is decoded: this runs on every key, and a body can be megabytes.
  const HEAD_PEEK = 4 * 21_846;
  const hostHeader = $derived(tab ? headerValue(parseHead(splitMessage(b64ToBytes(tab.raw_b64.slice(0, HEAD_PEEK))).head).headers, 'host') : null);
  // The start alone rules out nearly every message.
  const unframed = $derived(!!tab && chunksMissing(b64ToBytes(tab.raw_b64.slice(0, HEAD_PEEK))) && chunksMissing(b64ToBytes(tab.raw_b64)));
  const mismatch = $derived(!!tab && hostHeader !== null && hostHeader !== authority(tab.target) && hostHeader !== `${tab.target.host}:${tab.target.port}`);

  async function rename(t: RepeaterTab) {
    const name = await ask('Tab name', t.name);
    if (name?.trim()) {
      t.name = name.trim();
      save();
    }
  }
  const duplicate = (t: RepeaterTab) => newTab({ name: `${t.name} copy`.slice(0, 40), target: { ...t.target }, raw_b64: t.raw_b64, history: [...t.history], update_length: tabUi(t).updateLength }, tabUi(t).http2);

  function tabMenu(e: MouseEvent, t: RepeaterTab) {
    rep.active = t.id;
    openMenu(e, [
      { label: 'Rename', run: () => rename(t) },
      { label: 'Duplicate', run: () => duplicate(t) },
      { label: 'Close', run: () => closeTab(t.id) },
    ]);
  }

  function key(e: KeyboardEvent) {
    if (app.screen !== 'repeater' || app.palette || app.help || app.ask) return;
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && !e.defaultPrevented && tab) {
      e.preventDefault();
      trySend(tab);
    } else if (e.altKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      e.preventDefault();
      step(e.key === 'ArrowLeft' ? -1 : 1);
    } else if (e.altKey && e.key.toLowerCase() === 'n') {
      e.preventDefault();
      newTab();
    } else if (e.altKey && e.key.toLowerCase() === 'w' && tab) {
      e.preventDefault();
      closeTab(tab.id);
    }
  }
</script>

<svelte:window onkeydown={key} />

<div class="col">
  <div class="tabs" role="tablist">
    {#each rep.tabs as t (t.id)}
      <div class={['tab', { on: t.id === rep.active }]}>
        <button role="tab" aria-selected={t.id === rep.active} onclick={() => (rep.active = t.id)} ondblclick={() => rename(t)} oncontextmenu={(e) => tabMenu(e, t)}>{t.name}</button>
        <button class="x" aria-label="Close {t.name}" onclick={() => closeTab(t.id)}>×</button>
      </div>
    {/each}
    <button class="btn plain" onclick={() => newTab()} title="New tab (Alt+N)">New tab</button>
    {#if tab}<button class="btn plain" onclick={() => duplicate(tab)}>Duplicate</button><button class="btn plain" onclick={() => rename(tab)}>Rename</button>{/if}
  </div>
  {#if !tab}
    <div class="empty">
      <p>Nothing to send yet. Pick a request in History and choose <b>Send to Repeater</b>.</p>
      <button class="btn primary" onclick={() => go('history')}>Go to History</button>
      <button class="btn" onclick={() => newTab()}>Write a request yourself</button>
    </div>
  {:else if ui}
    <div class="bar">
      <select aria-label="Scheme" value={tab.target.scheme} onchange={(e) => setScheme(e.currentTarget.value as Scheme)}><option>http</option><option>https</option></select>
      <input class="host mono" type="text" aria-label="Target host" bind:value={tab.target.host} oninput={save} />
      <input class="port mono" type="number" min="1" max="65535" aria-label="Target port" bind:value={tab.target.port} oninput={save} />
      {#if rep.sending[tab.id]}
        <button class="btn" onclick={() => rep.sending[tab.id].abort()}>Cancel</button>
      {:else}
        <button class="btn primary" disabled={!tab.target.host} onclick={() => trySend(tab)}>Send <kbd>Ctrl Enter</kbd></button>
      {/if}
      <button class="btn" aria-label="Previous send" title="Previous send (Alt+Left)" disabled={ui.at <= 0} onclick={() => step(-1)}>◀</button>
      <span class="mono dim">{tab.history.length ? `${ui.at + 1} / ${tab.history.length}` : 'not sent'}</span>
      <button class="btn" aria-label="Next send" title="Next send (Alt+Right)" disabled={ui.at >= tab.history.length - 1} onclick={() => step(1)}>▶</button>
      <label class="check" title="Content-Length tells the server how many body bytes follow. On: Hermaion sets it to match your edit. Off: your bytes are sent as written."><input type="checkbox" checked={ui.updateLength} onchange={(e) => setUi(tab, { updateLength: e.currentTarget.checked })} />Update Content-Length</label>
      <label class="check" title="Speak HTTP/2 to the server. The request is still edited as text."><input type="checkbox" checked={ui.http2} onchange={(e) => setHttp2(e.currentTarget.checked)} />HTTP/2</label>
      {#if mismatch}<button class="btn" title="The Host header differs from where the request is sent. That is fine for Host header tests." onclick={syncHost}>Host header says {hostHeader}. Match target</button>{/if}
    </div>
    <div class="fill">
      <Split id="repeater">
        {#snippet a()}
          <div class="col">
            <div class="bar">
              <h2 class="out-title">Request</h2>
              <span class="grow hint">Edit anything. Hermaion sends the bytes as written.</span>
              <button class="btn plain" onclick={() => tab.history[ui.at] && sendToIntruder(tab.history[ui.at], { updateLength: ui.updateLength })} disabled={ui.at < 0} title="Send the last sent request to Intruder">To Intruder</button>
            </div>
            {#if unframed}<div class="bar hint" role="status">{CHUNKS_MISSING}</div>{/if}
            <div class="fill">
              {#key tab.id}
                <CodeEditor value={editorText} onchange={edited} onsubmit={() => trySend(tab)} label="Request editor" />
              {/key}
            </div>
            {#if warning}
              <LineWarning problem={warning} stopped={stopped === warning.line} onencode={() => edited(applyChanges(editorText, warning.changes))} onsend={() => { sentKnowingly.add(warning.line); send(tab); }} />
            {/if}
          </div>
        {/snippet}
        {#snippet b()}
          <div class="col">
            {#if rep.errors[tab.id]}<div class="bar error" role="alert">{rep.errors[tab.id]}</div>{/if}
            {#if response}
              <div class="bar mono">
                <strong class={statusClass(response.status)}>{response.status ?? 'No response'}</strong>
                <span>{size(response.resp_len)}</span><span>{duration(response.duration_ms)}</span>
                {#if response.reused}<span class="dim" title={REUSED}>reused connection</span>{/if}
                {#if response.retried}<span class="dim" title={RETRIED}>sent twice</span>{/if}
                <span class="dim" title={noteOf(response.error) || failureOf(response.error)}>{noteOf(response.error) || failureOf(response.error)}</span>
              </div>
            {/if}
            <div class="fill">
              <MessageView side="response" message={response?.response ?? null} empty={rep.sending[tab.id] ? 'Sending' : rep.errors[tab.id] ? 'No response.' : 'Press Ctrl+Enter to send and see the response here.'} />
            </div>
          </div>
        {/snippet}
      </Split>
    </div>
  {/if}
</div>

<style>
  .tabs { display: flex; gap: 2px; padding: 3px 6px 0; background: var(--panel); border-bottom: 1px solid var(--line); overflow-x: auto; flex: none; align-items: center; }
  .tab { display: flex; border: 1px solid transparent; border-bottom: 0; border-radius: 5px 5px 0 0; flex: none; }
  .tab.on { background: var(--bg); border-color: var(--line); }
  .tab button { background: none; border: 0; cursor: pointer; padding: 3px 8px; color: var(--dim); }
  .tab.on button { color: var(--text); }
  .tab .x { padding-left: 0; }
  .host { width: 240px; }
  .port { width: 76px; }
</style>
