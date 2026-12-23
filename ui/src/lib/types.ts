// Mirrors docs/ARCHITECTURE.md. Change that file first if a shape has to change.
export type Source = 'proxy' | 'repeater' | 'intruder' | 'mcp' | 'extension';
export type Scheme = 'http' | 'https';
export type Highlight = 'red' | 'orange' | 'yellow' | 'green' | 'blue' | 'purple';

export type Flow = {
  id: number;
  ts: number;
  source: Source;
  method: string;
  scheme: Scheme;
  host: string;
  port: number;
  path: string;
  http_version: '1.0' | '1.1' | '2';
  status: number | null;
  req_len: number;
  resp_len: number | null;
  mime: string | null;
  duration_ms: number | null;
  in_scope: boolean;
  is_websocket: boolean;
  edited: boolean;
  error: string | null;
  comment: string;
  highlight: string | null;
  /** Of a send: answered on a kept connection; sent a second time because one was dead. */
  reused?: boolean;
  retried?: boolean;
};

export type Storage = { used_bytes: number; limit_bytes: number; full: boolean };

export type Message = {
  raw_b64: string;
  head_len: number;
  body_len: number;
  truncated: boolean;
  content_encoding: string | null;
  /** Whether the body in raw_b64 really was decompressed. */
  decoded: boolean;
};

export type FlowDetail = Flow & {
  request: Message;
  response: Message | null;
  original_request: Message | null;
  original_response: Message | null;
  tls: { version: string; cipher: string; verified: boolean } | null;
  remote_addr: string | null;
};

export type WsMessage = {
  id: number;
  flow_id: number;
  ts: number;
  dir: 'out' | 'in';
  opcode: 'text' | 'binary' | 'ping' | 'pong' | 'close' | 'other' | 'notice';
  /** In an event only the start of the payload. */
  data_b64: string;
  len: number;
  /** Bytes recorded: less than `len` means the frame was cut when it was recorded. */
  stored: number;
};

export type InterceptItem = {
  id: number;
  flow_id: number;
  kind: 'request' | 'response';
  summary: Flow;
  message: Message;
};

/** A queued message as listed: past a size budget it comes without its content. */
export type HeldItem = Omit<InterceptItem, 'message'> & { message: Message | null };

export type InterceptState = {
  enabled: boolean;
  responses: boolean;
  scope_only: boolean;
  /** Rises by one with every change of the queue or the switches. */
  seq: number;
  queued: number;
  /** Let through because the queue was full, since intercept was switched on. */
  passed: number;
  queue: HeldItem[];
};

/** One change of the queue, as `intercept.changed` says it. */
export type InterceptStep = Omit<InterceptState, 'queue'> & {
  added: Omit<InterceptItem, 'message'> | null;
  removed: number[];
};

export type ScopeRule = {
  enabled: boolean;
  scheme: 'any' | Scheme;
  host: string;
  port: number | null;
  path_prefix: string;
};
export type Scope = { include: ScopeRule[]; exclude: ScopeRule[] };

export type ReplaceRule = {
  id: number;
  enabled: boolean;
  comment: string;
  target: 'request_head' | 'request_body' | 'response_head' | 'response_body';
  is_regex: boolean;
  find: string;
  replace: string;
  scope_only: boolean;
};

export type Target = { scheme: Scheme; host: string; port: number };

export type AttackMode = 'sniper' | 'battering_ram' | 'pitchfork' | 'cluster_bomb';
export type Attack = {
  id: number;
  name: string;
  state: 'running' | 'paused' | 'done' | 'stopped';
  mode: AttackMode;
  target: Target;
  total: number;
  sent: number;
  created: number;
};
/** What an attack was started with: a valid body to start it again once `payload_sets` is set. */
export type AttackSetup = {
  name: string;
  target: Target;
  mode: AttackMode;
  template_b64: string;
  /** Byte offsets into the template. */
  positions: [number, number][];
  /** Null when they were too large to store. */
  payload_sets: string[][] | null;
  concurrency: number;
  delay_ms: number;
  update_content_length: boolean;
  new_connection_per_request: boolean;
};
/** `setup` is null for an attack from before setups were stored. */
export type AttackDetail = { attack: Attack; setup: AttackSetup | null; payloads_note: string | null };
export type AttackResult = {
  n: number;
  payloads: string[];
  flow_id: number;
  status: number | null;
  resp_len: number | null;
  duration_ms: number | null;
  error: string | null;
  reused?: boolean;
  retried?: boolean;
};

export type Extension = {
  name: string;
  file: string;
  language: 'javascript' | 'python' | 'other';
  description: string;
  enabled: boolean;
  state: 'off' | 'starting' | 'on' | 'failed';
  error: string | null;
  hooks: ('flow' | 'request' | 'response')[];
  tools: { name: string; description: string; input: unknown }[];
  log: { ts: number; kind: 'log' | 'flag' | 'error' | 'note'; text: string; flow_id: number | null }[];
};

export type Status = {
  version: string;
  project: string;
  proxy_addr: string;
  app_addr: string;
  intercept: { enabled: boolean; responses: boolean; queued: number };
  flows: number;
  storage?: Storage;
  ca_sha256: string;
  /** The practice lab, while it runs. */
  lab?: LabPorts | null;
};

export type LabPorts = { http: number; https: number };

export type SitemapPath = {
  path: string;
  methods: string[];
  count: number;
  last_status: number | null;
  last_flow_id: number;
};
export type SitemapHost = {
  scheme: Scheme;
  host: string;
  port: number;
  in_scope: boolean;
  count: number;
  paths: SitemapPath[];
};

export type RepeaterTab = {
  id: number;
  name: string;
  target: Target;
  raw_b64: string;
  history: number[];
  /** UI state the server only stores. Absent means on. */
  update_length?: boolean;
  /** Absent means off. */
  http2?: boolean;
};

export type Settings = {
  upstream_proxy: string | null;
  verify_upstream_tls: boolean;
  max_body_mb: number;
  record_memory_mb?: number;
  /** 0 for no limit. */
  max_project_mb?: number;
  intercept_skip_mime: string[];
  max_proxy_connections: number;
  /** Idle limits in seconds, 0 for none. */
  client_idle_timeout_s: number;
  head_timeout_s: number;
  connect_timeout_s: number;
  response_timeout_s: number;
  body_idle_timeout_s: number;
};

export type ServerEvent =
  | { type: 'flow.new' | 'flow.update'; flow: Flow }
  | { type: 'flows.cleared' }
  | { type: 'ws.message'; message: WsMessage }
  | { type: 'ws.more'; flow_id: number }
  | ({ type: 'intercept.changed' } & InterceptStep)
  | { type: 'intruder.progress'; attack: Attack; result: AttackResult | null }
  /** The fields are not in the contract yet: absent means the event says nothing about the change. */
  | { type: 'scope.changed'; origin?: 'ui' | 'mcp'; previous?: Scope; scope?: Scope }
  | { type: 'rules.changed' | 'settings.changed' | 'extensions.changed' }
  | { type: 'storage.changed'; storage: Storage };

export type FlowQuery = {
  q?: string;
  scope_only?: boolean;
  source?: Source | '';
  method?: string;
  status?: string;
  host?: string;
  mime?: string;
  search_bodies?: boolean;
  /** Not in the contract yet, so the UI leaves these out itself too. See `shownHere`. */
  port?: number;
  hide_source?: Source | '';
  /** `host:port` pairs, comma separated. */
  hide_host?: string;
};
