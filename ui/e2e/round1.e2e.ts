// What the first round of testers found, driven in the real app.
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { api, b64, sleep, Tab } from './browser';
import type { Scope, ScopeRule } from '../src/lib/types';

let t: Tab;
beforeAll(async () => {
  t = await Tab.open();
});
afterAll(() => t?.close());
afterEach(() => expect(t.errors.splice(0)).toEqual([]));

const button = (name: string | RegExp) => t.page.getByRole('button', { name, exact: typeof name === 'string' });
const rule = (host: string): ScopeRule => ({ enabled: true, scheme: 'any', host, port: null, path_prefix: '' });
const scopeHosts = async () => (await api<Scope>('/scope')).include.map((r) => r.host);
/** The host fields of the scope panel. */
const panel = () => t.page.getByRole('textbox', { name: 'Host', exact: true }).evaluateAll((els) => els.map((e) => (e as HTMLInputElement).value));
const node = (text: string) => t.page.getByRole('treeitem').filter({ hasText: text });
/** The address of a captured request made for this test. */
async function captured(raw: string, host = 'a.lab.local', port = 80, scheme: 'http' | 'https' = 'http') {
  return (await api<{ id: number }>('/send', 'POST', { target: { scheme, host, port }, raw_b64: b64(raw), update_content_length: false, http2: false })).id;
}

describe('bug 1: the scope panel never writes over what it has not shown', () => {
  beforeEach(async () => {
    await api('/scope', 'PUT', { include: [], exclude: [] });
    await t.goto('/#target');
    await button('Add include rule').waitFor();
  });
  const addFromMap = async () => {
    await node('chat.lab.local').click();
    await button('Add to scope').click();
    await expect.poll(scopeHosts).toContain('chat.lab.local');
  };

  it('a rule added and removed, then Add to scope on the site map', async () => {
    await button('Add include rule').click();
    await button('Remove rule').click();
    await addFromMap();
    await expect.poll(panel).toEqual(['chat.lab.local']);
    expect(await button('Save scope').isDisabled()).toBe(true);
    expect(await scopeHosts()).toEqual(['chat.lab.local']);
  });

  it('an unsaved rule is kept beside the one added elsewhere, and both are saved', async () => {
    await button('Add include rule').click();
    await t.page.getByRole('textbox', { name: 'Host', exact: true }).fill('mine.lab');
    await addFromMap();
    await expect.poll(async () => (await panel()).sort()).toEqual(['chat.lab.local', 'mine.lab']);
    await t.page.getByText('The scope was changed while you were editing').waitFor();
    await button('Save scope').click();
    await expect.poll(async () => (await scopeHosts()).sort()).toEqual(['chat.lab.local', 'mine.lab']);
  });

  it('a change whose event never came is seen before saving, not written over', async () => {
    await button('Add include rule').click();
    await t.page.getByRole('textbox', { name: 'Host', exact: true }).fill('mine.lab');
    await api('/_mock/scope', 'POST', { silent: true, scope: { include: [rule('unseen.lab')], exclude: [] } });
    await button('Save scope').click();
    await expect.poll(async () => (await panel()).sort()).toEqual(['mine.lab', 'unseen.lab']);
    expect(await scopeHosts()).toEqual(['unseen.lab']);
    await button('Save scope').click();
    await expect.poll(async () => (await scopeHosts()).sort()).toEqual(['mine.lab', 'unseen.lab']);
  });
});

