// The Intruder in the real app: positions that are ranges beside the text, and what is posted.
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { api, b64, Tab, unb64 } from './browser';

let t: Tab;
let posted: Record<string, any>[] = [];
beforeAll(async () => {
  t = await Tab.open();
  t.page.on('request', (r) => {
    if (r.method() === 'POST' && new URL(r.url()).pathname === '/api/intruder/attacks') posted.push(r.postDataJSON());
  });
});
afterAll(() => t?.close());
afterEach(() => expect(t.errors.splice(0)).toEqual([]));

const TEMPLATE = 'Attack template';
/** Sends a captured request from History to the Intruder. `raw` is one character per byte. */
async function intruder(raw: string) {
  posted = [];
  const { id } = await api<{ id: number }>('/send', 'POST', { target: { scheme: 'http', host: 'a.lab.local', port: 80 }, raw_b64: b64(raw), update_content_length: false, http2: false });
  await t.goto('/');
  await t.page.locator(`[data-id="${id}"]`).click();
  await t.content('request text').waitFor();
  await t.key('i');
  await t.content(TEMPLATE).waitFor();
}
const count = () => t.page.getByText(/^\d+ positions?$/);
const button = (name: string) => t.page.getByRole('button', { name, exact: true });
const HEAD = 'POST /x HTTP/1.1\r\nHost: a\r\n\r\n';
// A raw byte pair, a section sign of its own, a lone CR and a plain value. On screen the body is line 3.
const BODY = 'k=\xff\xfe&s=\xc2\xa7&n=one\rtwo&u=alice';

/** Selects `len` characters from column `col` of a line. A CRLF is one step. */
async function selectAt(line: number, col: number, len: number) {
  await t.at(line, col, TEMPLATE);
  for (let i = 0; i < len; i++) await t.key('Shift+ArrowRight');
}
async function mark(line: number, col: number, len: number) {
  await selectAt(line, col, len);
  await button('Mark selection').click();
  await t.content(TEMPLATE).focus();
}
/** Columns in BODY of the three values. */
const RAW = [2, 2] as const;
const NAME = [11, 7] as const;
const USER = [21, 5] as const;

/** Starts the attack and gives back what was posted: the template and the bytes at each position. */
async function start() {
  const before = posted.length;
  await t.page.getByRole('textbox', { name: 'Payloads, one per line' }).fill('P');
  await button('Start attack Ctrl Enter').click();
  await expect.poll(() => posted.length).toBe(before + 1);
  const spec = posted.at(-1)!;
  const template = unb64(spec.template_b64);
  return { spec, template, values: (spec.positions as [number, number][]).map(([a, b]) => template.slice(a, b)) };
}

describe('a captured request that holds a section sign', () => {
  const raw = 'POST /law HTTP/1.1\r\nHost: a\r\n\r\nlaw=\xc2\xa75&other=\xc2\xa77';
  it('has no position, and Clear markers leaves its bytes', async () => {
    await intruder(raw);
    expect(await count().textContent()).toBe('0 positions');
    await t.page.getByRole('button', { name: 'Clear markers' }).click();
    expect((await t.view(TEMPLATE)).doc).toBe('POST /law HTTP/1.1\r\nHost: a\r\n\r\nlaw=§5&other=§7');
  });
});

