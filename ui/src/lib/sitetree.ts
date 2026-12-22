import type { SitemapHost } from './types';

export type Node = {
  key: string;
  name: string;
  depth: number;
  children: Map<string, Node>;
  count: number;
  methods: Set<string>;
  status: number | null;
  flowId: number | null;
  host: SitemapHost;
  path: string;
};

export function buildTree(hosts: SitemapHost[]): Node[] {
  const node = (key: string, name: string, depth: number, host: SitemapHost, path: string): Node => ({
    key, name, depth, host, path, children: new Map(), count: 0, methods: new Set(), status: null, flowId: null,
  });
  return [...hosts]
    .sort((a, b) => Number(b.in_scope) - Number(a.in_scope) || a.host.localeCompare(b.host) || a.port - b.port)
    .map((h) => {
      const root = node(`${h.scheme}://${h.host}:${h.port}`, h.host, 0, h, '/');
      root.count = h.count;
      for (const p of h.paths) {
        let at = root;
        const segments = p.path.split('?')[0].split('/').filter(Boolean);
        // A trailing slash is its own entry so /a and /a/ stay apart.
        if (p.path.length > 1 && p.path.endsWith('/')) segments.push('/');
        if (!segments.length) segments.push('/');
        let path = '';
        for (const [i, seg] of segments.entries()) {
          path += seg === '/' ? '/' : '/' + seg;
          let next = at.children.get(seg);
          if (!next) at.children.set(seg, (next = node(`${root.key}${path}`, seg, i + 1, h, path)));
          next.count += p.count;
          at = next;
        }
        for (const m of p.methods) at.methods.add(m);
        at.status = p.last_status;
        at.flowId = p.last_flow_id;
      }
      return root;
    });
}

export function flatten(roots: Node[], open: Set<string>): Node[] {
  const out: Node[] = [];
  const walk = (n: Node) => {
    out.push(n);
    if (open.has(n.key)) for (const c of [...n.children.values()].sort((a, b) => a.name.localeCompare(b.name))) walk(c);
  };
  roots.forEach(walk);
  return out;
}
