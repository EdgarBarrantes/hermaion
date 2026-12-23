<script lang="ts">
  import { api } from '../lib/api';
  import { statusClass } from '../lib/format';
  import { buildTree, flatten, type Node } from '../lib/sitetree';
  import type { SitemapHost } from '../lib/types';
  import FlowPair from '../components/FlowPair.svelte';
  import ScopeEditor from '../components/ScopeEditor.svelte';
  import Split from '../components/Split.svelte';
  import VirtualList from '../components/VirtualList.svelte';
  import { app, attempt, go, listen, openMenu, toast } from '../state/app.svelte';
  import { hist, reload } from '../state/history.svelte';
  import { editScope } from '../state/scope.svelte';
  import { sendToIntruder } from '../state/intruder.svelte';
  import { sendToRepeater } from '../state/repeater.svelte';

  let hosts = $state.raw<SitemapHost[]>([]);
  let scopeOnly = $state(false);
  let open = $state.raw(new Set<string>());
  let selected = $state<string | null>(null);
  let stale = true;

  async function load() {
    stale = false;
    const res = await attempt(api.sitemap(scopeOnly));
    if (res) hosts = res.hosts;
  }
  // Refresh while visible, at most every two seconds, only when something changed.
  $effect(() => {
    if (app.screen !== 'target') return;
    if (stale) load();
    const timer = setInterval(() => stale && load(), 2000);
    return () => clearInterval(timer);
  });
  $effect(() => listen({ events: () => (stale = true), resync: () => (stale = true) }));

  const rows = $derived(flatten(buildTree(hosts), open));
  const node = $derived(rows.find((n) => n.key === selected) ?? null);

  function toggle(n: Node, want = !open.has(n.key)) {
    const next = new Set(open);
    want ? next.add(n.key) : next.delete(n.key);
    open = next;
  }
  function showInHistory(n: Node) {
    const host = n.host.host.includes(':') && !n.host.host.startsWith('[') ? `[${n.host.host}]` : n.host.host;
    const port = n.host.port === (n.host.scheme === 'https' ? 443 : 80) ? '' : `:${n.host.port}`;
    Object.assign(hist.query, { hide_source: '', hide_host: '', host: host + port, q: n.depth ? n.path : '', method: '', status: '', mime: '', source: '', scope_only: false, search_bodies: false });
    reload();
    go('history');
  }
  async function addRule(n: Node, kind: 'include' | 'exclude') {
    const rule = { enabled: true, scheme: n.host.scheme, host: n.host.host, port: n.host.port, path_prefix: n.depth ? n.path : '' };
    if (await editScope((scope) => scope[kind].push(rule))) {
      toast(`${n.host.host}${n.depth ? n.path : ''} ${kind === 'include' ? 'added to' : 'excluded from'} scope`);
      stale = true;
      load();
    }
  }
  function menu(e: MouseEvent, n: Node) {
    selected = n.key;
    openMenu(e, [
      { label: 'Show in history', run: () => showInHistory(n) },
      { label: 'Add to scope', run: () => addRule(n, 'include') },
      { label: 'Exclude from scope', run: () => addRule(n, 'exclude') },
      ...(n.flowId ? ['sep' as const, { label: 'Send last request to Repeater', run: () => sendToRepeater(n.flowId!) }, { label: 'Send last request to Intruder', run: () => sendToIntruder(n.flowId!) }] : []),
    ]);
  }
  function key(e: KeyboardEvent, n: Node) {
    const i = rows.findIndex((r) => r.key === n.key);
    const focus = (j: number) => {
      const next = rows[j];
      if (!next) return;
      selected = next.key;
      requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-node="${CSS.escape(next.key)}"]`)?.focus());
    };
    if (e.key === 'ArrowDown') focus(i + 1);
    else if (e.key === 'ArrowUp') focus(i - 1);
    else if (e.key === 'ArrowRight') toggle(n, true);
    else if (e.key === 'ArrowLeft') toggle(n, false);
    else if (e.key === 'Enter') showInHistory(n);
    else return;
    e.preventDefault();
  }
</script>

<Split id="target" initial={0.55}>
  {#snippet a()}
    <Split id="target-tree" dir="column" initial={0.55}>
      {#snippet a()}
        <div class="col">
          <div class="bar">
            <h2>Site map</h2>
            <label class="check"><input type="checkbox" bind:checked={scopeOnly} onchange={load} />In scope only</label>
            <span class="grow"></span>
            {#if node}
              <button class="btn" onclick={() => showInHistory(node)}>Show in history</button>
              <button class="btn" onclick={() => addRule(node, 'include')}>Add to scope</button>
            {/if}
          </div>
          <div class="fill">
            {#if !rows.length}<p class="empty">{scopeOnly ? 'Nothing in scope has been seen yet. Add an include rule.' : 'The map fills in as traffic passes through the proxy.'}</p>{/if}
            <VirtualList count={rows.length} label="Site map">
              {#snippet row(i)}
                {const n = $derived(rows[i])}
                <div class={['tr', { sel: selected === n.key }]} style="--cols: 1fr 90px 44px 56px" role="treeitem" aria-selected={selected === n.key} aria-expanded={n.children.size ? open.has(n.key) : undefined} tabindex="0" data-node={n.key}
                  onclick={() => (selected = n.key)} ondblclick={() => toggle(n)} onkeydown={(e) => key(e, n)} oncontextmenu={(e) => menu(e, n)}>
                  <span style:padding-left="{6 + n.depth * 16}px">
                    <button class="twist" tabindex="-1" aria-label={open.has(n.key) ? 'Collapse' : 'Expand'} disabled={!n.children.size} onclick={(e) => { e.stopPropagation(); toggle(n); }}>{n.children.size ? (open.has(n.key) ? '▾' : '▸') : ''}</button>
                    {#if n.depth === 0}
                      <span class={[{ dim: !n.host.in_scope }]}>{n.host.scheme}://{n.name}:{n.host.port}</span>
                      {#if n.host.in_scope}<span class="badge">in scope</span>{/if}
                    {:else}{n.name}{/if}
                  </span>
                  <span class="dim">{[...n.methods].join(' ')}</span>
                  <span class={statusClass(n.status)}>{n.status ?? ''}</span>
                  <span class="num dim">{n.count}</span>
                </div>
              {/snippet}
            </VirtualList>
          </div>
        </div>
      {/snippet}
      {#snippet b()}
        <FlowPair flowId={node?.flowId ?? null} id="target-pair" empty="Select a page to see its latest request and response." />
      {/snippet}
    </Split>
  {/snippet}
  {#snippet b()}<ScopeEditor />{/snippet}
</Split>

<style>
  .twist { all: unset; display: inline-block; width: 14px; cursor: pointer; color: var(--dim); }
  .badge { color: var(--out); border: 1px solid currentColor; border-radius: 3px; padding: 0 4px; margin-left: 6px; font-size: 10px; }
</style>
