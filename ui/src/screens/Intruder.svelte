<script lang="ts">
  import { duration, size, statusClass } from '../lib/format';
  import { clearMarkers, countLines, MARK, parsePositions, setsNeeded, SortedResults, usesOneSet, type ResultKey, type Transform } from '../lib/intruder';
  import type { AttackMode, Scheme } from '../lib/types';
  import { CHUNKS_MISSING, chunksMissing, defaultPort, fromEditable } from '../lib/http';
  import CodeEditor from '../components/CodeEditor.svelte';
  import FlowPair from '../components/FlowPair.svelte';
  import Split from '../components/Split.svelte';
  import VirtualList from '../components/VirtualList.svelte';
  import { app, ask, openMenu } from '../state/app.svelte';
  import { act, intr, limits, loadAttacks, numbers, plannedCount, removeAttack, results, select, setAt, setTargetHost, showPage, startAttack } from '../state/intruder.svelte';
  import { sendToRepeater } from '../state/repeater.svelte';

  loadAttacks();

  const MODES: Record<AttackMode, [string, string]> = {
    sniper: ['Sniper', 'One payload list, tried in each position in turn while the others keep their value.'],
    battering_ram: ['Battering ram', 'One payload list, the same value in every position at once.'],
    pitchfork: ['Pitchfork', 'One list per position, read in step: first with first, second with second.'],
    cluster_bomb: ['Cluster bomb', 'One list per position, every combination. Grows very fast.'],
  };
  const TRANSFORMS: [Transform, string][] = [['url', 'URL encode'], ['base64', 'Base64'], ['upper', 'Uppercase'], ['lower', 'Lowercase']];

  let editor: CodeEditor | undefined = $state();
  let setIndex = $state(0);
  let range = $state({ from: 1, to: 100, step: 1, pad: 0 });
  let picked = $state<number | null>(null);

  const found = $derived(parsePositions(intr.template.text));
  const unframed = $derived(/transfer-encoding/i.test(intr.template.text) && chunksMissing(fromEditable({ text: clearMarkers(intr.template.text) })));
  const sets = $derived(setsNeeded(intr.mode, found.positions.length));
  const current = $derived(Math.max(0, Math.min(setIndex, sets - 1)));
  const planned = $derived(plannedCount());
  const set = $derived(intr.sets[current] ?? { text: '', transforms: [] });
  const lines = $derived(countLines(set.text));

  function edited(text: string) {
    intr.template.text = text;
  }
  function addMarker() {
    if (!editor) return;
    const { from, to } = editor.selection();
    editor.replace(from, to, MARK + intr.template.text.slice(from, to) + MARK);
  }
  function clearMarks() {
    if (!editor) return;
    const { from, to } = editor.selection();
    const all = from === to;
    editor.replace(all ? 0 : from, all ? intr.template.text.length : to, clearMarkers(all ? intr.template.text : intr.template.text.slice(from, to)));
  }
  function write(text: string) {
    setAt(current).text = text;
  }
  async function loadFile(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (file) write((await file.text()).replace(/\r\n/g, '\n'));
    input.value = '';
  }
  function toggle(t: Transform) {
    const s = setAt(current);
    s.transforms = s.transforms.includes(t) ? s.transforms.filter((x) => x !== t) : [...s.transforms, t];
  }

  // Results
  type Key = ResultKey;
  const HEAD: [Key, string][] = [['n', 'n'], ['payloads', 'Payloads'], ['status', 'Status'], ['resp_len', 'Length'], ['duration_ms', 'Time']];
  let sortKey = $state<Key>('n');
  let dir = $state<1 | -1>(1);
  const order = new SortedResults();
  const table = $derived.by(() => {
    intr.resultsVersion;
    return order.update(results, sortKey, dir, intr.epoch);
  });
  const sorted = $derived(table.rows);
  const usual = $derived(table.usual);
  function sortBy(k: Key) {
    dir = sortKey === k ? (-dir as 1 | -1) : k === 'n' || k === 'payloads' ? 1 : -1;
    sortKey = k;
  }
  const attack = $derived(intr.attacks.find((a) => a.id === intr.current) ?? null);
  const flowId = $derived((intr.resultsVersion, results.find((r) => r.n === picked)?.flow_id ?? null));
  let list: VirtualList | undefined = $state();

  function pick(id: number) {
    picked = null;
    select(id);
  }
  function move(e: KeyboardEvent) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    e.preventDefault();
    const at = sorted.findIndex((r) => r.n === picked);
    const next = Math.max(0, Math.min(sorted.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1)));
    picked = sorted[next]?.n ?? null;
    list?.scrollToIndex(next);
  }
  async function start() {
    if (planned > 10000 && (await ask(`This attack sends ${planned.toLocaleString()} requests. Type "start" to go ahead.`))?.trim() !== 'start') return;
    picked = null;
    startAttack();
  }
  function key(e: KeyboardEvent) {
    if (app.screen !== 'intruder' || app.palette || app.help || app.ask) return;
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && !e.defaultPrevented) {
      e.preventDefault();
      start();
    }
  }
