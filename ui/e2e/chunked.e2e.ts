// Messages that arrived chunked. Hermaion shows them without their chunks and sends an edited one as given.
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import type { Route } from 'playwright-core';
import { api, b64, EDITOR, Tab, unb64 } from './browser';

let t: Tab;
beforeAll(async () => void (t = await Tab.open()));
afterAll(() => t?.close());
afterEach(async () => {
  await t.page.unrouteAll();
  expect(t.errors.splice(0)).toEqual([]);
});

const raw = 'POST /x HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\nab=1';
const NOTE = 'The headers say chunked';
const head_len = raw.indexOf('\r\n\r\n') + 4;
const message = { raw_b64: b64(raw), head_len, body_len: raw.length - head_len, truncated: false, content_encoding: null, decoded: false };
const json = (r: Route, value: unknown) => r.fulfill({ contentType: 'application/json', body: JSON.stringify(value) });

describe('Intercept', () => {
  /** Holds the message, lets the user act, forwards it, and gives back what was posted. */
  async function held(act: () => Promise<unknown>): Promise<string | null | undefined> {
    const [summary] = (await api<{ flows: object[] }>('/flows?limit=1')).flows;
    let sent: string | null | undefined;
    await t.page.route(/\/api\/intercept([/?]|$)/, (r) => {
      if (r.request().method() === 'GET') return json(r, { enabled: true, responses: false, scope_only: false, queue: [{ id: 900, flow_id: 1, kind: 'request', summary, message }] });
      const body = r.request().postDataJSON() as { raw_b64?: string } | null;
      sent = body?.raw_b64 ? unb64(body.raw_b64) : null;
      return json(r, {});
    });
    await t.goto('/#intercept');
    await t.content('Held message').focus();
    await act();
    await t.content('Held message').focus();
    await t.key('Control+Enter');
    await expect.poll(() => sent).not.toBe(undefined);
    return sent;
  }
  const type = async () => (await t.content('Held message').focus(), await t.key('Control+End'), await t.key('2'));
  const note = () => t.page.getByText(NOTE).count();

  it('sends no bytes for a message that was not edited', async () => expect(await held(async () => expect(await note()).toBe(0))).toBe(null));
  it('gives an edited one the length of its body', async () =>
    expect(await held(async () => (await type(), expect(await note()).toBe(0)))).toBe(raw.replace('Transfer-Encoding: chunked', 'Content-Length: 5') + '2'));
  it('sends exactly the text, and says what is wrong with it, when the box is off', async () =>
    expect(await held(async () => {
      await t.page.getByLabel('Update Content-Length').uncheck();
      await type();
      await expect.poll(note).toBe(1);
    })).toBe(raw + '2'));
});

describe('sent on from History', () => {
  async function from(source: string, shortcut: 'r' | 'i', label: string) {
    await t.page.goto('about:blank');
    await api('/repeater/tabs', 'PUT', []);
    const [{ id }] = (await api<{ flows: { id: number }[] }>('/flows?limit=1')).flows;
    const detail = await api<object>(`/flows/${id}`);
    await t.page.route(new RegExp(`/api/flows/${id}$`), (r) => json(r, { ...detail, source, request: message }));
    await t.goto('/');
    await t.page.locator(`[data-id="${id}"]`).click();
    await t.key(shortcut);
    await t.content(label).waitFor();
    return (await t.view(label)).doc;
  }
  for (const [key, label] of [['r', EDITOR], ['i', 'Attack template']] as const) {
    it(`a received request gets the length of its body in the ${label}`, async () => {
      expect(await from('proxy', key, label)).toBe(raw.replace('Transfer-Encoding: chunked', 'Content-Length: 4'));
      expect(await t.page.getByText(NOTE).count()).toBe(0);
    });
    it(`one that Hermaion sent stays as it was sent in the ${label}, with a note`, async () => {
      expect(await from('repeater', key, label)).toBe(raw);
      expect(await t.page.getByText(NOTE).count()).toBe(1);
    });
  }
});
