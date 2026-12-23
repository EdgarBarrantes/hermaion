<script lang="ts">
  import WireField from '../components/WireField.svelte';
  import { api } from '../lib/api';
  import { emptyScope } from '../lib/scope';
  import { loadScope, sc } from '../state/scope.svelte';
  import { size } from '../lib/format';
  import { settingsBody } from '../lib/settings';
  import type { ReplaceRule, Settings } from '../lib/types';
  import { app, attempt, copy, listen, loadStatus, toast, toggleTheme } from '../state/app.svelte';

  let settings = $state<Settings | null>(null);
  let skip = $state('');
  let rules = $state<ReplaceRule[]>([]);
  let rulesDirty = $state(false);
  let settingsDirty = $state(false);
  let url = $state('');
  const nothingInScope = $derived(!!sc.server && emptyScope(sc.server));
  loadScope();

  async function loadSettings() {
    const s = await attempt(api.settings());
    if (!s) return;
    settings = s;
    skip = s.intercept_skip_mime.join(', ');
    settingsDirty = false;
  }
  async function loadRules() {
    const r = await attempt(api.rules());
    if (r) {
      rules = r;
      rulesDirty = false;
    }
  }
  $effect(() => {
    loadSettings();
    loadRules();
    return listen({
      events: (b) => {
        if (!rulesDirty && b.some((e) => e.type === 'rules.changed')) loadRules();
        if (!settingsDirty && b.some((e) => e.type === 'settings.changed')) loadSettings();
      },
    });
  });
  $effect(() => {
    if (app.screen === 'settings') loadStatus();
  });

  const TIMEOUTS = [
    ['client_idle_timeout_s', 'Idle client', 'A kept-alive client that sends no next request.'],
    ['head_timeout_s', 'Request head', 'A request head once begun, and the TLS handshake.'],
    ['connect_timeout_s', 'Connect', 'Connecting to the server.'],
    ['response_timeout_s', 'Response head', 'Waiting for the server to start its answer. Raise it for long-poll servers.'],
    ['body_idle_timeout_s', 'Stalled body', 'A body that stops moving. Raise it or set 0 for quiet event streams.'],
  ] as const;

  async function saveSettings() {
    if (!settings) return;
    const s = await attempt(api.setSettings(settingsBody($state.snapshot(settings), skip)));
    if (s) {
      settings = s;
      settingsDirty = false;
      toast('Settings saved');
    }
  }
  async function saveRules() {
    const r = await attempt(api.setRules($state.snapshot(rules)));
    if (r) {
      rules = r;
      rulesDirty = false;
      toast('Rules saved');
    }
  }
  const touch = () => (rulesDirty = true);
  const addRule = () => {
    rules.push({ id: 0, enabled: true, comment: '', target: 'request_head', is_regex: false, find: '', replace: '', scope_only: true });
    touch();
  };
  async function launch() {
    const r = await attempt(api.launchBrowser(url.trim() || undefined));
    if (r) toast(`Browser started (process ${r.pid})`);
  }
  const appAddr = $derived(app.status?.app_addr ?? location.host);
  const mcpHttp = $derived(`claude mcp add --transport http hermaion http://${appAddr}/mcp`);
</script>

