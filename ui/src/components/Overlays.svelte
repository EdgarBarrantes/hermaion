<script lang="ts">
  import { app, go, SCREENS, toggleIntercept, toggleTheme, attempt } from '../state/app.svelte';
  import { api } from '../lib/api';
  import { toggleGuide } from '../state/steps.svelte';
  import { newTab } from '../state/repeater.svelte';
  import { forwardEverything } from '../state/held.svelte';

  /** `words`: what else somebody may type to find it. */
  type Command = { label: string; key?: string; words?: string; run: () => void };
  const WORDS: Partial<Record<(typeof SCREENS)[number]['id'], string>> = {
    start: 'help begin tutorial first steps lab course learn owasp',
    decoder: 'encode decode url base64 hex html jwt hash gzip compare diff',
    settings: 'certificate ca mcp match replace rules upstream timeouts theme',
    target: 'scope site map',
    history: 'requests flows traffic',
    extensions: 'plugin add-on script agent make own tool',
  };
  const commands: Command[] = [
    ...SCREENS.map((s, i) => ({ label: `Go to ${s.label}`, key: `Alt ${i}`, words: WORDS[s.id], run: () => go(s.id) })),
    { label: 'Turn intercept on or off', key: 'Alt I', run: toggleIntercept },
    { label: 'Forward all held messages', run: forwardEverything },
    { label: 'New Repeater tab', run: () => { go('repeater'); newTab(); } },
    { label: 'Launch proxied browser', run: () => attempt(api.launchBrowser()) },
    { label: 'Switch theme', words: 'light dark mode colour color', run: toggleTheme },
    { label: 'Show or hide the guide', words: 'help explain', run: toggleGuide },
    { label: 'Show keyboard shortcuts', key: '?', run: () => (app.help = true) },
  ];

  const SHORTCUTS: [string, [string, string][]][] = [
    ['Anywhere', [['Ctrl K', 'Command palette'], ['Alt 0 to 8', 'Switch screen (plain 0 to 8 outside fields, except in History)'], ['Alt I', 'Intercept on or off'], ['?', 'This sheet'], ['Esc', 'Close a menu or dialog']]],
    ['History', [['↑ ↓ or j k', 'Move'], ['/', 'Search'], ['r / i', 'Send to Repeater / Intruder'], ['c', 'Comment'], ['1 to 6, 0', 'Highlight, remove highlight'], ['u', 'Copy URL'], ['Del', 'Delete'], ['Enter', 'Actions menu'], ['Ctrl or Shift click', 'Mark several']]],
    ['Intercept', [['Ctrl Enter', 'Forward'], ['Alt D', 'Drop']]],
    ['Repeater', [['Ctrl Enter', 'Send'], ['Alt ← →', 'Previous or next send'], ['Alt N / Alt W', 'New tab / close tab']]],
    ['Editors', [['Ctrl F', 'Find in message'], ['Esc then Tab', 'Leave the editor']]],
  ];

  let filter = $state('');
  let index = $state(0);
  const matches = $derived(commands.filter((c) => filter.toLowerCase().split(' ').every((w) => `${c.label} ${c.words ?? ''}`.toLowerCase().includes(w))));
  let answer = $state('');

  $effect(() => {
    if (app.palette) {
      filter = '';
      index = 0;
    }
  });
  $effect(() => {
    if (app.ask) answer = app.ask.value;
  });

  function run(c: Command | undefined) {
    app.palette = false;
    c?.run();
  }
  function paletteKey(e: KeyboardEvent) {
    if (e.key === 'ArrowDown') index = Math.min(matches.length - 1, index + 1);
    else if (e.key === 'ArrowUp') index = Math.max(0, index - 1);
    else if (e.key === 'Enter') run(matches[index]);
    else return;
    e.preventDefault();
  }
  const focus = (el: HTMLElement) => {
    const before = document.activeElement as HTMLElement | null;
    el.focus();
    if (el instanceof HTMLInputElement) el.select();
    return () => before?.isConnected && before.focus();
  };
  function menuKey(e: KeyboardEvent) {
    const items = [...(e.currentTarget as HTMLElement).querySelectorAll('button')];
    const at = items.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === 'ArrowDown') items[(at + 1) % items.length]?.focus();
    else if (e.key === 'ArrowUp') items[(at - 1 + items.length) % items.length]?.focus();
    else return;
    e.preventDefault();
  }
  const place = (el: HTMLElement) => {
    const m = app.menu;
    if (!m) return;
    el.style.left = Math.max(4, Math.min(m.x, innerWidth - el.offsetWidth - 4)) + 'px';
    el.style.top = Math.max(4, Math.min(m.y, innerHeight - el.offsetHeight - 4)) + 'px';
    el.querySelector('button')?.focus();
  };
</script>

