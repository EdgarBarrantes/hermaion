// The bounded event and list shapes: the held queue kept by steps, passed messages, clipped
// WebSocket frames, cut list texts and a socket the server closes or refuses.
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { api, sleep, Tab } from './browser';

let t: Tab;
let asked: string[] = [];
beforeAll(async () => {
  t = await Tab.open();
  t.page.on('request', (r) => {
    const url = new URL(r.url());
    if (url.pathname.startsWith('/api/')) asked.push(`${r.method()} ${url.pathname.slice(4)}`);
  });
});
const mock = <T = { queued: number; passed: number }>(name: string, body: unknown = {}) => api<T>(`/_mock/${name}`, 'POST', body);
afterAll(async () => {
  await mock('reset');
  await t?.close();
});
beforeEach(async () => {
  await mock('reset');
  asked = [];
});
afterEach(() => expect(t.errors.splice(0)).toEqual([]));

const rows = () => t.page.locator('.held-row');
const badge = () => t.page.locator('nav b');
const footer = () => t.page.locator('footer');
const queueReads = () => asked.filter((r) => r === 'GET /intercept').length;
const bodyReads = () => asked.filter((r) => /^GET \/intercept\/\d+$/.test(r)).length;

async function live(path = '/#intercept') {
  await t.goto(path);
  await footer().getByText('Live', { exact: true }).waitFor();
  await sleep(300);
}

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

describe('500 held messages', () => {
  it('stay smooth while steps stream in, without reading the queue again', async () => {
    await live();
    await mock('fill', { count: 500 });
    await expect.poll(() => badge().textContent()).toBe('500');
    await t.content('Held message').waitFor();
    const before = Number(await rows().first().getAttribute('data-held'));
    let best = Infinity;
    for (let run = 0; run < 3; run++) {
      await sleep(500);
      const ms = await longest(async () => {
        await mock('churn', { rounds: 100, ms: 10 });
        await sleep(1800);
      });
      best = Math.min(best, ms);
    }
    console.log(`longest task with 500 held and steps streaming: ${best} ms`);
    expect(best).toBeLessThan(100);
    await expect.poll(() => badge().textContent()).toBe('500');
    expect(await rows().count()).toBeLessThan(80);
    // All 300 steps of the three runs arrived and were applied.
    await expect.poll(async () => Number(await rows().first().getAttribute('data-held'))).toBe(before + 300);
    expect(queueReads()).toBe(1);
    // One message for each that came to be selected (the first of the queue), not one for all.
    expect(bodyReads()).toBeLessThan(310);
  }, 90_000);

  it('asks for a message only when it is selected', async () => {
    await live();
    await mock('fill', { count: 50 });
    await expect.poll(() => badge().textContent()).toBe('50');
    await t.content('Held message').waitFor();
    expect(bodyReads()).toBe(1);
    await rows().nth(5).click();
    await expect.poll(bodyReads).toBe(2);
  });

  it('forwards one without reading the queue again', async () => {
    await live();
    await mock('fill', { count: 20 });
    await expect.poll(() => badge().textContent()).toBe('20');
    await t.content('Held message').waitFor();
    const first = await rows().first().getAttribute('data-held');
    await t.page.getByRole('button', { name: /^Forward Ctrl/ }).click();
    await expect.poll(() => badge().textContent()).toBe('19');
    expect(await rows().first().getAttribute('data-held')).not.toBe(first);
    await sleep(500);
    expect(queueReads()).toBe(1);
  });
});

describe('a full queue', () => {
  it('says how many messages passed, on the screen and in the status bar', async () => {
    await live('/#history');
    expect(await footer().textContent()).not.toContain('passed');
    await mock('fill', { count: 503 });
    const note = '3 messages passed without being held because the queue was full';
    await footer().getByText(note).waitFor();
    await footer().getByText(note).click();
    await t.page.locator('.bar.passed', { hasText: note }).waitFor();
  });
});

