// The first steps on the Start screen. They are ticked off by what really happened, not by clicks.
import type { Flow } from '../lib/types';

export const STEPS = ['browse', 'read', 'resend', 'hold', 'attack'] as const;
export type StepId = (typeof STEPS)[number];

const KEY = 'hermaion.steps';
const saved = (localStorage.getItem(KEY) ?? '').split(' ');

export const steps = $state({
  done: STEPS.filter((s) => saved.includes(s)) as StepId[],
  /** The guide above each screen. One switch for all of them. */
  guide: localStorage.getItem('hermaion.guide') !== 'off',
});

export function mark(id: StepId) {
  if (steps.done.includes(id)) return;
  steps.done = STEPS.filter((s) => s === id || steps.done.includes(s));
  localStorage.setItem(KEY, steps.done.join(' '));
}
export function restart() {
  steps.done = [];
  localStorage.removeItem(KEY);
}
export function toggleGuide() {
  steps.guide = !steps.guide;
  localStorage.setItem('hermaion.guide', steps.guide ? 'on' : 'off');
}

const BY_SOURCE: Partial<Record<Flow['source'], StepId>> = { proxy: 'browse', repeater: 'resend', intruder: 'attack' };
/** A new flow says which tool made it. */
export function sawFlow(source: Flow['source']) {
  const id = BY_SOURCE[source];
  if (id) mark(id);
}