describe('positions', () => {
  const opened = async () => {
    await intruder(HEAD + BODY);
    await mark(3, ...RAW);
    await mark(3, ...NAME);
    await mark(3, ...USER);
    expect(await count().textContent()).toBe('3 positions');
  };

  it('are posted as byte offsets into a template that is exactly the captured bytes', async () => {
    await opened();
    const { template, values, spec } = await start();
    expect(template).toBe(HEAD + BODY);
    expect(values).toEqual(['\xff\xfe', 'one\rtwo', 'alice']);
    expect(spec.new_connection_per_request).toBe(false);
    // The highlighted spans, each with a bar at both ends.
    expect(await t.content(TEMPLATE).locator('.cm-position-open').count()).toBe(3);
    expect(await t.content(TEMPLATE).locator('.cm-position-close').count()).toBe(3);
  });

  it('move when text is typed before, grow when typed inside, and leave out what is typed after', async () => {
    await opened();
    // Before the line, and just before and just after the last value.
    await t.at(1, 7, TEMPLATE);
    await t.text('bc');
    await t.at(3, 21, TEMPLATE);
    await t.text('<');
    await t.at(3, 27, TEMPLATE);
    await t.text('>');
    await t.at(3, 13, TEMPLATE);
    await t.text('§é');
    expect(await count().textContent()).toBe('3 positions');
    const { template, values } = await start();
    expect(template).toBe((HEAD + BODY).replace('Host: a', 'Host: abc').replace('one', 'on\xc2\xa7\xc3\xa9e').replace('alice', '<alice>'));
    expect(values).toEqual(['\xff\xfe', 'on\xc2\xa7\xc3\xa9e\rtwo', 'alice']);
  });

  it('take what is typed or composed over their value', async () => {
    await opened();
    await selectAt(3, ...USER);
    await t.key('b');
    await t.key('o');
    await t.compose('に');
    await t.compose('にほ');
    await t.text('日本');
    await t.key('b');
    const { values } = await start();
    expect(values.at(-1)).toBe(Buffer.from('bo日本b').toString('latin1'));
  });

  it('take what is composed over a value of raw bytes', async () => {
    await opened();
    await selectAt(3, ...RAW);
    await t.compose('に');
    await t.compose('にほ');
    await t.text('日本');
    const { values } = await start();
    expect(values).toEqual([Buffer.from('日本').toString('latin1'), 'one\rtwo', 'alice']);
  });

  it('shrink, stay as an empty one or go when text is deleted, and undo and redo follow', async () => {
    await opened();
    // Across the start of the name: "=one" from "n=one".
    await selectAt(3, 10, 4);
    await t.key('Delete');
    // Exactly the last value.
    await selectAt(3, 17, 5);
    await t.key('Delete');
    let got = await start();
    expect(got.values).toEqual(['\xff\xfe', '\rtwo', '']);
    // Across the first value from both sides: it goes.
    await selectAt(3, 1, 4);
    await t.key('Delete');
    expect(await count().textContent()).toBe('2 positions');
    await t.key('Control+z');
    expect(await count().textContent()).toBe('3 positions');
    await t.key('Control+z');
    await t.key('Control+z');
    got = await start();
    expect([got.template, got.values]).toEqual([HEAD + BODY, ['\xff\xfe', 'one\rtwo', 'alice']]);
    await t.content(TEMPLATE).focus();
    await t.key('Control+y');
    await t.key('Control+y');
    await t.key('Control+y');
    got = await start();
    expect(got.values).toEqual(['\rtwo', '']);
  });

  it('stay where they are around pasted text, and do not come with a copy', async () => {
    await opened();
    await selectAt(3, ...USER);
    await t.key('Control+c');
    await t.at(3, 0, TEMPLATE);
    await t.key('Control+v');
    expect(await count().textContent()).toBe('3 positions');
    const { template, values } = await start();
    expect(template).toBe(HEAD + 'alice' + BODY);
    expect(values).toEqual(['\xff\xfe', 'one\rtwo', 'alice']);
  });

  it('go along with a moved line', async () => {
    await intruder('GET / HTTP/1.1\r\nA: 11\r\nB: 22\r\n\r\n');
    await mark(1, 3, 2);
    await mark(2, 3, 2);
    await t.at(2, 0, TEMPLATE);
    await t.key('Alt+ArrowUp');
    const { template, values } = await start();
    expect([template, values]).toEqual(['GET / HTTP/1.1\r\nB: 22\r\nA: 11\r\n\r\n', ['22', '11']]);
  });

  it('take a whole CRLF, refuse to overlap, can be empty, and are cleared without touching the text', async () => {
    await intruder(HEAD + 'ab');
    await mark(1, 6, 2);
    await mark(3, 1, 0);
    await mark(1, 4, 3);
    await t.page.getByText(/Positions cannot overlap/).waitFor();
    const { template, values } = await start();
    expect(values).toEqual(['a\r\n', '']);
    expect((posted.at(-1)!.positions as number[][])[1]).toEqual([template.length - 1, template.length - 1]);
    // With the cursor only, all go.
    await t.at(0, 0, TEMPLATE);
    await button('Clear markers').click();
    expect(await count().textContent()).toBe('0 positions');
    expect((await t.view(TEMPLATE)).doc).toBe(HEAD + 'ab');
    await t.content(TEMPLATE).focus();
    await t.key('Control+z');
    expect(await count().textContent()).toBe('2 positions');
  });

  it('do not come from typing a section sign', async () => {
    await intruder(HEAD + 'a=');
    await t.at(3, 2, TEMPLATE);
    await t.text('§x§');
    expect(await count().textContent()).toBe('0 positions');
  });

  it('are shown in both themes', async () => {
    await opened();
    await mark(1, 6, 1);
    await mark(3, 20, 0);
    await t.at(0, 0, TEMPLATE);
    for (const theme of ['dark', 'light']) {
      await t.page.evaluate((v) => (document.documentElement.dataset.theme = v), theme);
      if (process.env.SHOTS) await t.page.screenshot({ path: `${process.env.SHOTS}/intruder-${theme}.png` });
    }
    await t.page.evaluate(() => (document.documentElement.dataset.theme = 'dark'));
  });
});

