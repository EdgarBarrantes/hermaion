// Shared UI state and the actions several screens use.
import { api } from '../lib/api';
import { connectEvents, type Connection } from '../lib/events';
import type { Attack, InterceptStep, ServerEvent, Status, Storage } from '../lib/types';
import { emptyQueue, QueueSync } from './queue';
import { mark, sawFlow } from './steps.svelte';

/** In the order of their shortcuts: Alt 0 is the first. */
export const SCREENS = [
  { id: 'start', label: 'Start' },
  { id: 'history', label: 'History' },
  { id: 'intercept', label: 'Intercept' },
  { id: 'target', label: 'Target' },
  { id: 'repeater', label: 'Repeater' },
  { id: 'intruder', label: 'Intruder' },
  { id: 'decoder', label: 'Decoder' },
  { id: 'extensions', label: 'Extensions' },
  { id: 'settings', label: 'Settings' },
] as const;
export type ScreenId = (typeof SCREENS)[number]['id'];

export type MenuItem = { label: string; key?: string; run: () => void } | 'sep';

const initial = location.hash.slice(1) as ScreenId;

export const app = $state({
  screen: (SCREENS.some((s) => s.id === initial) ? initial : 'history') as ScreenId,
  connection: 'connecting' as Connection,
  status: null as Status | null,
  /** The room the project takes, from the status and then from its event. */
  storage: null as Storage | null,
  toasts: [] as { id: number; text: string; bad: boolean }[],
  menu: null as { x: number; y: number; items: MenuItem[] } | null,
  /** A question for a line of text, or with `yes` one that is only confirmed. */
  ask: null as { title: string; value: string; yes?: string; done: (v: string | null) => void } | null,
  palette: false,
  help: false,
  light: localStorage.getItem('hermaion.theme') === 'light',
  /** Status classes of the latest flows, drawn in the status bar. */
  wire: [] as { id: number; cls: string }[],
  flowCount: 0,
});

/** The held queue. Replaced whole, never changed in place, so 500 entries stay cheap. */
class Held {
  state = $state.raw(emptyQueue());
  /** False while the queue has not been read: an empty list then says nothing. */
  known = $state(false);
}
export const held = new Held();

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

/** Asks before doing something large. `yes` names the button that does it. */
export function confirmIt(title: string, yes: string): Promise<boolean> {
  return new Promise((resolve) => {
    app.ask = { title, value: '', yes, done: (v) => ((app.ask = null), resolve(v !== null)) };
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
  localStorage.setItem('hermaion.theme', app.light ? 'light' : 'dark');
}

type Listener = { events?: (batch: ServerEvent[]) => void; resync?: () => void; opened?: () => void };
const listeners = new Set<Listener>();
export function listen(l: Listener) {
  listeners.add(l);
  return () => listeners.delete(l);
}

const queue = new QueueSync(
  () => api.intercept(),
  (s) => ((held.state = s), (held.known = queue.known)),
  (e) => toast(e instanceof Error ? e.message : String(e), true),
);
export const loadIntercept = () => queue.load();
/** Takes a message off the list once Hermaion said it is no longer held. */
export const dequeue = (id: number) => queue.remove(id);

export async function setIntercept(patch: { enabled?: boolean; responses?: boolean; scope_only?: boolean }) {
  const state = await attempt(api.setIntercept(patch));
  if (state) queue.adopt(state);
}
export const toggleIntercept = () => setIntercept({ enabled: !held.state.enabled });

let projectKnown: (name: string) => void;
/** The open project, once Hermaion has said. What this browser keeps is kept per project. */
export const project = new Promise<string>((resolve) => (projectKnown = resolve));

let settled = false;
export async function loadStatus() {
  const s = await attempt(api.status());
  projectKnown(s?.project ?? 'default');
  if (s) {
    app.status = s;
    app.storage = s.storage ?? null;
    app.flowCount = s.flows;
    if (s.flows) mark('browse');
    // An empty project opens on the Start screen, unless the user already went somewhere.
    else if (!settled && !location.hash) app.screen = 'start';
    settled = true;
  }
}

export function start(): () => void {
  loadStatus();
  let opened = false;
  return connectEvents({
    state: (s) => {
      app.connection = s;
      // The queue is read once the events are coming, so that no step falls in between. With
      // the events refused it is read anyway.
      if (s === 'closed') queue.forget();
      if ((s === 'open' && !opened) || s === 'full') queue.load();
      if (s === 'open') {
        opened = true;
        for (const l of listeners) l.opened?.();
      }
    },
    resync: () => {
      loadStatus();
      queue.restart();
      for (const l of listeners) l.resync?.();
    },
    batch: (batch) => {
      const steps: InterceptStep[] = [];
      let added = 0;
      for (const e of batch) {
        if (e.type === 'intercept.changed') steps.push(e);
        else if (e.type === 'flow.new') {
          added++;
          sawFlow(e.flow.source);
        }
        else if (e.type === 'storage.changed') app.storage = e.storage;
        else if (e.type === 'flows.cleared') {
          app.flowCount = added = 0;
          app.wire = [];
        }
      }
      queue.steps(steps);
      app.flowCount += added;
      const done = batch.flatMap((e) => (e.type === 'flow.update' && e.flow.status ? [{ id: e.flow.id, cls: 's' + Math.floor(e.flow.status / 100) }] : []));
      if (done.length) app.wire = [...app.wire, ...done].slice(-60);
      for (const l of listeners) l.events?.(batch);
    },
  });
}

export type { Attack };
