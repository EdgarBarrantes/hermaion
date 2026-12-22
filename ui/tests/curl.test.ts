import { describe, expect, it } from 'vitest';
import { toCurl } from '../src/lib/curl';
import { utf8 } from '../src/lib/bytes';

describe('copy as curl', () => {
  it('writes a command even for a host no URL parser accepts', () => {
    for (const host of ['a b', 'a<b', 'a%zz', 'fe80::1%eth0']) {
      const cmd = toCurl(utf8('GET / HTTP/1.1\r\nHost: x\r\n\r\n'), { scheme: 'http', host, port: 80 });
      expect(cmd).toContain(`-H 'Host: x'`);
    }
  });
});
