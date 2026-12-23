// Opening the testing browser, on the practice lab or on a site.
import { api } from '../lib/api';
import { app, toast } from './app.svelte';

const opened = () => toast('The browser is opening in its own window.');

/** Starts the lab unless it runs, and opens one of its pages. */
export async function openLab(path: string) {
  const lab = await api.startLab();
  if (app.status) app.status.lab = lab;
  await api.launchBrowser(`http://127.0.0.1:${lab.http}${path}`);
  opened();
}

/** `example.com` is meant as an address too. */
export const siteUrl = (typed: string) => {
  const t = typed.trim();
  return !t || /^[a-z][a-z0-9+.-]*:\/\//i.test(t) ? t : `https://${t}`;
};
export async function openSite(typed: string) {
  await api.launchBrowser(siteUrl(typed) || undefined);
  opened();
}