describe('lost events', () => {
  it('a missing number makes one read of the queue', async () => {
    await live();
    await mock('fill', { count: 3 });
    await expect.poll(() => badge().textContent()).toBe('3');
    asked = [];
    await mock('lose', { events: 1 });
    await mock('fill', { count: 3 });
    await expect.poll(() => badge().textContent()).toBe('6');
    await sleep(500);
    expect(queueReads()).toBe(1);
  });

  it('a socket closed with 4008 comes back and reads everything again', async () => {
    await live();
    await mock('fill', { count: 2 });
    await expect.poll(() => badge().textContent()).toBe('2');
    asked = [];
    await mock('lose', { events: 100 });
    await mock('fill', { count: 3 });
    await sleep(300);
    expect(await badge().textContent()).toBe('2');
    await mock('lose', { events: 0 });
    await mock('close', { code: 4008 });
    await expect.poll(() => badge().textContent()).toBe('5');
    await footer().getByText('Live', { exact: true }).waitFor();
    expect(queueReads()).toBe(1);
    expect(asked.some((r) => r === 'GET /status')).toBe(true);
    expect(asked.some((r) => r === 'GET /flows')).toBe(true);
  });

  it.each([['closed with 4009', false], ['refused at the handshake', true]])('a socket %s says there are too many windows, and waits', async (_, refuse) => {
    await live();
    await mock('full', { on: true, refuse });
    await footer().getByText(/too many Hermaion windows open/).waitFor({ timeout: 15_000 });
    asked = [];
    await sleep(3000);
    // It asks again after ten seconds, not in a hurry.
    expect(asked.filter((r) => r === 'GET /status').length).toBe(0);
    await mock('full', { on: false });
    await footer().getByText('Live', { exact: true }).waitFor({ timeout: 15_000 });
  });
});

describe('WebSocket frames', () => {
  it('a clipped frame opens whole, a cut one says so, a note stands apart', async () => {
    const { flows } = await api<{ flows: { id: number; is_websocket: boolean; path: string }[] }>('/flows?q=room%3Dlobby');
    const flow = flows.find((f) => f.is_websocket)!;
    await live('/#history');
    await t.page.getByRole('searchbox', { name: 'Search' }).fill('room=lobby');
    await t.page.locator(`[data-id="${flow.id}"]`).click();
    const frames = t.page.locator('[aria-label="Frames"] .tr');
    await frames.first().waitFor();
    await t.page.locator('[aria-label="Frames"] .notice', { hasText: 'Hermaion: recording stopped' }).waitFor();
    await frames.filter({ hasText: 'recorded in part' }).locator('b', { hasText: 'cut' }).waitFor();
    await frames.filter({ hasText: 'recorded in part' }).click();
    await t.page.getByText(/Cut: the frame was 3,000,000 bytes and only the first 20,017 were recorded/).waitFor();
    await frames.filter({ hasText: 'reserved' }).filter({ hasText: 'other' }).waitFor();

    await mock('ws-send', { flow_id: flow.id, size: 30_000 });
    const big = frames.filter({ hasText: 'big frame' });
    await big.click();
    await expect.poll(async () => (await t.view('Frame')).doc.endsWith(' THE END')).toBe(true);
    expect((await t.view('Frame')).doc.length).toBe(30_018);
    expect(await t.page.getByText('Cut: the frame').count()).toBe(0);
  });
});

describe('a list row with a cut path', () => {
  it('copies the whole URL', async () => {
    await live('/#history');
    const { id } = await mock<{ id: number }>('long-flow');
    const row = t.page.locator(`[data-id="${id}"]`);
    await row.click();
    await t.key('u');
    await expect.poll(async () => (await t.getClipboard()).endsWith('END')).toBe(true);
    expect((await t.getClipboard()).length).toBeGreaterThan(6000);
  });
});

describe('Forward all from the command palette', () => {
  it('sends the edited message as edited, not the original', async () => {
    await live();
    await mock('fill', { count: 2 });
    await t.content('Held message').waitFor();
    await t.clickEnd(1, 'Held message');
    await t.text('EDITED');
    const sent: { url: string; body: string }[] = [];
    const see = (r: import('playwright-core').Request) => void (r.method() === 'POST' && r.url().includes('/api/intercept/') && sent.push({ url: new URL(r.url()).pathname, body: r.postData() ?? '' }));
    t.page.on('request', see);
    await t.key('Control+k');
    await t.page.getByRole('textbox', { name: 'Command' }).fill('forward all');
    await t.key('Enter');
    await expect.poll(() => sent.map((s) => s.url.replace(/\d+/, 'N'))).toEqual(['/api/intercept/N/forward', '/api/intercept/forward_all']);
    t.page.off('request', see);
    expect(Buffer.from((JSON.parse(sent[0].body) as { raw_b64: string }).raw_b64, 'base64').toString()).toContain('EDITED\r\n');
  });
});