describe('attacks', () => {
  const marked = async () => {
    await intruder(HEAD + 'u=alice');
    await mark(3, 2, 5);
  };
  afterAll(() => api('/_mock/attacks', 'POST', {}));

  it('asks for a new connection per request only when switched on', async () => {
    await marked();
    await t.page.getByRole('checkbox', { name: 'New connection per request' }).check();
    await t.page.getByText(/results never share a connection/).waitFor();
    expect((await start()).spec.new_connection_per_request).toBe(true);
    await t.page.getByRole('checkbox', { name: 'New connection per request' }).uncheck();
  });

  it('can be loaded back into the form, changed or repeated as it was', async () => {
    await marked();
    const first = (await start()).spec;
    await button('Load into form').waitFor();
    await button('Clear markers').click();
    await t.page.getByRole('textbox', { name: 'Payloads, one per line' }).fill('other');
    await button('Repeat').click();
    await expect.poll(() => posted.length).toBe(2);
    // The same attack in all but its name, which is counted up so the two can be told apart.
    expect({ ...posted[1], name: first.name }).toEqual(first);
    await button('Load into form').click();
    expect(await count().textContent()).toBe('1 position');
    expect(await t.page.getByRole('textbox', { name: 'Payloads, one per line' }).inputValue()).toBe('P');
    await button('Start attack Ctrl Enter').click();
    await expect.poll(() => posted.length).toBe(3);
    expect({ ...posted[2], name: first.name }).toEqual(first);
    const names = posted.map((p) => p.name as string);
    expect(new Set(names).size).toBe(3);
    for (const name of names) expect(name).toMatch(/^POST \/x( \(\d+\))?$/);
  });

  it('says why when payloads were not stored or nothing was', async () => {
    await api('/_mock/attacks', 'POST', { storable: 2 });
    await marked();
    await start();
    await t.page.getByText(/payloads were too large to store/).waitFor();
    expect(await button('Repeat').isDisabled()).toBe(true);
    await api('/_mock/attacks', 'POST', { forget: true });
    await intruder(HEAD);
    await t.page.getByText(/Results only/).waitFor();
    expect(await button('Load into form').count()).toBe(0);
  });

  it('shows a refused target beside its field until it is changed', async () => {
    await marked();
    const host = t.page.getByRole('textbox', { name: 'Target host' });
    const alert = t.page.locator('.target-error');
    for (const [name, message] of [['nope.lab', 'cannot resolve nope.lab'], ['bücher.lab', 'xn--']]) {
      await host.fill(name);
      await host.press('Tab');
      await start();
      await alert.filter({ hasText: message }).waitFor();
      expect(await t.page.locator('.toast').count()).toBe(0);
    }
    await host.fill('a.lab.local');
    await host.press('Tab');
    expect(await alert.count()).toBe(0);
  });
});
