// Saving must not reset what this page has no field for.
import { describe, expect, it } from 'vitest';
import { settingsBody } from '../src/lib/settings';

const got = { upstream_proxy: ' ', verify_upstream_tls: false, max_body_mb: 10, intercept_skip_mime: ['css'], max_proxy_connections: 9, client_idle_timeout_s: 0, head_timeout_s: 30, connect_timeout_s: 15, response_timeout_s: 120, body_idle_timeout_s: 300, added_later: { a: 1 } };

describe('saving settings', () => {
  it('sends back every field received, unknown ones too', () => {
    expect(settingsBody(got, 'image, js,')).toEqual({ ...got, upstream_proxy: null, intercept_skip_mime: ['image', 'js'] });
  });
});
