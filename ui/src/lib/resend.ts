// Stepping through a Repeater tab's earlier sends.
import { bytesToB64 } from './bytes';
import type { FlowDetail, RepeaterTab } from './types';

/**
 * Puts an earlier send back in the tab that asked for it. The reply is dropped when that tab
 * has closed, has stepped on or sent since, or was edited while waiting: the newer state wins.
 */
export async function restoreSend(
  id: number,
  at: number,
  now: () => { tabs: RepeaterTab[]; at: (t: RepeaterTab) => number },
  load: (flowId: number) => Promise<FlowDetail | null | undefined>,
  bytes: (d: FlowDetail) => Uint8Array,
): Promise<boolean> {
  const find = () => now().tabs.find((t) => t.id === id);
  const before = find();
  if (!before) return false;
  const { raw_b64 } = before;
  const d = await load(before.history[at]);
  const tab = find();
  if (!d || !tab || now().at(tab) !== at || tab.raw_b64 !== raw_b64) return false;
  tab.raw_b64 = bytesToB64(bytes(d));
  tab.target = { scheme: d.scheme, host: d.host, port: d.port };
  return true;
}