describe('bug 2: a scope change from elsewhere is announced', () => {
  beforeEach(async () => {
    await api('/scope', 'PUT', { include: [rule('old.lab')], exclude: [] });
    await t.goto('/#history');
    await t.page.getByTestId('count').waitFor();
    await t.page.getByText('Live', { exact: true }).waitFor();
  });
  const banner = () => t.page.getByRole('region', { name: 'Scope changed' });
  const change = (body: object) => api('/_mock/scope', 'POST', { scope: { include: [rule('evil.example')], exclude: [] }, ...body });

  it('says who and what, stays on every screen, and Undo restores', async () => {
    await change({ origin: 'mcp' });
    await banner().waitFor();
    const text = await banner().textContent();
    expect(text).toContain('by an assistant over MCP');
    expect(text).toContain('evil.example');
    expect(text).toContain('old.lab');
    await t.key('Alt+6');
    await sleep(3500);
    expect(await banner().isVisible()).toBe(true);
    await button('Undo').click();
    await expect.poll(scopeHosts).toEqual(['old.lab']);
    await banner().waitFor({ state: 'detached' });
  });

  it('an event that says nothing is still announced, and can be dismissed', async () => {
    await change({ bare: true });
    await banner().waitFor();
    expect(await banner().textContent()).toContain('changed elsewhere');
    await button('Dismiss').click();
    await banner().waitFor({ state: 'detached' });
    expect(await scopeHosts()).toEqual(['evil.example']);
  });

  it('is silent about what this window did itself', async () => {
    await t.key('Alt+3');
    await button('Add include rule').click();
    await t.page.getByRole('textbox', { name: 'Host', exact: true }).last().fill('two.lab');
    await button('Save scope').click();
    await expect.poll(scopeHosts).toContain('two.lab');
    await sleep(400);
    expect(await banner().count()).toBe(0);
  });
});

describe('bug 7: match and replace rules', () => {
  beforeEach(async () => {
    await api('/rules', 'PUT', []);
    await api('/scope', 'PUT', { include: [], exclude: [] });
    await t.goto('/#settings');
    await button('Add rule').click();
  });
  it('can add a header: Enter is CRLF and is shown', async () => {
    await t.content('Find').click();
    await t.keys('Enter', 'Enter');
    await t.content('Replace with').click();
    await t.key('Enter');
    await t.text('X-Test: 1');
    await t.keys('Enter', 'Enter');
    expect(await t.page.locator('.rule .cm-wire').allTextContents()).toContain('CRLF');
    await button('Save rules').click();
    await expect.poll(async () => (await api<{ find: string; replace: string }[]>('/rules')).map((r) => [r.find, r.replace])).toEqual([['\r\n\r\n', '\r\nX-Test: 1\r\n\r\n']]);
  });

  it('warns while an in-scope-only rule can match nothing, also once saved', async () => {
    const warning = t.page.getByText('matches nothing: the scope is empty');
    await warning.waitFor();
    await t.content('Find').click();
    await t.text('a');
    await button('Save rules').click();
    await t.goto('/#settings');
    await warning.waitFor();
    await api('/scope', 'PUT', { include: [rule('a.lab')], exclude: [] });
    await warning.waitFor({ state: 'detached' });
  });
});

describe('bug 8: shortcuts after using the detail pane', () => {
  it.each([['r', 'Request editor'], ['i', 'Attack template']])('%s still works after a tab was clicked', async (key, editor) => {
    await api('/repeater/tabs', 'PUT', []);
    const id = await captured('GET /eight HTTP/1.1\r\nHost: a\r\n\r\n');
    await t.goto('/#history');
    await t.page.locator(`[data-id="${id}"]`).click();
    await t.page.getByRole('tab', { name: 'Raw' }).first().click();
    await t.key(key);
    await t.content(editor).waitFor({ timeout: 3000 });
  });
});

