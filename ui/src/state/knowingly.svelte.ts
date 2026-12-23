// Request lines the user has chosen to send as they are, for as long as the page is open.
import { SvelteSet } from 'svelte/reactivity';

export const sentKnowingly = new SvelteSet<string>();
