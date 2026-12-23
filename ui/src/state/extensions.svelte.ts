// The extensions of the user, and what they said last.
import { api } from '../lib/api';
import type { Extension } from '../lib/types';
import { app, attempt, listen } from './app.svelte';

class Extensions {
  list = $state.raw<Extension[]>([]);
  dir = $state('');
  /** False until Hermaion has answered: an empty list then says nothing. */
  known = $state(false);
}
export const extensions = new Extensions();

let reading = false;
let again = false;
/** One request at a time: an extension that prints a lot changes the list all the time. */
export async function loadExtensions() {
  if (reading) return void (again = true);
  reading = true;
  const res = await attempt(api.extensions());
  if (res) take(res);
  reading = false;
  if (again) {
    again = false;
    void loadExtensions();
  }
}
function take(res: { dir: string; extensions: Extension[] }) {
  extensions.dir = res.dir;
  extensions.list = res.extensions;
  extensions.known = true;
}

export async function turn(name: string, enabled: boolean) {
  const res = await attempt(api.setExtension(name, enabled));
  if (res) take(res);
  else void loadExtensions();
}

listen({
  events: (batch) => app.screen === 'extensions' && batch.some((e) => e.type === 'extensions.changed') && loadExtensions(),
  resync: () => extensions.known && loadExtensions(),
});

/** What to tell an AI assistant that can work with files. */
export const request = (idea: string, dir: string) =>
  `Write a Hermaion extension that does this: ${idea.trim()}

Read ${dir}/GUIDE.md first and follow it. Put the extension in ${dir}, try it with "hermaion extension check <file>", and tell me when I can turn it on.`;

/** A file name made from what it should do. */
export function nameFor(idea: string, taken: string[]): string {
  const small = new Set(['a', 'an', 'the', 'that', 'and', 'or', 'of', 'in', 'on', 'to', 'for', 'with', 'every', 'all', 'any', 'me', 'it']);
  const words = idea.toLowerCase().normalize('NFD').replace(/[\u0300-\u036f]/g, '').match(/[a-z0-9]+/g) ?? [];
  const base = words.filter((w) => !small.has(w)).slice(0, 3).join('-').slice(0, 28).replace(/-$/, '') || 'my-extension';
  let name = base;
  for (let n = 2; taken.includes(name); n++) name = `${base}-${n}`;
  return name;
}
