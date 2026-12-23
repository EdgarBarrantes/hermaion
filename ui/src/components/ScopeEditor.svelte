<script lang="ts">
  import { describe } from '../lib/scope';
  import type { ScopeRule } from '../lib/types';
  import { dirty, discardScope, loadScope, saveScope, sc } from '../state/scope.svelte';

  const changed = $derived(dirty());
  const scope = $derived(sc.draft);
  const loaded = $derived(sc.server !== null);
  loadScope();

  const blank = (): ScopeRule => ({ enabled: true, scheme: 'any', host: '', port: null, path_prefix: '' });
</script>

<div class="col">
  <div class="bar">
    <h2>Scope</h2>
    <span class="grow"></span>
    {#if changed}<button class="btn plain" onclick={discardScope}>Discard</button>{/if}
    <button class="btn primary" disabled={!loaded || !changed || [...scope.include, ...scope.exclude].some((r) => !r.host.trim())} onclick={saveScope}>Save scope</button>
  </div>
  {#if sc.merged}
    <div class="bar merged" role="status">
      <span>The scope was changed while you were editing. Your unsaved edits are kept on top of it: Save writes what is shown, Discard drops your edits. Came in:
        {#each sc.merged.added as e}<span class="mono"> added {describe(e)};</span>{/each}
        {#each sc.merged.removed as e}<span class="mono"> removed {describe(e)};</span>{/each}
      </span>
    </div>
  {/if}
  <div class="body">
    <p class="hint">Scope is what you are allowed to test. It filters what you see, and tools driven over MCP refuse anything outside it.</p>
    <p class="hint">Host: a name, a glob (<code>*.lab.local</code>, or <code>*</code> for every host) or <code>/regex/</code>, always compared with the whole host. No port means every port. A path covers that folder and what is below it: <code>/app</code> covers <code>/app/x</code>, not <code>/application</code>. Excludes win, and also catch other spellings of the path, such as <code>//Admin</code> or <code>/%61dmin</code>.</p>
    {#each [['include', 'Include'], ['exclude', 'Exclude']] as const as [kind, label]}
      <section>
        <h3>{label}</h3>
        {#if loaded && !scope[kind].length}<p class="hint">{kind === 'include' ? 'Empty, so nothing is in scope.' : 'Nothing is excluded.'}</p>{/if}
        {#each scope[kind] as rule, i (rule)}
          <div class="rule">
            <input type="checkbox" aria-label="Rule enabled" bind:checked={rule.enabled} />
            <select aria-label="Scheme" bind:value={rule.scheme}><option value="any">any</option><option>http</option><option>https</option></select>
            <input class="grow mono" type="text" aria-label="Host" placeholder="*.lab.local or /regex/" bind:value={rule.host} />
            <input class="port mono" type="number" min="1" max="65535" aria-label="Port" placeholder="port" bind:value={rule.port} oninput={() => (rule.port ||= null)} />
            <input class="path mono" type="text" aria-label="Path prefix" placeholder="path prefix" bind:value={rule.path_prefix} />
            <button class="btn plain" aria-label="Remove rule" onclick={() => scope[kind].splice(i, 1)}>Remove</button>
          </div>
        {/each}
        <button class="btn" disabled={!loaded} onclick={() => scope[kind].push(blank())}>Add {label.toLowerCase()} rule</button>
      </section>
    {/each}
  </div>
</div>

<style>
  .body { overflow: auto; padding: 8px; min-height: 0; }
  .merged { border-left: 3px solid var(--warn); font-size: 12px; }
  h3 { font-size: 13px; margin: 14px 0 6px; }
  .rule { display: flex; gap: 6px; align-items: center; margin-bottom: 4px; flex-wrap: wrap; }
  .rule .grow { min-width: 140px; }
  .port { width: 70px; }
  .path { width: 110px; }
</style>
