<script lang="ts">
  import { api } from '../lib/api';
  import { duration, size, statusClass, time } from '../lib/format';
  import { editableBytes, flowUrl, isCut } from '../lib/http';
  import { toCurl } from '../lib/curl';
  import type { SortKey } from '../lib/flowstore';
  import type { Flow, Highlight } from '../lib/types';
  import FlowPair from '../components/FlowPair.svelte';
  import Split from '../components/Split.svelte';
  import VirtualList from '../components/VirtualList.svelte';
  import { app, ask, attempt, copy, openMenu, toast, type MenuItem } from '../state/app.svelte';
  import { hist, limits, loadAll, loadMore, loadNewer, reload, removeLocal, sortBy, store, view } from '../state/history.svelte';
  import { sendToIntruder } from '../state/intruder.svelte';
  import { sendToRepeater } from '../state/repeater.svelte';

  const COLUMNS: [SortKey, string, string][] = [
    ['id', '#', '62px'], ['ts', 'Time', '76px'], ['method', 'Method', '70px'], ['host', 'Host', 'minmax(110px, 1.2fr)'],
    ['path', 'Path', 'minmax(160px, 3fr)'], ['status', 'Status', '54px'], ['resp_len', 'Length', '68px'], ['mime', 'Type', '54px'],
    ['duration_ms', 'Time taken', '74px'],
  ];
  const cols = COLUMNS.map((c) => c[2]).join(' ') + ' 66px minmax(80px, 1.4fr)';
  const COLOURS: Highlight[] = ['red', 'orange', 'yellow', 'green', 'blue', 'purple'];

  let list: VirtualList | undefined = $state();
  let stacked = $state(localStorage.getItem('hermes.stacked') === '1');
  let searchBox: HTMLInputElement;

  view.shift = (rows) => list?.shift(rows);
  /** Near the top, flows that older ones pushed out of memory are fetched again. */
  function scrolledTo(i: number) {
    view.anchor = i;
    if (i < 40) loadNewer();
  }

  const count = $derived((hist.version, store.size));
  const rowAt = (i: number, _v: number) => store.rows[i];

  let timer: ReturnType<typeof setTimeout>;
  function changed(delay = 200) {
    clearTimeout(timer);
    timer = setTimeout(reload, delay);
  }
  const filtering = $derived(Object.values(hist.query).some(Boolean));
  function clearFilters() {
    Object.assign(hist.query, { q: '', scope_only: false, source: '', method: '', status: '', host: '', mime: '', search_bodies: false });
    changed(0);
  }

  function select(f: Flow) {
    hist.selected = f.id;
  }
  function click(e: MouseEvent, f: Flow) {
    if (e.ctrlKey || e.metaKey) {
      const marked = new Set(hist.marked);
      marked.has(f.id) ? marked.delete(f.id) : marked.add(f.id);
      hist.marked = marked;
    } else if (e.shiftKey && hist.selected !== null) {
      const a = store.indexOf(hist.selected);
      const b = store.indexOf(f.id);
      if (a >= 0) hist.marked = new Set(store.rows.slice(Math.min(a, b), Math.max(a, b) + 1).map((r) => r.id));
      return;
    } else hist.marked = new Set();
    select(f);
  }

  const targets = (f: Flow) => (hist.marked.has(f.id) ? [...hist.marked] : [f.id]);

  async function annotate(ids: number[], patch: { comment?: string; highlight?: string | null }) {
    for (const id of ids) {
      const f = await attempt(api.annotate(id, patch));
      if (!f) return;
      if (store.get(id)) store.upsert([f]);
      hist.version++;
    }
  }
  /** The row with nothing cut, for actions that use its texts. */
  const whole = async (f: Flow): Promise<Flow | undefined> => (isCut(f) ? attempt(api.flow(f.id)) : f);
  async function comment(row: Flow) {
    const ids = targets(row);
    const f = await whole(row);
    if (!f) return;
    const text = await ask(`Comment on request ${f.id}`, f.comment);
    if (text !== null) annotate(ids, { comment: text });
  }
  async function copyUrl(row: Flow) {
    const f = await whole(row);
    if (f) copy(flowUrl(f), 'the URL');
  }
  async function remove(ids: number[]) {
    if (await attempt(api.deleteFlows(ids))) removeLocal(ids);
  }
  async function clearAll() {
    const answer = await ask(`Delete all ${app.flowCount.toLocaleString()} flows in this project? Type "delete" to confirm.`);
    if (answer?.trim().toLowerCase() === 'delete') await attempt(api.deleteFlows());
  }
  async function copyCurl(f: Flow) {
    const d = await attempt(api.flow(f.id));
    if (!d) return;
    if (d.request.truncated) toast('The stored body is truncated, so this command is incomplete.', true);
    copy(toCurl(editableBytes(d.request), d), 'as curl');
  }
  async function addToScope(row: Flow) {
    const f = await whole(row);
    const scope = f && (await attempt(api.scope()));
    if (!f || !scope) return;
    scope.include.push({ enabled: true, scheme: 'any', host: f.host, port: null, path_prefix: '' });
    if (await attempt(api.setScope(scope))) toast(`${f.host} is now in scope`);
  }

  function menu(e: MouseEvent | { x: number; y: number }, f: Flow) {
    select(f);
    const ids = targets(f);
    const many = ids.length > 1;
    const items: MenuItem[] = [
      { label: 'Send to Repeater', key: 'r', run: () => sendToRepeater(f.id) },
      { label: 'Send to Intruder', key: 'i', run: () => sendToIntruder(f.id) },
      'sep',
      { label: `Add ${f.host} to scope`, run: () => addToScope(f) },
      { label: 'Copy URL', key: 'u', run: () => copyUrl(f) },
      { label: 'Copy as curl', run: () => copyCurl(f) },
      'sep',
      { label: 'Comment', key: 'c', run: () => comment(f) },
      ...COLOURS.map((c, i) => ({ label: `Highlight ${c}`, key: String(i + 1), run: () => annotate(ids, { highlight: c }) })),
      { label: 'Remove highlight', key: '0', run: () => annotate(ids, { highlight: null }) },
      'sep',
      { label: many ? `Delete ${ids.length} flows` : 'Delete', key: 'Del', run: () => remove(ids) },
    ];
    openMenu(e, items);
  }

  function move(to: number) {
    const i = Math.max(0, Math.min(store.size - 1, to));
    const f = store.rows[i];
    if (!f) return;
    select(f);
    list?.scrollToIndex(i);
  }

  function key(e: KeyboardEvent) {
    if (app.screen !== 'history' || app.menu || app.ask || app.palette || app.help) return;
    const el = e.target as HTMLElement;
    if (el.closest('input, textarea, select, .cm-editor') || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === '/') {
      e.preventDefault();
      return searchBox.focus();
    }
    // The other pane handles its own arrows and buttons.
    if (el.closest('button, [role=separator], .split .pane:not(:first-child)')) return;
    const at = hist.selected === null ? -1 : store.indexOf(hist.selected);
    const f = at >= 0 ? store.rows[at] : null;
    const step: Record<string, number> = { ArrowDown: at + 1, j: at + 1, ArrowUp: at - 1, k: at - 1, PageDown: at + 20, PageUp: at - 20, Home: 0, End: store.size - 1 };
    if (e.key in step) {
      e.preventDefault();
      return move(at < 0 ? 0 : step[e.key]);
    }
    if (!f) return;
    if (e.key === 'r') sendToRepeater(f.id);
    else if (e.key === 'i') sendToIntruder(f.id);
    else if (e.key === 'c') comment(f);
    else if (e.key === 'u') copyUrl(f);
    else if (e.key === 'Delete') remove(targets(f));
    else if (/^[0-6]$/.test(e.key) && e.shiftKey === false) annotate(targets(f), { highlight: COLOURS[Number(e.key) - 1] ?? null });
    else if (e.key === 'Enter' || e.key === 'm') menu({ x: 240, y: 120 }, f);
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
</script>

<svelte:window onkeydown={key} />

<div class="col">
  <div class="bar">
    <input class="search" type="search" placeholder="Search URL and comments  ( / )" aria-label="Search" bind:this={searchBox} bind:value={hist.query.q} oninput={() => changed(250)} />
    <label class="check" title="Also look inside request and response bodies. Slower."><input type="checkbox" bind:checked={hist.query.search_bodies} onchange={() => changed(0)} />Bodies</label>
    <label class="check" title="Scope is the list of hosts you are testing. Set it under Target."><input type="checkbox" bind:checked={hist.query.scope_only} onchange={() => changed(0)} />In scope only</label>
    <select aria-label="Source" bind:value={hist.query.source} onchange={() => changed(0)}>
      <option value="">All sources</option><option value="proxy">Proxy</option><option value="repeater">Repeater</option><option value="intruder">Intruder</option><option value="mcp">MCP</option>
    </select>
    {#if filtering}<button class="btn plain" onclick={clearFilters}>Clear filters</button>{/if}
    <span class="grow"></span>
    <span class="dim mono" data-testid="count">{count.toLocaleString()} of {hist.total.toLocaleString()}{hist.marked.size ? `, ${hist.marked.size} marked` : ''}</span>
    {#if count < hist.total}<button class="btn" title="Sorting only covers loaded rows. This loads the rest, up to {limits.rows.toLocaleString()}: beyond that, scroll to the end for older ones." onclick={loadAll} disabled={hist.loading || count >= limits.rows}>Load all</button>{/if}
    {#if hist.slid}<button class="btn" title="Newer requests are not in memory. This goes back to them." onclick={reload}>Newest</button>{/if}
    <button class="btn" onclick={() => { stacked = !stacked; localStorage.setItem('hermes.stacked', stacked ? '1' : '0'); }}>{stacked ? 'Side by side' : 'Stack messages'}</button>
    <button class="btn" onclick={clearAll}>Delete all</button>
  </div>
  <div class="fill">
    <Split id="history" dir="column" initial={0.5}>
      {#snippet a()}
        <div class="col table" style="--cols: {cols}">
          <div class="thead">
            {#each COLUMNS as [k, label] (k)}
              <button class={[{ on: hist.sortKey === k }]} aria-label="Sort by {label}" onclick={() => sortBy(k)}>{label}{hist.sortKey === k ? (hist.sortDir === 1 ? ' ▲' : ' ▼') : ''}</button>
            {/each}
            <button title="S in scope, E edited, W WebSocket, source letter if not the proxy" tabindex="-1">Flags</button>
            <button class={[{ on: hist.sortKey === 'comment' }]} onclick={() => sortBy('comment')}>Comment</button>
          </div>
          <div class="thead filters">
            <span></span><span></span>
            <input type="text" placeholder="GET" aria-label="Filter method" bind:value={hist.query.method} oninput={() => changed()} />
            <input type="text" placeholder="exact host" aria-label="Filter host" bind:value={hist.query.host} oninput={() => changed()} />
            <span></span>
            <input type="text" placeholder="4xx" aria-label="Filter status" bind:value={hist.query.status} oninput={() => /^$|^[1-5](\d\d|xx)$/i.test(hist.query.status) && changed()} />
            <span></span>
            <select aria-label="Filter type" bind:value={hist.query.mime} onchange={() => changed(0)}>
              <option value="">any</option>{#each ['html', 'json', 'js', 'css', 'xml', 'text', 'image', 'binary'] as m}<option>{m}</option>{/each}
            </select>
          </div>
          <div class="fill">
            <VirtualList bind:this={list} {count} version={hist.version} onend={loadMore} onfirst={scrolledTo} label="HTTP history">
              {#snippet row(i)}
                {const f = $derived(rowAt(i, hist.version))}
                {#if f}
                  <!-- svelte-ignore a11y_click_events_have_key_events -->
                  <div class={[`tr ${f.highlight ? 'hl-' + f.highlight : ''}`, { sel: hist.selected === f.id || hist.marked.has(f.id) }]} role="row" tabindex="-1" data-id={f.id} onclick={(e) => click(e, f)} ondblclick={() => sendToRepeater(f.id)} oncontextmenu={(e) => menu(e, f)}>
                    <span class="num dim">{f.id}</span>
                    <span class="dim">{time(f.ts)}</span>
                    <span class="out-title">{f.method}</span>
                    <span class={[{ dim: !f.in_scope }]}>{f.host}{f.port === 80 || f.port === 443 ? '' : ':' + f.port}</span>
                    <span title={f.path}>{f.path}</span>
                    <span class={statusClass(f.status)} title={f.error ?? ''}>{f.status ?? (f.error ? 'ERR' : '...')}</span>
                    <span class="num">{size(f.resp_len)}</span>
                    <span class="dim">{f.mime ?? ''}</span>
                    <span class="num dim">{duration(f.duration_ms)}</span>
                    <span class="dim">{f.in_scope ? 'S ' : ''}{f.edited ? 'E ' : ''}{f.is_websocket ? 'W ' : ''}{f.source === 'proxy' ? '' : f.source === 'mcp' ? 'mcp' : f.source[0].toUpperCase()}</span>
                    <span title={f.comment}>{f.error && !f.comment ? f.error : f.comment}</span>
                  </div>
                {/if}
              {/snippet}
            </VirtualList>
            {#if count === 0 && !hist.loading}
              <div class="empty over">
                {#if filtering}No flows match these filters.{:else}No traffic yet. Launch the proxied browser from Settings, or point a client at {app.status?.proxy_addr ?? 'the proxy'}.{/if}
              </div>
            {/if}
          </div>
        </div>
      {/snippet}
      {#snippet b()}
        <FlowPair flowId={hist.selected} rev={hist.selectedRev} id="history-pair" dir={stacked ? 'column' : 'row'} />
      {/snippet}
    </Split>
  </div>
</div>

<style>
  .search { width: 280px; }
  .filters { height: 28px; }
  .filters input, .filters select { margin: 0 2px; height: 22px; width: calc(100% - 4px); font: 11px var(--mono); }
  .over { position: absolute; top: 0; left: 0; pointer-events: none; }
  .table .thead button[tabindex='-1'] { cursor: default; }
</style>
