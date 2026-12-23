<script lang="ts">
  import { describe, isEmpty } from '../lib/scope';
  import { dismissForeign, sc, undoForeign } from '../state/scope.svelte';

  const WHO = { mcp: 'by an assistant over MCP', ui: 'in another Hermaion window', mixed: 'elsewhere, more than once', unknown: 'elsewhere' };
  /** The lists can be long: the first few are named, the rest counted. */
  const SHOWN = 8;
</script>

{#if sc.foreign}
  {const f = $derived(sc.foreign)}
  <div class="scope-banner" role="region" aria-label="Scope changed">
    <p role="status">
      <strong>The scope was changed {WHO[f.origin ?? 'unknown']}.</strong>
      {#if isEmpty(f)}It was changed back again: nothing differs now.{/if}
      {#each [['Added', f.added], ['Removed', f.removed]] as const as [label, list]}
        {#if list.length}
          <span class="part">{label}: {#each list.slice(0, SHOWN) as e, i}{i ? ', ' : ''}<code>{describe(e)}</code>{/each}{list.length > SHOWN ? ` and ${list.length - SHOWN} more` : ''}.</span>
        {/if}
      {/each}
    </p>
    {#if !isEmpty(f)}<button class="btn" onclick={undoForeign}>Undo</button>{/if}
    <button class="btn plain" onclick={dismissForeign}>Dismiss</button>
  </div>
{/if}

<style>
  .scope-banner { flex: none; display: flex; align-items: center; gap: 8px; padding: 5px 10px; background: var(--raise); border-bottom: 2px solid var(--held); max-height: 30%; overflow: auto; }
  p { flex: 1; margin: 0; min-width: 0; overflow-wrap: anywhere; }
  strong { color: var(--held); margin-right: 6px; }
  .part { margin-right: 8px; }
  code { font: 12px var(--mono); }
</style>