describe('bugs 10 and 12: the Intruder draft', () => {
  it('survives a reload', async () => {
    await t.goto('/#intruder');
    await t.page.getByRole('textbox', { name: 'Target host' }).fill('keep.lab');
    await t.page.getByRole('textbox', { name: 'Target host' }).press('Tab');
    await t.page.getByRole('textbox', { name: 'Payloads, one per line' }).fill('one\ntwo');
    await t.page.getByRole('combobox', { name: 'Mode' }).selectOption('battering_ram');
    await t.page.getByRole('checkbox', { name: 'Update Content-Length' }).uncheck();
    await t.content('Attack template').click();
    await t.keys('Control+End');
    await t.text('&kept=1');
    await t.goto('/#intruder');
    await expect.poll(() => t.page.getByRole('textbox', { name: 'Target host' }).inputValue()).toBe('keep.lab');
    expect(await t.page.getByRole('textbox', { name: 'Payloads, one per line' }).inputValue()).toBe('one\ntwo');
    expect(await t.page.getByRole('combobox', { name: 'Mode' }).inputValue()).toBe('battering_ram');
    expect(await t.page.getByRole('checkbox', { name: 'Update Content-Length' }).isChecked()).toBe(false);
    expect((await t.view('Attack template')).doc).toContain('&kept=1');
  });

  it('To Intruder carries the tab setting for Content-Length', async () => {
    await t.repeater('GET / HTTP/1.1\r\nHost: a\r\n\r\n');
    await button('Send Ctrl Enter').click();
    await t.page.getByText('1 / 1').waitFor();
    await t.page.getByRole('checkbox', { name: 'Update Content-Length' }).uncheck();
    await button('To Intruder').click();
    await t.content('Attack template').waitFor();
    expect(await t.page.locator('.config').getByRole('checkbox', { name: 'Update Content-Length' }).isChecked()).toBe(false);
  });
});

describe('bug 13: sorting a history that is not all loaded', () => {
  it('says so and offers to load everything', async () => {
    await api('/_mock/reset', 'POST', {});
    // More than fit in the window: the list loads pages by itself until it is full.
    for (let i = 0; i < 80; i++) await captured(`GET /s${i} HTTP/1.1\r\nHost: a\r\n\r\n`);
    await t.goto('/#history');
    await t.page.getByTestId('count').waitFor();
    // As text: the test runner would rewrite the import, and the page's policy refuses an inline script.
    await t.page.evaluate("import('/src/state/history.svelte.ts').then(async (m) => { m.limits.page = 10; await m.reload(); })");
    const notice = t.page.getByText(/^Sorted only the/);
    expect(await notice.count()).toBe(0);
    await button('Sort by Status').click();
    await notice.waitFor();
    await button('Load all to sort everything').click();
    await notice.waitFor({ state: 'detached' });
  });
});

describe('bug 18: smaller things', () => {
  it('a long URL does not cover the controls of a held request', async () => {
    await api('/_mock/reset', 'POST', {});
    const { id } = await api<{ id: number }>('/_mock/long-flow', 'POST', {});
    void id;
    await api('/_mock/fill', 'POST', { count: 0 });
    await t.goto('/#intercept');
    await t.page.getByText('its request will stop here').waitFor();
    await api('/_mock/long-held', 'POST', {});
    const box = button('Find');
    await box.waitFor();
    const url = await t.page.getByTestId('held-url').boundingBox();
    const label = await t.page.getByText('Update Content-Length').boundingBox();
    expect(url!.height).toBeLessThan(24);
    expect(url!.x + url!.width).toBeLessThanOrEqual(label!.x);
    await api('/_mock/reset', 'POST', {});
  });

  it('the hint to send goes away under a send error', async () => {
    await t.repeater('GET / HTTP/1.1\r\nHost: a\r\n\r\n');
    await t.page.getByRole('textbox', { name: 'Target host' }).fill('nope.lab');
    await t.page.getByRole('textbox', { name: 'Target host' }).press('Control+Enter');
    await t.page.getByRole('alert').filter({ hasText: 'name or service' }).waitFor();
    expect(await t.page.getByText('Press Ctrl+Enter to send').count()).toBe(0);
  });

  it('a half typed status filter keeps the list, and a removed flow leaves the detail pane', async () => {
    const id = await captured('GET /gone HTTP/1.1\r\nHost: a\r\n\r\n');
    await t.goto('/#history');
    await t.page.locator(`[data-id="${id}"]`).click();
    await t.content('request text').waitFor();
    const status = t.page.getByRole('textbox', { name: 'Filter status' });
    await status.pressSequentially('4');
    await sleep(400);
    await status.pressSequentially('0');
    await sleep(400);
    expect(await t.page.getByText('No flows match').count()).toBe(0);
    await status.fill('599');
    await t.page.getByText('No flows match').waitFor();
    await t.page.locator('.empty', { hasText: 'Select a row' }).waitFor({ timeout: 3000 });
  });

  it('the response meta line is shown whole', async () => {
    const id = await captured('GET / HTTP/1.1\r\nHost: a\r\n\r\n', 'a.lab.local', 443, 'https');
    await t.goto('/#history');
    await t.page.locator(`[data-id="${id}"]`).click();
    const meta = t.page.getByTestId('meta');
    await meta.waitFor();
    expect(await meta.textContent()).toContain('certificate not verified');
    expect(await meta.evaluate((e) => e.scrollWidth <= e.clientWidth)).toBe(true);
  });

  it.each(['light', 'url encode'])('the palette finds something for %s', async (words) => {
    await t.goto('/#history');
    await t.page.getByTestId('count').waitFor();
    await t.key('Control+k');
    await t.page.getByRole('textbox', { name: 'Command' }).fill(words);
    expect(await t.page.getByRole('dialog', { name: 'Command palette' }).getByRole('option').count()).toBeGreaterThan(0);
  });
});