<div class="page">
  <section>
    <h2>Addresses</h2>
    <dl class="mono">
      <dt>Proxy</dt><dd>{app.status?.proxy_addr ?? 'unknown'}</dd>
      <dt>App</dt><dd>{appAddr}</dd>
      <dt>Project</dt><dd>{app.status?.project ?? 'unknown'}</dd>
      <dt>Version</dt><dd>{app.status?.version ?? 'unknown'}</dd>
      {#if app.storage}<dt>Storage</dt><dd data-testid="storage">{size(app.storage.used_bytes)} used, {app.storage.limit_bytes ? `limit ${size(app.storage.limit_bytes)}` : 'no limit'}{app.storage.full ? ' (full)' : ''}</dd>{/if}
    </dl>
    <p class="hint">Point a browser or tool at the proxy address. These are set when Hermaion starts.</p>
    <div class="row">
      <input class="grow mono" type="text" aria-label="Address to open" placeholder="Page to open (optional)" bind:value={url} />
      <button class="btn primary" onclick={launch}>Launch browser</button>
    </div>
    <p class="hint">Opens Chrome with its own profile, the proxy already set and the certificate trusted there only.</p>
    <div class="row"><button class="btn" onclick={toggleTheme}>Use {app.light ? 'dark' : 'light'} theme</button></div>
  </section>

  <section>
    <h2>Certificate</h2>
    <p>To read HTTPS, Hermaion signs certificates with its own root. A client must trust that root first.</p>
    <div class="row">
      <a class="btn" href="/api/ca.pem" download="hermaion-ca.pem">Download PEM</a>
      <a class="btn" href="/api/ca.der" download="hermaion-ca.der">Download DER</a>
    </div>
    <p class="hint">Firefox: Settings, Certificates, View certificates, Authorities, Import. Chrome: chrome://certificate-manager, then import as a trusted root. Or use the launch button and skip this.</p>
    <p class="hint">Trust it only in a browser you use for testing, and remove it when you are done. Anyone holding the key could impersonate any site to that browser.</p>
    {#if app.status}<p class="mono dim break">SHA-256 {app.status.ca_sha256}</p>{/if}
  </section>

  <section>
    <h2>MCP</h2>
    <p>Let Claude Code or another MCP client read traffic and send requests. Sending is limited to your scope.</p>
    <div class="row"><code class="grow">{mcpHttp}</code><button class="btn" onclick={() => copy(mcpHttp, 'the command')}>Copy</button></div>
    <p class="hint">For a client that only speaks stdio, run this as its server command while Hermaion is running:</p>
    <div class="row"><code class="grow">hermaion mcp</code><button class="btn" onclick={() => copy('hermaion mcp', 'the command')}>Copy</button></div>
  </section>

  <section>
    <h2>Options</h2>
    {#if settings}
      <div class="form" oninput={() => (settingsDirty = true)} onchange={() => (settingsDirty = true)}>
        <label for="up">Upstream proxy</label>
        <input id="up" type="text" class="mono" placeholder="none" bind:value={settings.upstream_proxy} />
        <label for="max">Largest stored body, MB</label>
        <span><input id="max" class="small" type="number" min="0" max="512" bind:value={settings.max_body_mb} /> <span class="hint">A longer body is passed on whole and stored in part.</span></span>
        <label for="memory">Memory for recording, MB</label>
        <span><input id="memory" class="small" type="number" min="1" max="65536" bind:value={settings.record_memory_mb} /> <span class="hint">Shared by all the bodies passing through; beyond it, some are stored in part.</span></span>
        <label for="project">Largest project, MB</label>
        <span><input id="project" class="small" type="number" min="0" bind:value={settings.max_project_mb} /> <span class="hint">When the project reaches it, new bodies are not stored. 0 for no limit.</span></span>
        <label for="conns">Proxy connections</label>
        <span><input id="conns" type="number" min="1" max="65536" bind:value={settings.max_proxy_connections} /> <span class="hint">Most connections the proxy accepts at once. Beyond it, new ones get a 503.</span></span>
        <label for="skip">Never hold these types</label>
        <input id="skip" type="text" class="mono" placeholder="image, css, js" bind:value={skip} />
        <label for="tls">Verify server certificates</label>
        <span><input id="tls" type="checkbox" bind:checked={settings.verify_upstream_tls} /> <span class="hint">Off by default because labs use self-signed certificates.</span></span>
        <h3>Timeouts</h3>
        <p class="hint span">In seconds, 0 for no limit. Each limits how long nothing happens, not how long a transfer takes.</p>
        {#each TIMEOUTS as [key, label, hint] (key)}
          <label for={key}>{label}</label>
          <span><input id={key} class="small" type="number" min="0" bind:value={settings[key]} /> <span class="hint">{hint}</span></span>
        {/each}
      </div>
      <div class="row"><button class="btn primary" disabled={!settingsDirty} onclick={saveSettings}>Save settings</button></div>
    {/if}
  </section>

  <section class="wide">
    <h2>Match and replace</h2>
    <p class="hint">Rewrites traffic as it passes through, in list order. Head means the first line and the headers, each ending in CRLF, and one blank line. Enter types a CRLF: to add a header, find two of them and replace with one, the header, and two.</p>
    {#each rules as r, i (r)}
      <div class="row rule" oninput={touch} onchange={touch}>
        <input type="checkbox" aria-label="Rule enabled" bind:checked={r.enabled} />
        <select aria-label="Where" bind:value={r.target}>
          <option value="request_head">Request head</option><option value="request_body">Request body</option>
          <option value="response_head">Response head</option><option value="response_body">Response body</option>
        </select>
        <WireField label="Find" placeholder="find" value={r.find} onchange={(v) => { r.find = v; touch(); }} />
        <WireField label="Replace with" placeholder="replace with" value={r.replace} onchange={(v) => { r.replace = v; touch(); }} />
        <input class="grow" type="text" aria-label="Note" placeholder="note" bind:value={r.comment} />
        <label class="check"><input type="checkbox" bind:checked={r.is_regex} />Regex</label>
        <label class="check"><input type="checkbox" bind:checked={r.scope_only} />In scope only</label>
        <button class="btn plain" onclick={() => { rules.splice(i, 1); touch(); }}>Remove</button>
        {#if r.enabled && r.scope_only && nothingInScope}<span class="warn" role="status">This rule matches nothing: the scope is empty.</span>{/if}
      </div>
    {:else}
      <p class="hint">No rules.</p>
    {/each}
    <div class="row">
      <button class="btn" onclick={addRule}>Add rule</button>
      <button class="btn primary" disabled={!rulesDirty || rules.some((r) => !r.find && !r.replace)} onclick={saveRules}>Save rules</button>
      {#if rulesDirty}<button class="btn plain" onclick={loadRules}>Discard</button>{/if}
    </div>
  </section>
</div>

<style>
  .page { height: 100%; overflow: auto; padding: 6px 20px 30px; display: grid; grid-template-columns: repeat(auto-fit, minmax(380px, 1fr)); gap: 0 36px; align-content: start; }
  section { min-width: 0; padding-bottom: 8px; }
  .wide { grid-column: 1 / -1; }
  h2 { font-size: 15px; border-bottom: 1px solid var(--line); padding-bottom: 4px; }
  p { max-width: 75ch; margin: 6px 0; }
  .row { display: flex; gap: 8px; align-items: center; margin: 6px 0; }
  .rule { flex-wrap: wrap; }
  .rule .grow { min-width: 150px; }
  .warn { color: var(--warn); font-size: 12px; }
  dl { display: grid; grid-template-columns: 70px 1fr; margin: 0; row-gap: 2px; }
  dt { color: var(--dim); }
  dd { margin: 0; user-select: all; }
  code { font: 12px var(--mono); background: var(--panel); border: 1px solid var(--line); border-radius: 4px; padding: 5px 8px; user-select: all; word-break: break-all; }
  .break { word-break: break-all; }
  .form { display: grid; grid-template-columns: 170px 1fr; gap: 6px 10px; align-items: center; }
  .form h3 { grid-column: 1 / -1; font-size: 13px; margin: 8px 0 0; }
  .span { grid-column: 1 / -1; margin: 0; }
  .small { width: 80px; }
</style>
