// What somebody sees who opens Hermaion for the first time. Last to touch the shared data: it empties it.
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { api, b64, Tab } from './browser';

let t: Tab;
beforeAll(async () => {
  t = await Tab.open();
  await api('/flows', 'DELETE');
});
afterAll(() => t?.close());
afterEach(() => expect(t.errors.splice(0)).toEqual([]));
const button = (name: string | RegExp) => t.page.getByRole('button', { name, exact: typeof name === 'string' });
const send = (path: string) => api<{ id: number }>('/send', 'POST', { target: { scheme: 'http', host: 'a.lab.local', port: 80 }, raw_b64: b64(`GET ${path} HTTP/1.1\r\nHost: a.lab.local\r\n\r\n`), update_content_length: false, http2: false });

describe('the first visit', () => {
  it('an empty project opens on Start, with the first step open', async () => {
    await t.goto('/');
    await t.page.getByRole('heading', { name: 'First steps' }).waitFor();
    expect(await button('Open the practice lab').isVisible()).toBe(true);
    expect(await t.page.locator('details[open]').count()).toBe(1);
  });

  it('opens the lab, and an address typed without https://', async () => {
    const asked: string[] = [];
    t.page.on('request', (r) => r.url().includes('/browser/launch') && asked.push(r.postDataJSON().url));
    await button('Open the practice lab').click();
    await expect.poll(() => asked).toEqual(['http://127.0.0.1:9082/learn']);
    await t.page.getByRole('textbox', { name: 'Address of the site' }).fill('mine.example');
    await button('Open a browser').click();
    await expect.poll(() => asked[1]).toBe('https://mine.example');
  });

  it('says so where the button is when the lab cannot start', async () => {
    await t.page.route('**/api/lab/start', (r) => r.fulfill({ status: 409, json: { error: 'the practice lab needs Node.js 24 or newer' } }));
    await button('Open the practice lab').click();
    await t.page.getByRole('alert').filter({ hasText: 'needs Node.js 24' }).first().waitFor();
    await t.page.unroute('**/api/lab/start');
    expect(await button('Open the practice lab').isEnabled()).toBe(true);
  });

  it('an empty History offers the same way in', async () => {
    await t.key('Alt+1');
    await t.page.getByText('Nothing here yet').waitFor();
    expect(await button('Open the practice lab').filter({ visible: true }).count()).toBe(1);
  });

  it('ticks a step off when it happened, and the buttons lead on', async () => {
    const { id } = await send('/one');
    await t.page.locator(`[data-id="${id}"]`).click();
    await button(/^Send to Repeater/).click();
    await t.page.getByRole('textbox', { name: 'Target host' }).waitFor();
    await t.page.getByRole('button', { name: /^First steps: 2 of 5/ }).click();
    await expect.poll(() => t.page.locator('.steps li.done').allTextContents()).toHaveLength(2);
    expect(await t.page.locator('.steps li.current').textContent()).toContain('Open a browser');
  });

  it('a project with traffic opens on History', async () => {
    await t.goto('/');
    await t.page.getByRole('heading', { name: 'First steps' }).waitFor({ state: 'hidden' });
    await t.page.getByRole('complementary', { name: 'Guide' }).filter({ hasText: 'Everything the browser sent' }).waitFor();
  });

  it('the guide is hidden everywhere with one click, stays so, and comes back', async () => {
    const guides = () => t.page.getByRole('complementary', { name: 'Guide' }).filter({ visible: true }).count();
    await button('Hide guide').filter({ visible: true }).click();
    await t.key('Alt+4');
    expect(await guides()).toBe(0);
    await t.goto('/#intercept');
    await button('Turn intercept on').waitFor();
    expect(await guides()).toBe(0);
    await button('Guide').click();
    expect(await guides()).toBe(1);
  });
});
