// Large messages: typing stays quick, and the text the editor holds back while you type is
// never lost and never lands in another tab.
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { api, b64, EDITOR, sleep, Tab, unb64 } from './browser';

let t: Tab;
beforeAll(async () => void (t = await Tab.open()));
afterAll(() => t?.close());
afterEach(() => expect(t.errors.splice(0)).toEqual([]));

const H = 'POST /x HTTP/1.1\r\nHost: a\r\nX: 1\r\n\r\n';
const typed = H.replace('Host: a', 'HoZst: a');
type Saved = { id: number; raw_b64: string }[];
const tabs = async () => (await api<Saved>('/repeater/tabs')).map((x) => unb64(x.raw_b64));
/** The longest main-thread task while `act` runs, in ms. */
async function longest(act: () => Promise<unknown>): Promise<number> {
  await t.page.evaluate(() => {
    const w = window as unknown as { long: number[]; seen?: PerformanceObserver };
    w.long = [];
    w.seen ??= new PerformanceObserver((l) => l.getEntries().forEach((e) => w.long.push(e.duration)));
    w.seen.observe({ type: 'longtask' });
  });
  await act();
  return t.page.evaluate(() => Math.max(0, ...(window as unknown as { long: number[] }).long));
}
/** Best of three, because other work loads the machine. */
async function best(run: () => Promise<number>) {
  let least = Infinity;
  for (let i = 0; i < 3 && least > 0; i++) least = Math.min(least, await run());
  return least;
}

describe('5 MB in the Repeater', () => {
  for (const [name, body] of [['short lines', 'ab cd=1\n'.repeat(650_000)], ['empty lines', '\n'.repeat(5_000_000)], ['one long line', 'ab '.repeat(1_700_000)]] as const)
    it(`finding 14: a key costs little in ${name}`, async () => {
      await t.repeater(H + body);
      await sleep(2000);
      await t.at(1, 2);
      const ms = await best(async () => {
        await sleep(2000);
        return longest(async () => {
          for (let i = 0; i < 6; i++) await t.key('a');
        });
      });
      expect(ms).toBeLessThan(150);
      await expect.poll(async () => (await tabs())[0].slice(0, 80), { timeout: 10_000 }).toMatch(/^POST \/x HTTP\/1.1\r\nHo(a{6})+st: a\r\n/);
    }, 120_000);
  it('finding 14: pasting 100,000 control characters does not freeze the page', async () => {
    await t.repeater(H + 'b');
    await t.key('Control+End');
    await t.setClipboard('\x01'.repeat(100_000));
    const ms = await best(async () => {
      await t.key('Control+a');
      return longest(() => t.key('Control+v'));
    });
    expect(ms).toBeLessThan(700);
    expect(await t.saved()).toBe('\x01'.repeat(100_000));
  });
});

describe('text held back while typing in a large message', () => {
  const big = 'x=1\n'.repeat(100_000);
  const open = async () => {
    await t.page.goto('about:blank');
    await api('/repeater/tabs', 'PUT', [1, 2].map((id) => ({ id, name: `T${id}`, target: { scheme: 'http', host: 'a.lab.local', port: 80 }, raw_b64: b64(id === 1 ? H + big : 'other'), history: [] })));
    await t.goto('/#repeater');
    await t.content(EDITOR).focus();
    await t.at(1, 2);
  };
  const cases: [string, () => Promise<unknown>][] = [
    ['a click on another tab', () => t.page.locator('.tab [role=tab]', { hasText: 'T2' }).click()],
    ['a shortcut that opens a tab', () => t.key('Alt+n')],
  ];
  for (const [name, act] of cases)
    it(`survives ${name}`, async () => {
      await open();
      await t.key('Z');
      await act();
      await sleep(1200);
      const [one, two] = await tabs();
      expect(one).toBe(typed + big);
      expect(two).toBe('other');
    });
  it('never lands in a tab that opens without the editor hearing of it', async () => {
    await open();
    await t.key('Z');
    await t.page.locator('.tab [role=tab]', { hasText: 'T2' }).evaluate((el) => (el as HTMLElement).click());
    await sleep(1200);
    expect((await tabs())[1]).toBe('other');
    expect((await t.view(EDITOR)).doc).toBe('other');
  });
  it('is sent by Ctrl+Enter', async () => {
    await open();
    await t.key('Z');
    await t.key('Control+Enter');
    await sleep(1500);
    const flows = await api<{ flows: { id: number }[] }>('/flows?limit=1');
    const sent = await api<{ request: { raw_b64: string } }>(`/flows/${flows.flows[0].id}`);
    expect(unb64(sent.request.raw_b64)).toContain('HoZst: a');
  });
});
