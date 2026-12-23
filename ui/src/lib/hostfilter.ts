// What the History host filter accepts: host, host:port, scheme://host:port, a pasted URL.
export type HostFilter = { host: string; port: number | null };

export function parseHostFilter(typed: string): HostFilter {
  let s = typed.trim().replace(/^[a-z][a-z0-9+.-]*:\/\//i, '');
  s = s.split(/[/?#]/, 1)[0];
  s = s.slice(s.lastIndexOf('@') + 1);
  // [v6]:port, host:port. A bare IPv6 address has several colons and is all host.
  const m = /^\[([^\]]*)\](?::(\d*))?$/.exec(s) ?? /^([^:]*)(?::(\d*))?$/.exec(s);
  if (!m) return { host: s, port: null };
  const port = Number(m[2]);
  return { host: m[1], port: m[2] && port <= 65535 ? port : null };
}