describe('bug 19: payload transforms', () => {
  it('are shown in the order applied, which can be changed', async () => {
    await t.goto('/#intruder');
    await t.page.getByRole('textbox', { name: 'Payloads, one per line' }).fill('a b');
    for (const name of ['URL encode', 'Base64', 'Uppercase']) await t.page.getByRole('checkbox', { name, exact: true }).setChecked(false);
    await t.page.getByRole('checkbox', { name: 'Base64' }).check();
    await t.page.getByRole('checkbox', { name: 'URL encode' }).check();
    const order = () => t.page.getByRole('list', { name: 'Order of transforms' }).getByRole('listitem').allTextContents();
    const shown = async () => (await order()).map((x) => x.replace(/[^A-Za-z0-9 ]/g, '').trim());
    expect(await shown()).toEqual(['Base64', 'URL encode']);
    const sample = t.page.getByTestId('sample');
    expect(await sample.textContent()).toContain('YSBi');
    await button('Apply URL encode earlier').click();
    expect(await shown()).toEqual(['URL encode', 'Base64']);
    expect(await sample.textContent()).toContain('YSUyMGI');
    for (const name of ['URL encode', 'Base64']) await t.page.getByRole('checkbox', { name, exact: true }).uncheck();
  });
});

describe('bug 5: a large attack is confirmed with its number', () => {
  const posted: Record<string, any>[] = [];
  beforeAll(() => {
    t.page.on('request', (r) => {
      if (r.method() === 'POST' && new URL(r.url()).pathname === '/api/intruder/attacks') posted.push(r.postDataJSON());
    });
  });
  const clear = async () => {
    for (const a of await api<{ id: number }[]>('/intruder/attacks')) await api(`/intruder/attacks/${a.id}`, 'DELETE');
  };
  const fresh = async (raw: string, to: number) => {
    await clear();
    posted.length = 0;
    const id = await captured(raw);
    await t.goto('/#history');
    await t.page.locator(`[data-id="${id}"]`).click();
    await t.content('request text').waitFor();
    await t.key('i');
    await t.content('Attack template').waitFor();
    // One position: the letter in `n=1`.
    await t.at(0, raw.indexOf('n=') + 2, 'Attack template');
    await t.key('Shift+ArrowRight');
    await button('Mark selection').click();
    await t.page.getByRole('spinbutton', { name: 'To', exact: true }).fill(String(to));
    await button('Fill list').click();
    await t.page.getByTestId('planned').filter({ hasText: to.toLocaleString('en-US') }).waitFor();
  };

  it('above 20,000 asks, names the number and sends it', async () => {
    await fresh('GET /staff/login?n=1 HTTP/1.1\r\nHost: a\r\n\r\n', 20001);
    await button('Start attack Ctrl Enter').click();
    await t.page.getByText(/This attack sends 20,001 requests/).waitFor();
    await button('Cancel').click();
    await sleep(200);
    expect(posted).toEqual([]);
    await button('Start attack Ctrl Enter').click();
    await button('Send 20,001 requests').click();
    await expect.poll(() => posted.length).toBe(1);
    expect(posted[0].confirm_requests).toBe(20001);
    await clear();
  });

  it('asks again when the server has a lower limit', async () => {
    await api('/_mock/attacks', 'POST', { confirmAbove: 5 });
    await fresh('GET /low?n=1 HTTP/1.1\r\nHost: a\r\n\r\n', 10);
    await button('Start attack Ctrl Enter').click();
    await button('Send 10 requests').click();
    await expect.poll(() => posted.length).toBe(2);
    expect([posted[0].confirm_requests, posted[1].confirm_requests]).toEqual([undefined, 10]);
    await api('/_mock/attacks', 'POST', {});
  });

  it('is named after its request line, once, and can be renamed (bug 11)', async () => {
    await fresh('POST /staff/login?n=1 HTTP/1.1\r\nHost: a\r\n\r\n', 2);
    await button('Start attack Ctrl Enter').click();
    await expect.poll(() => posted.length).toBe(1);
    await t.page.getByRole('combobox', { name: 'Attack', exact: true }).waitFor();
    await button('Start attack Ctrl Enter').click();
    const names = () => t.page.getByRole('combobox', { name: 'Attack', exact: true }).locator('option').allTextContents();
    await expect.poll(names).toEqual(['POST /staff/login', 'POST /staff/login (2)']);
    // Its first results, read under the old name, may still be on their way.
    await sleep(300);
    await button('Rename').click();
    await t.page.getByRole('textbox', { name: 'Name of this attack' }).fill('staff passwords');
    await button('Confirm').click();
    await expect.poll(names).toEqual(['POST /staff/login', 'staff passwords']);
  });
});

