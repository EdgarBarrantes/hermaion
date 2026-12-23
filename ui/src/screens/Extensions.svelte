<script lang="ts">
  import { api } from '../lib/api';
  import type { Extension } from '../lib/types';
  import { app, attempt, copy, go } from '../state/app.svelte';
  import { extensions as x, loadExtensions, nameFor, request, turn } from '../state/extensions.svelte';
  import { hist } from '../state/history.svelte';

  $effect(() => {
    if (app.screen === 'extensions') void loadExtensions();
  });

  let idea = $state('');
  let language = $state<'javascript' | 'python'>('javascript');
  let made = $state('');
  let ideaBox = $state<HTMLTextAreaElement>();

  function ready() {
    if (idea.trim()) return true;
    ideaBox?.focus();
    return false;
  }
  async function create() {
    const name = nameFor(idea, x.list.map((e) => e.name));
    const res = await attempt(api.newExtension({ name, language, idea }));
    if (!res) return;
    made = res.file;
    void loadExtensions();
  }

  const STATE = { off: 'Off', starting: 'Starting', on: 'Running', failed: 'Failed' };
  const DOES = { flow: 'sees your traffic', request: 'changes requests', response: 'changes responses' };
  const does = (e: Extension) => [...e.hooks.map((h) => DOES[h]), ...(e.tools.length ? [`gives assistants: ${e.tools.map((t) => t.name).join(', ')}`] : [])].join(' · ');
  const time = (ts: number) => new Date(ts).toLocaleTimeString([], { hour12: false });
  function show(id: number) {
    hist.selected = id;
    go('history');
  }
  /** Keeps the newest line in view, unless the user scrolled up to read. */
  const follow = (lines: number) => (el: HTMLElement) => {
    if (lines && el.dataset.up !== '1') el.scrollTop = el.scrollHeight;
  };
</script>

