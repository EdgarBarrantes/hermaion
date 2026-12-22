import type { Settings } from './types';

/**
 * The body of a save. It starts from everything the server sent, so a setting this page has
 * no field for is sent back as it was and not reset to its default.
 */
export function settingsBody(received: Settings, skip: string): Settings {
  return {
    ...received,
    upstream_proxy: received.upstream_proxy?.trim() || null,
    intercept_skip_mime: skip.split(',').map((s) => s.trim()).filter(Boolean),
  };
}