</script>

<svelte:window onkeydown={key} />

<Split id="intruder" initial={0.5}>
  {#snippet a()}
    <div class="col">
      <div class="bar">
        <select aria-label="Scheme" value={intr.target.scheme} onchange={(e) => { const s = e.currentTarget.value as Scheme; if (intr.target.port === defaultPort(intr.target.scheme)) intr.target.port = defaultPort(s); intr.target.scheme = s; }}><option>http</option><option>https</option></select>
        <input class="host mono" type="text" aria-label="Target host" value={intr.target.host} onchange={(e) => setTargetHost(e.currentTarget.value.trim())} />
        <input class="port mono" type="number" aria-label="Target port" bind:value={intr.target.port} />
        <span class="grow"></span>
        <span class="mono" data-testid="planned">{planned.toLocaleString()} requests</span>
        <button class="btn primary" disabled={!planned || found.unmatched || !intr.target.host} onclick={start}>Start attack <kbd>Ctrl Enter</kbd></button>
      </div>
      <div class="fill">
        <Split id="intruder-config" dir="column" initial={0.5}>
          {#snippet a()}
            <div class="col">
              <div class="bar">
                <h2 class="out-title">Template</h2>
                <button class="btn" onclick={addMarker} title="Wrap the selected text in § markers">Mark selection §</button>
                <button class="btn" onclick={clearMarks} title="Remove markers from the selection, or all of them">Clear markers</button>
                <span class="grow"></span>
                <span class={found.unmatched ? 'error' : 'dim'}>{found.unmatched ? 'A § has no partner' : `${found.positions.length} position${found.positions.length === 1 ? '' : 's'}`}</span>
              </div>
              {#if unframed}<div class="bar hint" role="status">{CHUNKS_MISSING}</div>{/if}
              <div class="fill">
                {#key intr.rev}
                  <CodeEditor bind:this={editor} value={intr.template.text} marks onchange={edited} onsubmit={start} label="Attack template" />
                {/key}
              </div>
            </div>
          {/snippet}
          {#snippet b()}
            <div class="config">
              <div class="row">
                <label>Mode
                  <select bind:value={intr.mode}>{#each Object.entries(MODES) as [id, [label]]}<option value={id}>{label}</option>{/each}</select>
                </label>
                <label>Concurrency <input class="small" type="number" min="1" max="50" bind:value={intr.concurrency} title="Requests in flight at once, 1 to 50" /></label>
                <label>Delay ms <input class="small" type="number" min="0" bind:value={intr.delay} title="Pause between requests, to go easy on the target" /></label>
                <label class="check" title="A payload changes the body size, so Content-Length must change with it."><input type="checkbox" bind:checked={intr.updateLength} />Update Content-Length</label>
              </div>
              <p class="hint">{MODES[intr.mode][1]}</p>
              <div class="row">
                {#if usesOneSet(intr.mode)}
                  <strong>Payloads</strong>
                {:else}
                  <div class="seg" role="tablist">
                    {#each { length: sets } as _, i}
                      <button role="tab" aria-selected={current === i} class={[{ on: current === i }]} onclick={() => (setIndex = i)}>Set {i + 1} ({found.positions[i]?.value || 'empty'})</button>
                    {/each}
                  </div>
                {/if}
                <span class="dim">{lines.toLocaleString()} lines</span>
                <span class="grow"></span>
                <label class="btn">Load file<input type="file" class="hidden" onchange={loadFile} /></label>
              </div>
              <textarea aria-label="Payloads, one per line" placeholder="One payload per line" value={set.text} oninput={(e) => write(e.currentTarget.value)} spellcheck="false"></textarea>
              <div class="row">
                <span>Numbers</span>
                <input class="small" type="number" aria-label="From" bind:value={range.from} />
                <span>to</span>
                <input class="small" type="number" aria-label="To" bind:value={range.to} />
                <label>step <input class="small" type="number" min="1" bind:value={range.step} /></label>
                <label>pad to <input class="small" type="number" min="0" bind:value={range.pad} /></label>
                <button class="btn" onclick={() => write(numbers(range.from, range.to, range.step, range.pad).join('\n'))}>Fill list</button>
              </div>
              <div class="row">
                <span>Before sending</span>
                {#each TRANSFORMS as [t, label]}
                  <label class="check"><input type="checkbox" checked={set.transforms.includes(t)} onchange={() => toggle(t)} />{label}</label>
                {/each}
              </div>
            </div>
          {/snippet}
        </Split>
      </div>
    </div>
  {/snippet}
  {#snippet b()}
    <Split id="intruder-results" dir="column" initial={0.55}>
      {#snippet a()}
        <div class="col">
          <div class="bar">
            <h2 class="in-title">Results</h2>
            {#if intr.attacks.length}
              <select aria-label="Attack" value={intr.current} onchange={(e) => pick(Number(e.currentTarget.value))}>
                {#each intr.attacks as a (a.id)}<option value={a.id}>{a.id}. {a.name}</option>{/each}
              </select>
            {/if}
            {#if attack}
              <progress max={attack.total} value={attack.sent}></progress>
              <span class="mono">{attack.sent}/{attack.total} {attack.state}</span>
              <span class="grow"></span>
              {#if attack.state === 'running'}<button class="btn" onclick={() => act('pause')}>Pause</button>{/if}
              {#if attack.state === 'paused'}<button class="btn" onclick={() => act('resume')}>Resume</button>{/if}
              {#if attack.state === 'running' || attack.state === 'paused'}<button class="btn" onclick={() => act('stop')}>Stop</button>{/if}
              <button class="btn" onclick={() => removeAttack(attack.id)}>Delete</button>
            {/if}
          </div>
          {#if attack && attack.sent > limits.page}
            <div class="bar">
              <span class="dim">Results {(intr.page * limits.page + 1).toLocaleString()} to {Math.min(attack.sent, (intr.page + 1) * limits.page).toLocaleString()}. Sorting covers these.</span>
              <button class="btn" disabled={!intr.page} onclick={() => { picked = null; showPage(intr.page - 1); }}>Previous</button>
              <button class="btn" disabled={(intr.page + 1) * limits.page >= attack.sent} onclick={() => { picked = null; showPage(intr.page + 1); }}>Next</button>
            </div>
          {/if}
          <div class="table col" style="--cols: 54px minmax(120px, 1fr) 58px 80px 70px">
            <div class="thead">
              {#each HEAD as [k, label]}
                <button class={[{ on: sortKey === k }]} onclick={() => sortBy(k)}>{label}{sortKey === k ? (dir === 1 ? ' ▲' : ' ▼') : ''}</button>
              {/each}
            </div>
            <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
            <div class="fill" role="grid" aria-label="Attack results" tabindex="0" onkeydown={move}>
              {#if !sorted.length}<p class="empty">{attack ? 'Waiting for the first response.' : 'No attacks yet. Mark positions, add payloads, then start. Sort by status or length to spot the odd one out.'}</p>{/if}
              <VirtualList bind:this={list} count={sorted.length} version={intr.resultsVersion} label="Results">
                {#snippet row(i)}
                  {const r = $derived(sorted[i])}
                  {#if r}
                    <!-- svelte-ignore a11y_click_events_have_key_events -->
                    <div class={['tr', { sel: picked === r.n }]} role="row" tabindex="-1" onclick={() => (picked = r.n)} oncontextmenu={(e) => { picked = r.n; openMenu(e, [{ label: 'Send to Repeater', run: () => sendToRepeater(r.flow_id) }]); }}>
                      <span class="num dim">{r.n}</span>
                      <span>{r.payloads.join('  |  ')}</span>
                      <span class={[statusClass(r.status), { odd: r.status !== usual.status }]}>{r.status ?? 'ERR'}</span>
                      <span class={['num', { odd: r.resp_len !== usual.len }]} title={r.error ?? ''}>{r.error ?? size(r.resp_len)}</span>
                      <span class="num dim">{duration(r.duration_ms)}</span>
                    </div>
                  {/if}
                {/snippet}
              </VirtualList>
            </div>
          </div>
        </div>
      {/snippet}
      {#snippet b()}<FlowPair {flowId} id="intruder-pair" empty="Select a result to see what was sent and what came back." />{/snippet}
    </Split>
  {/snippet}
</Split>

<style>
  .host { width: 180px; }
  .port { width: 70px; }
  .small { width: 68px; }
  .config { position: absolute; inset: 0; display: flex; flex-direction: column; gap: 6px; padding: 8px; overflow: auto; }
  .row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .row label { display: inline-flex; gap: 5px; align-items: center; }
  textarea { flex: 1; min-height: 60px; white-space: pre; }
  .hidden { position: absolute; width: 1px; height: 1px; opacity: 0; }
  .btn:focus-within { outline: 2px solid var(--focus); }
  progress { width: 90px; accent-color: var(--in); }
  .table { flex: 1; min-height: 0; }
  .odd { font-weight: 800; text-decoration: underline; }
</style>