{#if app.menu}
  <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
  <div class="shade clear" onclick={() => (app.menu = null)} oncontextmenu={(e) => { e.preventDefault(); app.menu = null; }}></div>
  {#key app.menu}
    <div class="menu" role="menu" tabindex="-1" {@attach place} onkeydown={menuKey}>
      {#each app.menu.items as item}
        {#if item === 'sep'}<hr />
        {:else}<button role="menuitem" onclick={() => { app.menu = null; item.run(); }}><span>{item.label}</span>{#if item.key}<kbd>{item.key}</kbd>{/if}</button>{/if}
      {/each}
    </div>
  {/key}
{/if}

{#if app.palette}
  <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
  <div class="shade" onclick={(e) => e.target === e.currentTarget && (app.palette = false)}>
    <div class="box" role="dialog" aria-label="Command palette">
      <input type="text" placeholder="Type a command" aria-label="Command" {@attach focus} bind:value={filter} oninput={() => (index = 0)} onkeydown={paletteKey} />
      <div class="list" role="listbox">
        {#each matches as c, i (c.label)}
          <button role="option" aria-selected={i === index} class={[{ on: i === index }]} onclick={() => run(c)} onmousemove={() => (index = i)}><span>{c.label}</span>{#if c.key}<kbd>{c.key}</kbd>{/if}</button>
        {:else}<p class="empty">No command matches.</p>{/each}
      </div>
    </div>
  </div>
{/if}

{#if app.help}
  <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
  <div class="shade" onclick={(e) => e.target === e.currentTarget && (app.help = false)}>
    <div class="box sheet" role="dialog" aria-label="Keyboard shortcuts" tabindex="-1" {@attach focus}>
      {#each SHORTCUTS as [title, rows]}
        <section>
          <h3>{title}</h3>
          <dl>{#each rows as [k, what]}<dt><kbd>{k}</kbd></dt><dd>{what}</dd>{/each}</dl>
        </section>
      {/each}
    </div>
  </div>
{/if}

{#if app.ask}
  <div class="shade">
    <form class="box ask" onsubmit={(e) => { e.preventDefault(); app.ask?.done(answer); }}>
      {#if app.ask.yes}
        <p class="question">{app.ask.title}</p>
        <!-- The focus starts on Cancel, so a key still going down cannot confirm. -->
        <div class="row"><button type="button" class="btn" {@attach focus} onclick={() => app.ask?.done(null)}>Cancel</button><button class="btn primary">{app.ask.yes}</button></div>
      {:else}
        <label for="ask">{app.ask.title}</label>
        <input id="ask" type="text" {@attach focus} bind:value={answer} />
        <div class="row"><button type="button" class="btn" onclick={() => app.ask?.done(null)}>Cancel</button><button class="btn primary">Confirm</button></div>
      {/if}
    </form>
  </div>
{/if}

<div class="toasts" aria-live="polite">
  {#each app.toasts as t (t.id)}<div class={['toast', { bad: t.bad }]} role={t.bad ? 'alert' : 'status'}>{t.text}</div>{/each}
</div>

<style>
  .shade { position: fixed; inset: 0; background: rgb(5 8 16 / 0.55); z-index: 20; display: flex; justify-content: center; align-items: flex-start; padding-top: 10vh; }
  .clear { background: none; }
  .box { background: var(--panel); border: 1px solid var(--line); border-radius: 8px; width: min(520px, 92vw); max-height: 75vh; display: flex; flex-direction: column; overflow: hidden; }
  .box > input { border: 0; border-bottom: 1px solid var(--line); height: 36px; border-radius: 0; flex: none; }
  .list { overflow: auto; }
  .list button, .menu button { display: flex; justify-content: space-between; gap: 20px; width: 100%; background: none; border: 0; padding: 4px 12px; text-align: left; cursor: pointer; }
  .list button.on, .menu button:hover, .menu button:focus-visible { background: var(--select); outline: none; }
  .menu { position: fixed; z-index: 21; background: var(--panel); border: 1px solid var(--line); border-radius: 6px; padding: 4px 0; min-width: 220px; max-height: 96vh; overflow: auto; }
  .menu button { padding: 2px 12px; }
  hr { border: 0; border-top: 1px solid var(--line); margin: 3px 0; }
  .sheet { width: min(760px, 94vw); display: grid; grid-template-columns: repeat(auto-fit, minmax(320px, 1fr)); gap: 0 24px; padding: 8px 18px 16px; overflow: auto; }
  h3 { font-size: 13px; margin: 10px 0 6px; color: var(--out); }
  dl { display: grid; grid-template-columns: 160px 1fr; gap: 4px 8px; margin: 0; }
  dd { margin: 0; }
  .ask { padding: 14px; gap: 10px; }
  .question { margin: 0; }
  .ask > input { border: 1px solid var(--line); border-radius: 4px; height: 28px; }
  .row { display: flex; justify-content: flex-end; gap: 8px; }
  .toasts { position: fixed; right: 12px; bottom: 34px; z-index: 30; display: flex; flex-direction: column; gap: 6px; pointer-events: none; }
  .toast { background: var(--raise); border: 1px solid var(--line); border-left: 3px solid var(--in); border-radius: 4px; padding: 6px 12px; max-width: 46ch; }
  .toast.bad { border-left-color: var(--bad); }
</style>
