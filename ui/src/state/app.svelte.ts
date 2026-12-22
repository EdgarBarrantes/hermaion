// Shared UI state and the actions several screens use.
import { api } from '../lib/api';
import { connectEvents } from '../lib/events';
import type { Attack, InterceptState, ServerEvent, Status } from '../lib/types';

export const SCREENS = [
  { id: 'history', label: 'History' },
  { id: 'intercept', label: 'Intercept' },
  { id: 'target', label: 'Target' },
  { id: 'repeater', label: 'Repeater' },
  { id: 'intruder', label: 'Intruder' },
  { id: 'decoder', label: 'Decoder' },
  { id: 'settings', label: 'Settings' },
] as const;
export type ScreenId = (typeof SCREENS)[number]['id'];

export type MenuItem = { label: string; key?: string; run: () => void } | 'sep';

const initial = location.hash.slice(1) as ScreenId;

export const app = $state({
  screen: (SCREENS.some((s) => s.id === initial) ? initial : 'history') as ScreenId,
  connection: 'connecting' as 'connecting' | 'open' | 'closed',
  status: null as Status | null,
  intercept: { enabled: false, responses: false, queue: [] } as InterceptState,
  toasts: [] as { id: number; text: string; bad: boolean }[],
  menu: null as { x: number; y: number; items: MenuItem[] } | null,
  ask: null as { title: string; value: string; done: (v: string | null) => void } | null,
  palette: false,
  help: false,
  light: localStorage.getItem('hermes.theme') === 'light',
  /** Status classes of the latest flows, drawn in the status bar. */
  wire: [] as { id: number; cls: string }[],
  flowCount: 0,
});

export function go(screen: ScreenId) {
  app.screen = screen;
  history.replaceState(null, '', '#' + screen);
}

let toastId = 0;
export function toast(text: string, bad = false) {
  const id = ++toastId;
  app.toasts.push({ id, text, bad });
  setTimeout(() => {
    app.toasts = app.toasts.filter((t) => t.id !== id);
  }, bad ? 7000 : 3000);
}

/** Run an action and show its error where the user can see it. */
export async function attempt<T>(work: Promise<T>): Promise<T | undefined> {
  try {
    return await work;
  } catch (e) {
    toast(e instanceof Error ? e.message : String(e), true);
  }
}

export function ask(title: string, value = ''): Promise<string | null> {
  return new Promise((resolve) => {
    app.ask = { title, value, done: (v) => ((app.ask = null), resolve(v)) };
  });
}

export function openMenu(e: MouseEvent | { x: number; y: number }, items: MenuItem[]) {
  if ('preventDefault' in e) e.preventDefault();
  app.menu = { x: 'clientX' in e ? e.clientX : e.x, y: 'clientY' in e ? e.clientY : e.y, items };
}

export async function copy(text: string, what: string) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`Copied ${what}`);
  } catch {
    toast('The browser refused to write to the clipboard.', true);
  }
}

export function toggleTheme() {
  app.light = !app.light;
  localStorage.setItem('hermes.theme', app.light ? 'light' : 'dark');
}

type Listener = { events?: (batch: ServerEvent[]) => void; resync?: () => void; opened?: () => void };
const listeners = new Set<Listener>();
export function listen(l: Listener) {
  listeners.add(l);
  return () => listeners.delete(l);
}

let interceptSeq = 0;
export async function loadIntercept() {
  const seq = ++interceptSeq;
  const state = await attempt(api.intercept());
  // An older reply must not overwrite a newer one.
  if (state && seq === interceptSeq) app.intercept = state;
}

export async function setIntercept(patch: { enabled?: boolean; responses?: boolean; scope_only?: boolean }) {
  const state = await attempt(api.setIntercept(patch));
  if (state) {
    interceptSeq++;
    app.intercept = { ...app.intercept, ...state, ...patch };
  }
}
export const toggleIntercept = () => setIntercept({ enabled: !app.intercept.enabled });

export async function loadStatus() {
  const s = await attempt(api.status());
  if (s) {
    app.status = s;
    app.flowCount = s.flows;
  }
}

export function start(): () => void {
  loadStatus();
  loadIntercept();
  return connectEvents({
    state: (s) => {
      app.connection = s;
      if (s === 'open') for (const l of listeners) l.opened?.();
    },
    resync: () => {
      loadStatus();
      loadIntercept();
      for (const l of listeners) l.resync?.();
    },
    batch: (batch) => {
      let held = false;
      let added = 0;
      for (const e of batch) {
        if (e.type === 'intercept.changed') held = true;
        else if (e.type === 'flow.new') added++;
        else if (e.type === 'flows.cleared') {
          app.flowCount = added = 0;
          app.wire = [];
        }
      }
      if (held) loadIntercept();
      app.flowCount += added;
      const done = batch.flatMap((e) => (e.type === 'flow.update' && e.flow.status ? [{ id: e.flow.id, cls: 's' + Math.floor(e.flow.status / 100) }] : []));
      if (done.length) app.wire = [...app.wire, ...done].slice(-60);
      for (const l of listeners) l.events?.(batch);
    },
  });
}

export type { Attack };
