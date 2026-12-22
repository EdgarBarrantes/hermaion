<script lang="ts">
  import { api } from '../lib/api';
  import type { Scope, ScopeRule } from '../lib/types';
  import { attempt, listen, toast } from '../state/app.svelte';

  let scope = $state<Scope>({ include: [], exclude: [] });
  let dirty = $state(false);
  let loaded = $state(false);

  async function load() {
    const s = await attempt(api.scope());
    if (s) {
      scope = s;
      dirty = false;
      loaded = true;
    }
  }
  async function save() {
    const s = await attempt(api.setScope($state.snapshot(scope)));
    if (s) {
      scope = s;
      dirty = false;
      toast('Scope saved');
    }
  }
  $effect(() => {
    load();
    return listen({ events: (b) => !dirty && b.some((e) => e.type === 'scope.changed') && load(), resync: () => !dirty && load() });
  });
  const blank = (): ScopeRule => ({ enabled: true, scheme: 'any', host: '', port: null, path_prefix: '' });
  const touch = () => (dirty = true);
</script>

<div class="col">
  <div class="bar">
    <h2>Scope</h2>
    <span class="grow"></span>
    {#if dirty}<button class="btn plain" onclick={load}>Discard</button>{/if}
    <button class="btn primary" disabled={!dirty || [...scope.include, ...scope.exclude].some((r) => !r.host.trim())} onclick={save}>Save scope</button>
  </div>
  <div class="body">
    <p class="hint">Scope is what you are allowed to test. It filters what you see, and tools driven over MCP refuse anything outside it.</p>
    <p class="hint">Host: a name, a glob (<code>*.lab.local</code>, or <code>*</code> for every host) or <code>/regex/</code>, always compared with the whole host. No port means every port. A path covers that folder and what is below it: <code>/app</code> covers <code>/app/x</code>, not <code>/application</code>. Excludes win, and also catch other spellings of the path, such as <code>//Admin</code> or <code>/%61dmin</code>.</p>
    {#each [['include', 'Include'], ['exclude', 'Exclude']] as const as [kind, label]}
      <section>
        <h3>{label}</h3>
        {#if loaded && !scope[kind].length}<p class="hint">{kind === 'include' ? 'Empty, so nothing is in scope.' : 'Nothing is excluded.'}</p>{/if}
        {#each scope[kind] as rule, i (rule)}
          <div class="rule">
            <input type="checkbox" aria-label="Rule enabled" bind:checked={rule.enabled} onchange={touch} />
            <select aria-label="Scheme" bind:value={rule.scheme} onchange={touch}><option value="any">any</option><option>http</option><option>https</option></select>
            <input class="grow mono" type="text" aria-label="Host" placeholder="*.lab.local or /regex/" bind:value={rule.host} oninput={touch} />
            <input class="port mono" type="number" min="1" max="65535" aria-label="Port" placeholder="port" bind:value={rule.port} oninput={() => { rule.port ||= null; touch(); }} />
            <input class="path mono" type="text" aria-label="Path prefix" placeholder="path prefix" bind:value={rule.path_prefix} oninput={touch} />
            <button class="btn plain" aria-label="Remove rule" onclick={() => { scope[kind].splice(i, 1); touch(); }}>Remove</button>
          </div>
        {/each}
        <button class="btn" onclick={() => { scope[kind].push(blank()); touch(); }}>Add {label.toLowerCase()} rule</button>
      </section>
    {/each}
  </div>
</div>

<style>
  .body { overflow: auto; padding: 8px; min-height: 0; }
  h3 { font-size: 13px; margin: 14px 0 6px; }
  .rule { display: flex; gap: 6px; align-items: center; margin-bottom: 4px; flex-wrap: wrap; }
  .rule .grow { min-width: 140px; }
  .port { width: 70px; }
  .path { width: 110px; }
</style>