describe('F4: bytes a server will not like in the request line', () => {
  const RAW = 'GET /a b?q=é HTTP/1.1\r\nHost: a\r\n\r\n';
  const open = async () => {
    // Leaving first: a page still open would save its own tabs over these.
    await t.page.goto('about:blank');
    await api('/repeater/tabs', 'PUT', [{ id: 1, name: 'A', target: { scheme: 'http', host: 'a.lab.local', port: 80 }, raw_b64: Buffer.from(RAW).toString('base64'), history: [] }]);
    await t.goto('/#repeater');
    await t.content('Request editor').waitFor();
    await t.page.getByText('The request line has').waitFor();
  };
  const sent = async () => (await api<{ history: number[] }[]>('/repeater/tabs'))[0].history;

  it('holds the send back, and encodes exactly those bytes when asked', async () => {
    await open();
    await button('Send Ctrl Enter').click();
    await t.page.getByRole('alert').filter({ hasText: 'Not sent yet' }).waitFor();
    await sleep(600);
    expect(await sent()).toEqual([]);
    await button('URL-encode it').click();
    expect((await t.view('Request editor')).doc).toBe('GET /a%20b?q=%C3%A9 HTTP/1.1\r\nHost: a\r\n\r\n');
    await t.page.getByText('The request line has').waitFor({ state: 'detached' });
  });

  it('sends the bytes untouched when told to', async () => {
    await open();
    await button('Send as it is').click();
    await expect.poll(async () => (await sent()).length).toBe(1);
    const [id] = await sent();
    const d = await api<{ request: { raw_b64: string } }>(`/flows/${id}`);
    expect(Buffer.from(d.request.raw_b64, 'base64').toString()).toBe(RAW);
  });
});