<div class="page">
  <section class="mine">
    <h2>Your extensions</h2>
    {#each x.list as e (e.name)}
      <article class={e.state} aria-label={e.name}>
        <header>
          <label class="check"><input type="checkbox" role="switch" checked={e.enabled} onchange={(ev) => turn(e.name, ev.currentTarget.checked)} /><b>{e.name}</b></label>
          <span class="state" role="status">{STATE[e.state]}</span>
          <span class="grow"></span>
          <button class="btn plain" title={e.file} onclick={() => copy(e.file, 'the path of the file')}>Copy path</button>
        </header>
        {#if e.description}<p>{e.description}</p>{/if}
        {#if does(e)}<p class="dim">{does(e)}</p>{/if}
        {#if e.error}<p class="error" role="alert">{e.error}</p>{/if}
        {#if e.log.length && e.enabled}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <div class="log mono" role="log" aria-label="Log of {e.name}" tabindex="0" onscroll={(ev) => { const el = ev.currentTarget; el.dataset.up = el.scrollHeight - el.scrollTop - el.clientHeight > 8 ? '1' : '0'; }} {@attach follow(e.log.length && e.log[e.log.length - 1].ts)}>
            {#each e.log as l}
              <div class="is-{l.kind}"><time>{time(l.ts)}</time><span>{l.text}</span>{#if l.flow_id}<button onclick={() => show(l.flow_id!)}>flow {l.flow_id}</button>{/if}</div>
            {/each}
          </div>
        {/if}
      </article>
    {:else}
      {#if x.known}<p class="dim">None yet. Describe one on the right, or put a file in the folder.</p>{/if}
    {/each}
    {#if x.dir}<p class="dim folder">They live in <code>{x.dir}</code> <button class="btn plain" onclick={() => copy(x.dir, 'the folder')}>Copy</button></p>{/if}
  </section>

  <section class="make">
    <h2>Make one</h2>
    <label for="idea">What should it do?</label>
    <textarea id="idea" rows="3" bind:this={ideaBox} bind:value={idea} placeholder="Mark every page that shows an email address"></textarea>
    <ol>
      <li>
        <button class="btn primary" onclick={() => ready() && copy(request(idea, x.dir), 'the request. Paste it to your AI assistant')}>Copy request for your AI assistant</button>
        <p>Paste it into Claude Code, Codex, Pi or another assistant that can work with files on this computer.</p>
      </li>
      <li><p>It writes the file and tries it out. The extension then shows up on the left.</p></li>
      <li><p>Turn it on. From then on it reloads each time the file is saved.</p></li>
    </ol>
    <h3>Or write it yourself</h3>
    <p>An extension is one file with one function in it. Start from a commented example:</p>
    <div class="row">
      <select aria-label="Language" bind:value={language}><option value="javascript">JavaScript</option><option value="python">Python</option></select>
      <button class="btn" onclick={create}>Create the file</button>
    </div>
    {#if made}<p role="status">Made <code>{made}</code>. Open it in your editor, and turn it on when you like: it says what it sees.</p>{/if}
    <p class="dim">All you can use is explained in <code>GUIDE.md</code>, in the same folder.</p>

    <aside aria-label="Warning">
      <svg viewBox="0 0 48 24" width="56" height="28" aria-hidden="true"><path d="M2 12C10 2 38 2 46 12 38 22 10 22 2 12Z" /><circle cx="24" cy="12" r="6.5" /><circle class="pupil" cx="24" cy="12" r="2.5" /></svg>
      <p class="stare">When you send an agent to stare into the wrong site, the site stares back.</p>
      <p>An extension runs as you, with no sandbox, and reads whatever a site sends it. Stay in the lab, or on sites you are allowed to test.</p>
    </aside>
  </section>
</div>

<style>
  .page { height: 100%; overflow: auto; padding: 14px 24px 32px; display: grid; grid-template-columns: minmax(0, 3fr) minmax(300px, 2fr); gap: 8px 40px; align-content: start; max-width: 1240px; }
  h2 { font-size: 15px; margin: 6px 0 10px; }
  h3 { font-size: 13px; margin: 18px 0 6px; }
  p { margin: 0 0 6px; max-width: 66ch; line-height: 1.45; }
  code { font: 12px var(--mono); overflow-wrap: anywhere; }
  article { border-top: 1px solid var(--line); padding: 9px 0 10px; }
  article header { display: flex; align-items: center; gap: 12px; min-height: 24px; }
  article > p { margin-left: 20px; }
  article b { font-size: 14px; }
  .state { color: var(--dim); font-size: 12px; }
  .on .state { color: var(--ok); }
  .starting .state { color: var(--warn); }
  .failed .state { color: var(--bad); }
  .error { white-space: pre-wrap; overflow-wrap: anywhere; }
  .log { margin: 6px 0 0 20px; max-height: 190px; overflow: auto; background: var(--panel); border: 1px solid var(--line); border-radius: 4px; padding: 4px 8px; }
  .log div { display: flex; gap: 10px; align-items: baseline; }
  .log span { white-space: pre-wrap; overflow-wrap: anywhere; min-width: 0; }
  .log time, .is-note span { color: var(--dim); }
  .log time { flex: none; }
  .is-flag span { color: var(--out); }
  .is-error span { color: var(--bad); }
  .log button { background: none; border: 0; padding: 0; color: var(--focus); cursor: pointer; white-space: nowrap; }
  .folder { border-top: 1px solid var(--line); padding-top: 10px; }
  .make label { display: block; margin-bottom: 4px; }
  textarea { width: 100%; font: 13px/1.4 var(--ui); }
  ol { margin: 10px 0 0; padding-left: 20px; }
  li::marker { color: var(--out); font-weight: 800; }
  li p { margin-top: 4px; }
  .row { display: flex; gap: 8px; margin: 8px 0; }
  aside { margin-top: 24px; padding: 14px 16px 10px; border: 1px solid var(--held); border-radius: 6px; }
  aside svg { fill: none; stroke: var(--held); stroke-width: 1.5; display: block; margin-bottom: 8px; }
  aside .pupil { fill: var(--held); }
  .stare { font-size: 16px; font-weight: 800; line-height: 1.3; }
  @media (max-width: 900px) { .page { grid-template-columns: minmax(0, 1fr); } }
</style>
