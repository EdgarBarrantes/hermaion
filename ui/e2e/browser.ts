// Drives the installed Google Chrome with real input events.
import { chromium, type Browser, type CDPSession, type Page } from 'playwright-core';
import { inject } from 'vitest';
import { bytesToB64, bytesToLatin1, b64ToBytes, latin1ToBytes } from '../src/lib/bytes';

export const b64 = (latin1: string) => bytesToB64(latin1ToBytes(latin1));
export const unb64 = (s: string) => bytesToLatin1(b64ToBytes(s));
export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const APP = inject('app');

export async function api<T = unknown>(path: string, method = 'GET', body?: unknown): Promise<T> {
  const res = await fetch(APP + '/api' + path, { method, headers: { 'X-Hermaion': '1', 'Content-Type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
  if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${await res.text()}`);
  return (await res.json()) as T;
}

export type View = { from: number; to: number; anchor: number; head: number; doc: string };
/** Editors by their aria-label. */
export const EDITOR = 'Request editor';

export class Tab {
  private constructor(readonly browser: Browser, readonly page: Page, readonly cdp: CDPSession, readonly errors: string[]) {}

  static async open(): Promise<Tab> {
    const browser = await chromium.launch({ executablePath: process.env.CHROME ?? '/usr/bin/google-chrome', chromiumSandbox: true });
    const context = await browser.newContext({ viewport: { width: 1500, height: 900 } });
    await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin: APP });
    const page = await context.newPage();
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    return new Tab(browser, page, await context.newCDPSession(page), errors);
  }
  close = () => this.browser.close();

  key = (chord: string) => this.page.keyboard.press(chord);
  async keys(...chords: string[]) {
    for (const c of chords) await this.key(c);
  }
  /** Text as an input method or the on-screen keyboard commits it. */
  text = (t: string) => this.cdp.send('Input.insertText', { text: t });
  compose = (t: string) => this.cdp.send('Input.imeSetComposition', { text: t, selectionStart: t.length, selectionEnd: t.length });
  content = (label: string) => this.page.locator(`.cm-content[aria-label="${label}"]`);

  async goto(path: string) {
    await this.page.goto('about:blank');
    await this.page.goto(APP + path);
  }
  /** The real Repeater with one tab that holds `raw`. */
  async repeater(raw: string) {
    await this.page.goto('about:blank');
    await api('/repeater/tabs', 'PUT', [{ id: 1, name: 'A', target: { scheme: 'http', host: 'a.lab.local', port: 80 }, raw_b64: b64(raw), history: [] }]);
    await this.goto('/#repeater');
    await this.content(EDITOR).focus();
  }
  /** The bytes the Repeater saved, once they stop changing. */
  async saved(): Promise<string> {
    const read = async () => (await api<{ raw_b64: string }[]>('/repeater/tabs'))[0].raw_b64;
    await sleep(700);
    let last = await read();
    for (;;) {
      await sleep(150);
      const next = await read();
      if (next === last) return unb64(next);
      last = next;
    }
  }
  /** Selects a flow in History. Flows that still arrive move the list, so a click can hit the row beside it. */
  async pick(id: number) {
    for (let i = 0; i < 20; i++) {
      await this.page.locator(`[data-id="${id}"]`).click();
      if (await this.page.locator(`.sel[data-id="${id}"]`).count()) return;
    }
    throw new Error(`flow ${id} could not be selected`);
  }
  /** A captured request, open in History on the given tab of the viewer. */
  async viewer(raw: string, tab: 'raw' | 'pretty' = 'raw') {
    const { id } = await api<{ id: number }>('/send', 'POST', { target: { scheme: 'http', host: 'a.lab.local', port: 80 }, raw_b64: b64(raw), update_content_length: false, http2: false });
    await this.goto('/');
    await this.page.evaluate((t) => localStorage.setItem('hermaion.tab.view', t), tab);
    await this.goto('/');
    await this.pick(id);
    await this.content('request text').waitFor();
  }

  view = (label: string): Promise<View> =>
    this.page.evaluate((l) => {
      type Found = { cmTile: { root: { view: import('@codemirror/view').EditorView } } };
      const { state } = (document.querySelector(`.cm-content[aria-label="${l}"]`) as unknown as Found).cmTile.root.view;
      const r = state.selection.main;
      return { from: r.from, to: r.to, anchor: r.anchor, head: r.head, doc: state.sliceDoc() };
    }, label);

  /** Screen box of line n, counted from 0. */
  line = (n: number, label = EDITOR) =>
    this.content(label).evaluate((el, i) => {
      const line = el.querySelectorAll('.cm-line')[i];
      const range = document.createRange();
      range.selectNodeContents(line);
      const b = range.getBoundingClientRect();
      return { left: b.left, right: b.right, y: b.top + b.height / 2, edge: el.getBoundingClientRect().right - 4 };
    }, n);
  async clickEnd(n: number, label = EDITOR) {
    const b = await this.line(n, label);
    await this.page.mouse.click(b.right + 40, b.y);
  }
  async at(n: number, chars: number, label = EDITOR) {
    const b = await this.line(n, label);
    await this.page.mouse.click(b.left + 1, b.y);
    await this.key('Home');
    for (let i = 0; i < chars; i++) await this.key('ArrowRight');
  }
  /** Drags `len` characters from column `col` of a line to the start or the far end of another. */
  async drag(from: number, col: number, len: number, to: number, where: 'start' | 'end') {
    await this.at(from, col);
    for (let i = 0; i < len; i++) await this.key('Shift+ArrowRight');
    const b = await this.page.evaluate(() => {
      const r = getSelection()!.getRangeAt(0).getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    });
    const t = await this.line(to);
    const tx = where === 'end' ? t.right + 60 : t.left + 1;
    const { mouse } = this.page;
    await mouse.move(b.x, b.y);
    await mouse.down();
    await mouse.move(b.x + 6, b.y + 3);
    await mouse.move(b.x + 12, b.y + 8);
    await mouse.move(tx, t.y, { steps: 3 });
    await mouse.up();
  }
  /** Drops text that comes from another program. */
  async drop(text: string, n: number, where: 'start' | 'end', label = EDITOR) {
    const t = await this.line(n, label);
    const data = { items: [{ mimeType: 'text/plain', data: text }], dragOperationsMask: 1 };
    for (const type of ['dragEnter', 'dragOver', 'drop'] as const) await this.cdp.send('Input.dispatchDragEvent', { type, x: where === 'end' ? Math.min(t.edge, t.right + 60) : t.left + 1, y: t.y, data });
  }
  setClipboard = (text: string) => this.page.evaluate((t) => navigator.clipboard.writeText(t), text);
  getClipboard = () => this.page.evaluate(() => navigator.clipboard.readText());
  async replace(search: string, by: string, button: 'replace' | 'replaceAll', times = 1) {
    await this.key('Control+f');
    const panel = this.page.locator('.cm-search');
    await panel.locator('input[name=search]').fill(search);
    await panel.locator('input[name=replace]').fill(by);
    for (let i = 0; i < times; i++) await panel.locator(`button[name=${button}]`).click();
  }
}