describe('bug 9 and F9: history filters', () => {
  const rows = () => t.page.getByRole('row').count();
  const setUp = async (narrows: boolean) => {
    await api('/_mock/reset', 'POST', {});
    await api('/_mock/filters', 'POST', { on: narrows });
    await api('/flows', 'DELETE');
    await captured('GET /one HTTP/1.1\r\nHost: a\r\n\r\n', 'f.lab', 8001);
    await captured('GET /two HTTP/1.1\r\nHost: a\r\n\r\n', 'f.lab', 8002);
    await captured('GET /tls HTTP/1.1\r\nHost: a\r\n\r\n', 's.lab', 443, 'https');
    await t.goto('/#history');
    await t.page.getByRole('row').first().waitFor();
  };

  it.each([true, false])('takes host:port and a URL (server filters port and hides: %s)', async (narrows) => {
    await setUp(narrows);
    const host = t.page.getByRole('textbox', { name: 'Filter host' });
    await host.fill('f.lab:8001');
    await expect.poll(rows).toBe(1);
    await host.fill('http://f.lab:8002/two?x=1');
    await expect.poll(async () => t.page.getByRole('row').allTextContents()).toEqual([expect.stringContaining('/two')]);
    await host.fill('https://s.lab');
    await expect.poll(async () => t.page.getByRole('row').allTextContents()).toEqual([expect.stringContaining('/tls')]);
  });

  it.each([true, false])('hides a host and attack traffic (server does it: %s)', async (narrows) => {
    await setUp(narrows);
    await t.page.getByRole('row').filter({ hasText: '/one' }).click({ button: 'right' });
    await t.page.getByRole('menuitem', { name: 'Hide f.lab:8001' }).click();
    await expect.poll(rows).toBe(2);
    await button('Show f.lab:8001 again').click();
    await expect.poll(rows).toBe(3);
  });

  it('marks https and gives the whole URL', async () => {
    await setUp(true);
    const tls = t.page.getByRole('row').filter({ hasText: '/tls' });
    expect(await tls.getByRole('img', { name: 'https' }).count()).toBe(1);
    expect(await tls.getByTitle('https://s.lab/tls').count()).toBe(1);
    expect(await t.page.getByRole('row').getByRole('img', { name: 'https' }).count()).toBe(1);
  });
});

describe('the backend fields: storage, notes, reused and retried', () => {
  it('warns while the project is full, and shows used and limit', async () => {
    await t.goto('/#settings');
    await t.page.getByTestId('storage').filter({ hasText: '48.0 MB used, limit 4096.0 MB' }).waitFor();
    await t.page.getByText('Live', { exact: true }).waitFor();
    const warning = t.page.getByText('Project is full: new bodies are not stored.');
    expect(await warning.count()).toBe(0);
    await api('/_mock/storage', 'POST', { full: true });
    await warning.waitFor();
    await api('/_mock/storage', 'POST', { full: false });
    await warning.waitFor({ state: 'detached' });
    expect(await t.page.getByRole('spinbutton', { name: 'Memory for recording, MB' }).inputValue()).toBe('256');
    expect(await t.page.getByRole('spinbutton', { name: 'Largest project, MB' }).inputValue()).toBe('4096');
  });

  it('shows a note as a note, and how a send went out', async () => {
    await t.goto('/#history');
    await t.page.getByTestId('count').waitFor();
    await t.page.getByText('Live', { exact: true }).waitFor();
    const { id } = await api<{ id: number }>('/_mock/note-flow', 'POST', {});
    const row = t.page.locator(`[data-id="${id}"]`);
    await row.filter({ hasText: 'Note: not recorded whole' }).waitFor();
    expect(await row.textContent()).not.toContain('ERR');
    await row.click();
    const meta = t.page.getByTestId('meta').filter({ hasText: 'Note: not recorded whole' });
    await meta.waitFor();
    expect(await meta.textContent()).toContain('Sent twice');
    expect(await meta.textContent()).toContain('earlier request');
  });
});
