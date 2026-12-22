<script lang="ts">
  import { decodeText, isBinary, utf8 } from '../lib/bytes';
  import { hexEncode, STEPS } from '../lib/codec';
  import { diffLines, diffWords, type DiffOp } from '../lib/diff';
  import Split from '../components/Split.svelte';
  import { copy } from '../state/app.svelte';

  let input = $state('');
  let chain = $state<{ key: number; id: string }[]>([]);
  let outputs = $state.raw<{ text: string; bytes: number; error: string; binary: boolean }[]>([]);
  let nextKey = 0;

  let run = 0;
  $effect(() => {
    const steps = chain.map((c) => STEPS.find((s) => s.id === c.id)!);
    const source = input;
    const mine = ++run;
    const timer = setTimeout(async () => {
      let data = utf8(source);
      const out: typeof outputs = [];
      for (const step of steps) {
        try {
          data = await step.run(data);
          const binary = isBinary(data);
          const shown = data.subarray(0, 200_000);
          out.push({ text: binary ? hexEncode(shown).replace(/(..)/g, '$1 ') : decodeText(shown).text, bytes: data.length, error: '', binary });
        } catch (e) {
          // A broken step stops the chain; later steps would decode garbage.
          out.push({ text: '', bytes: 0, binary: false, error: e instanceof Error && e.message ? e.message : `${step.label} could not read this input.` });
          break;
        }
      }
      if (mine === run) outputs = out;
    }, 120);
    return () => clearTimeout(timer);
  });

  let left = $state('');
  let right = $state('');
  let by = $state<'lines' | 'words'>('lines');
  let diff = $state.raw<DiffOp[]>([]);
  $effect(() => {
    const [a, b, mode] = [left, right, by];
    const timer = setTimeout(() => (diff = a || b ? (mode === 'lines' ? diffLines(a, b) : diffWords(a, b)) : []), 200);
    return () => clearTimeout(timer);
  });
  const changes = $derived(diff.filter((d) => d.type !== 'same').length);
</script>

<Split id="decoder" initial={0.55}>
  {#snippet a()}
    <div class="col">
      <div class="bar"><h2>Decoder</h2><p class="hint">Each step reads the result of the one above. Everything runs in this page.</p></div>
      <div class="scroll">
        <textarea rows="5" aria-label="Input" placeholder="Paste a token, a parameter or a blob" bind:value={input} spellcheck="false"></textarea>
        {#each chain as c, i (c.key)}
          <div class="step">
            <div class="row">
              <select aria-label="Step {i + 1}" bind:value={c.id}>{#each STEPS as s}<option value={s.id}>{s.label}</option>{/each}</select>
              <span class="dim mono">{outputs[i] && !outputs[i].error ? `${outputs[i].bytes} bytes${outputs[i].binary ? ', binary shown as hex' : ''}` : ''}</span>
              <span class="grow"></span>
              <button class="btn plain" disabled={!outputs[i]?.text} onclick={() => copy(outputs[i].text, 'the result')}>Copy</button>
              <button class="btn plain" onclick={() => chain.splice(i, 1)}>Remove</button>
            </div>
            {#if outputs[i]?.error}<p class="error">{outputs[i].error}</p>
            {:else}<textarea rows={c.id === 'jwt' ? 14 : 4} readonly aria-label="Result of step {i + 1}" value={outputs[i]?.text ?? ''}></textarea>{/if}
          </div>
        {/each}
        <div class="row add">
          <span class="dim">Add a step</span>
          {#each STEPS as s}<button class="btn" onclick={() => chain.push({ key: ++nextKey, id: s.id })}>{s.label}</button>{/each}
        </div>
      </div>
    </div>
  {/snippet}
  {#snippet b()}
    <div class="col">
      <div class="bar">
        <h2>Comparer</h2>
        <div class="seg">
          <button class={[{ on: by === 'lines' }]} onclick={() => (by = 'lines')}>By line</button>
          <button class={[{ on: by === 'words' }]} onclick={() => (by = 'words')}>By word</button>
        </div>
        <span class="grow"></span>
        <span class="dim">{left || right ? (changes ? `${changes} differences` : 'Identical') : ''}</span>
      </div>
      <div class="pair">
        <textarea aria-label="First text" placeholder="First text, for example a response you expected" bind:value={left} spellcheck="false"></textarea>
        <textarea aria-label="Second text" placeholder="Second text" bind:value={right} spellcheck="false"></textarea>
      </div>
      <div class={['diff mono', { words: by === 'words' }]}>
        {#each diff.slice(0, 5000) as d, i (i)}
          {#if by === 'lines'}<div class={d.type}>{d.type === 'add' ? '+ ' : d.type === 'del' ? '- ' : '  '}{d.text}</div>
          {:else}<span class={d.type}>{d.text}</span>{/if}
        {/each}
        {#if diff.length > 5000}<p class="hint">Showing the first 5,000 parts.</p>{/if}
        {#if !diff.length}<p class="hint">Removed text is marked in rose and struck through, added text in green.</p>{/if}
      </div>
    </div>
  {/snippet}
</Split>

<style>
  .scroll { overflow: auto; padding: 8px; display: flex; flex-direction: column; gap: 10px; min-height: 0; }
  .scroll textarea { width: 100%; flex: none; }
  .row { display: flex; gap: 8px; align-items: center; margin-bottom: 4px; }
  .add { flex-wrap: wrap; gap: 4px; }
  .step p { margin: 0; }
  .pair { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; padding: 6px; height: 34%; flex: none; }
  .diff { flex: 1; overflow: auto; padding: 6px 8px; border-top: 1px solid var(--line); white-space: pre-wrap; word-break: break-all; }
  .diff .add { background: var(--hl-green); }
  .diff .del { background: var(--hl-red); text-decoration: line-through; }
</style>
