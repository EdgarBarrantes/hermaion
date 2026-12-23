# Hermaion: architecture and API contract

Hermaion is a local web security testing toolkit for Linux: an intercepting proxy with history,
a repeater, an intruder, a decoder and an MCP server, in one binary. It is a learning tool for
labs and for targets the user is allowed to test.

This file is the contract between the backend, the UI and the MCP server. If code has to differ
from it, change this file in the same piece of work and say so in the report.

## Shape

One Rust process, `hermaion`, with two loopback listeners:

| Listener | Default | What |
|---|---|---|
| Proxy | `127.0.0.1:9080` | HTTP/HTTPS intercepting proxy (CONNECT, TLS interception, WebSocket) |
| App | `127.0.0.1:9081` | Embedded web UI at `/`, REST at `/api`, events at `/api/events` (WebSocket), MCP at `/mcp` |

No desktop toolkit: the UI is a web app embedded in the binary and opened in a browser
(`hermaion --open` starts Chrome in app mode). That keeps it usable over SSH with a port forward.

```
hermaion/
  Cargo.toml            the `hermaion` binary crate
  src/
    main.rs             CLI (clap), config, start up
    ca.rs               root CA (rcgen), leaf certificates cached per host
    proxy/              listener, CONNECT, TLS interception, HTTP/1.1 + h2, WebSocket relay
    intercept.rs        the queue of held messages
    app.rs, lib.rs      shared state and start up (a lib, so tests run Hermaion in process)
    exchange.rs         one request and response: recording, rules, intercept
    budget.rs           the memory bodies share while they are recorded
    model.rs, codec.rs, events.rs
    store.rs            SQLite (rusqlite, bundled), one file per project
    scope.rs            scope rules
    rules.rs            match and replace
    extensions/         extensions: the folder, one process each, `hermaion extension check`
    lab.rs              the practice lab, embedded: `hermaion learn` unpacks it and runs it with Node
    intruder.rs         attacks (runs the engine from hermaion-sender, stores results)
    api/                axum routes, events, embedded UI
    mcp.rs              MCP server over the same functions the API uses
  crates/hermaion-sender/ library, no knowledge of the app: raw request sender (bytes as given, over
                        TCP or TLS, HTTP/1.1 and h2), response reader, Content-Length update,
                        intruder position parsing and the four payload modes
  ui/                   Svelte 5 + Vite + TypeScript, built to ui/dist
  lab/                  the practice lab and its course (Node, no packages), embedded in the binary
  extensions/           the guide, the JavaScript and Python runners, starter files and examples, embedded
  install.sh            builds and installs for one user; makes an archive for other computers
  tests/                integration tests against local test servers only
```

Stack: tokio, hyper 1 (HTTP/2), rustls (ring), rcgen, rusqlite (bundled), axum, serde, clap,
rust-embed. The proxy's HTTP/1.1 and WebSocket handling is Hermaion's own code on the raw bytes, so
what was sent is what is stored and forwarded (tokio-tungstenite is used by the tests). UI: Svelte 5, Vite, TypeScript, CodeMirror 6. No telemetry, no network calls
other than the traffic the user sends.

`hermaion learn` also runs the lab: written to `lab/` in the data folder at every start, on
127.0.0.1:9082 and 9083, or on free ports if one of those is taken. It is a child process that ends
when its stdin closes, so it never outlives Hermaion. Only the lab needs Node.

Data lives in `~/.local/share/hermaion/`: `ca/` (root key and certificate, key mode 0600) and
`projects/<name>.db`. `--project <name>` picks the project, default `default`.
`--data-dir`, `--proxy-addr`, `--app-addr` override the defaults; `--allow-remote` permits a
non-loopback proxy address. `ca/` and `projects/` are set to 0700 and the files in `projects/`
to 0600 at every start. A missing, damaged or mismatched half of the CA stops the start with an
explanation: Hermaion never replaces a CA by itself.

Connections: the soft limit on open files is raised to the hard one. The proxy serves at most
`max_proxy_connections` at once (default 512, lowered to (limit - 320) / 2 when the limit on open
files is small) and answers further ones 503, or just closes them while 32 such answers are
already going out. The app listener has its own budget of 128; further ones wait. On Ctrl-C or
SIGTERM Hermaion stops accepting, gives exchanges under way 2 s, writes out the history and exits
0. Leaf certificates are made only for DNS host names and IP addresses, never wildcards (any
other name gets a TLS alert), and the last 1024 used are kept.

## Rules that are not up for change

1. **Loopback only by default.** `--allow-remote` lets the proxy listener, and only it, bind a
   non-loopback address, and prints a warning that names what is exposed (no password: an open
   proxy to the hosts this machine reaches, and writes into history and the intercept queue). The
   app listener (UI, API, MCP) refuses to bind a non-loopback address whatever the flags say: use
   an SSH port forward. A client that reaches the proxy from a non-loopback address may not reach
   loopback, link-local or the machine's own addresses through it (403, nothing recorded); with an
   upstream proxy, a name Hermaion cannot resolve is refused to such a client too.
2. **The app listener defends itself against web pages.** Any page the user opens can send
   requests to `127.0.0.1:9081`, and must neither read from it nor make it work. Every request,
   on every route, needs exactly one `Host` that is the app address (`127.0.0.1`, `localhost` or
   `[::1]`, with the port in plain digits), no `Origin` but the app's own, and no
   `Sec-Fetch-Site` but `same-origin` or `none` (so a link to Hermaion on another page answers 403:
   type the address). On top of that:

   | Route | Also needed |
   |---|---|
   | everything under `/api`, `GET` and unknown routes included | `X-Hermaion: 1` |
   | `GET /api/ca.pem`, `GET /api/ca.der` (plain downloads) | nothing |
   | `GET /api/events` (a WebSocket cannot carry custom headers) | `Sec-Fetch-Site`, when sent, is `same-origin` |
   | `/mcp` | `Content-Type: application/json` (a page would need a preflight, which fails) |
   | `GET` of the UI's files | nothing |
   | any other method anywhere else | `X-Hermaion: 1` |

   A refusal is a 403 (415 for the content type on `/mcp`). Every answer carries
   `X-Content-Type-Options: nosniff`, `Cross-Origin-Resource-Policy: same-origin` and
   `X-Frame-Options: DENY`; answers of `/api` and `/mcp` also `Cache-Control: no-store`. No CORS
   headers are ever sent. A 500 says "internal error" only; the detail is in the log.
3. **The proxy never proxies to its own app listener** and never intercepts it. On Hermaion's own
   ports every link-local address is refused, and with an upstream proxy so is a name Hermaion
   cannot resolve itself.
4. **Active tools respect scope when driven by MCP or an extension.** `send_request`, intruder attacks
   started over MCP and what an extension sends through Hermaion are refused when the target is out of scope, and refused altogether while the scope
   is empty. The UI can send anywhere (the user typed it). A path has to be in scope however a
   server may read it (`/app/..%2fadmin` is not in `/app` here), and a name is looked up only after
   the scope allowed it.
5. **Fidelity over tidiness.** Repeater, intruder and MCP sends write the bytes the user gave,
   over a plain socket (or TLS), without normalising headers. Only `Content-Length` is updated,
   and only when asked.
6. **Upstream certificates are not verified by default** (labs use self-signed ones); the flow
   records whether verification would have passed. With the `verify_upstream_tls` setting on,
   bad certificates are refused.
7. **Tests talk to localhost only.**
8. **Hermaion never sends to itself.** Repeater, intruder and MCP sends refuse the proxy and app
   listeners' own addresses (every loopback spelling of them), as the proxy does. The name is
   resolved once: the send connects to the addresses that were checked. A name without an address
   fails there (`/send`: a flow with `error`; an attack: 400), except behind an upstream proxy, which
   resolves the target itself; then the proxy's own address is the one checked and used.
9. **A send goes to its target and nowhere else.** With an upstream proxy set, every send (http
   as well as https) goes through a `CONNECT` tunnel to the target, so the request bytes cannot
   steer it to another host. A target host that is not a DNS name (ASCII letters, digits,
   `- . _`; international names as `xn--`) or an IP address is refused with a 400. One response keeps at most 1 MiB of head, interim responses and trailers together.
   Over HTTP/2 a request whose path or `Host` would be rewritten on the wire is refused, server
   push is off, and `CONNECT` is refused. The recorded request is what was really written: an
   upload cut short by an early response shows short. A body with more than 5 content codings
   is not decoded. An attack keeps at most 128 MiB of finished results waiting, which lowers
   the real concurrency when the body cap is large.

## Messages

A stored message is `head` + `body`:

- `head`: the start line and headers as bytes, in the order and case received, ending with a blank
  line. For HTTP/2 it is written in HTTP/1.1 form (`GET /path HTTP/2`, `:authority` as `Host`).
- `body`: after transfer decoding (chunked removed), before content decoding (gzip kept as is).

In JSON a message is:

```json
{ "raw_b64": "<head + body, body content-decoded when ?decode=1 (default)>",
  "head_len": 312, "body_len": 1830, "truncated": false, "content_encoding": "gzip",
  "decoded": true }
```

With `decode=1` (default) the body is decompressed (gzip, deflate, br, zstd) and the
`Content-Encoding` header stays in the head as received. `decoded` says whether the body in
`raw_b64` really was decompressed (false when decoding failed, was skipped or was not asked for,
and when a complete body would decode to more than 64 MiB: a part is never shown as the whole). Bodies over 10 MB are stored up to the
limit and marked `truncated`.

What the proxy changes on its own, and nothing else:

- The request line of a plain proxy request is rewritten from absolute-form to origin-form, and
  `Proxy-Connection` / `Proxy-Authorization` are removed; the stored head is what was sent.
- `Expect: 100-continue` is answered by Hermaion itself (the header is still forwarded).
- Chunk boundaries and chunk extensions are not kept; the body is re-chunked.
- HTTP/2 (both sides; offered to the client only when the server chose it): header names are
  lowercase, repeated headers are grouped by name, `Cookie` lines are joined with `; `, and the
  stored request starts with a `Host` line made from `:authority`.

`body_len` in a message is the length of the body inside `raw_b64` (decoded when decoded);
`Flow.req_len` / `resp_len` are the full lengths seen on the wire, also when truncated.

In a CONNECT tunnel TLS is intercepted; a payload that starts like an HTTP request (browsers do
this for `ws://`) is handled as HTTP; anything else is relayed untouched and not recorded. A
client that rejects the certificate (a TLS alert `unknown_ca`, `bad_certificate` or
`certificate_unknown`) leaves a `CONNECT` flow whose `error` asks whether the Hermaion CA is trusted.
Any other handshake failure leaves one with the plain reason, and a client that just closes the
connection before its first request, as browsers do with spare ones, leaves nothing.

## Types

```ts
type Flow = {
  id: number;            // rising, per project
  ts: number;            // ms since epoch, request start
  source: "proxy" | "repeater" | "intruder" | "mcp" | "extension";
  method: string; scheme: "http" | "https"; host: string; port: number;
  path: string;          // path and query
  http_version: "1.0" | "1.1" | "2";
  status: number | null; // null while pending or on error
  req_len: number; resp_len: number | null;   // body lengths
  mime: string | null;   // short: html, json, js, css, image, xml, text, binary, ...
  duration_ms: number | null;
  in_scope: boolean;
  is_websocket: boolean;
  edited: boolean;       // changed by intercept or a rule
  error: string | null;  // connect/TLS/timeout error text; a text starting with "note: " is no
                         // failure: the exchange completed (status is set) and this is worth knowing
  comment: string; highlight: string | null;  // highlight: red|orange|yellow|green|blue|purple
  reused: boolean;       // of a send: answered on a connection that had carried an earlier request
  retried: boolean;      // of a send: sent twice, as a kept connection was dead (the server may have
                         // seen it twice). Both are false for the proxy's flows and for old ones
};

type FlowDetail = Flow & {
  request: Message; response: Message | null;
  original_request: Message | null;   // present when edited
  original_response: Message | null;
  tls: { version: string; cipher: string; verified: boolean } | null;
  remote_addr: string | null;
};

type WsMessage = { id: number; flow_id: number; ts: number; dir: "out" | "in";
                   opcode: "text" | "binary" | "ping" | "pong" | "close"
                         | "other"      // a reserved opcode (3-7, 11-15)
                         | "notice";    // text by Hermaion about the recording, never on the wire
                   data_b64: string;    // the recorded payload; in an event its first 4096 bytes
                   len: number;         // true payload length, inflated
                   stored: number };    // bytes recorded: less than len = cut when recorded

type InterceptItem = { id: number; flow_id: number; kind: "request" | "response";
                       summary: Flow; message: Message };
type InterceptState = { enabled: boolean; responses: boolean; scope_only: boolean;
                        seq: number;    // number of the last event in here, see Events
                        queued: number; // held now
                        passed: number; // let through because the queue was full, since switched on
                        queue: (InterceptItem | InterceptItem & { message: null })[] };  // oldest first

type ScopeRule = { enabled: boolean; scheme: "any" | "http" | "https";
                   host: string;       // glob: *.example.com, exact host, or /regex/
                   port: number | null; path_prefix: string };   // see "Scope rules" below
type Scope = { include: ScopeRule[]; exclude: ScopeRule[] };  // empty include = nothing in scope

type ReplaceRule = { id: number; enabled: boolean; comment: string;
                     target: "request_head" | "request_body" | "response_head" | "response_body";
                     is_regex: boolean; find: string; replace: string; scope_only: boolean };

type Target = { scheme: "http" | "https"; host: string; port: number };

type Attack = { id: number; name: string; state: "running" | "paused" | "done" | "stopped";
                mode: "sniper" | "battering_ram" | "pitchfork" | "cluster_bomb";
                target: Target; total: number; sent: number; created: number };
type AttackResult = { n: number; payloads: string[]; flow_id: number; status: number | null;
                      resp_len: number | null; duration_ms: number | null; error: string | null;
                      reused: boolean; retried: boolean };   // as in Flow

type Extension = { name: string; file: string; language: "javascript" | "python" | "other";
                   description: string;        // the first comment of the file
                   enabled: boolean; state: "off" | "starting" | "on" | "failed"; error: string | null;
                   hooks: ("flow" | "request" | "response")[];   // these and tools: while it is on
                   tools: { name: string; description: string; input: object }[];   // input: JSON Schema
                   log: { ts: number; kind: "log" | "flag" | "error" | "note"; text: string;
                          flow_id: number | null }[] };          // the latest 200

type Storage = { used_bytes: number;    // in use in the project's database file
                 limit_bytes: number;   // the setting max_project_mb; 0 = no limit
                 full: boolean };       // bodies are not stored now, see "A full project"
```

### Scope rules

A request is in scope when an enabled include covers it and no enabled exclude does. What cannot
be read (a host that is no host name, a path that is not a path) is not covered by an include
and is covered by an exclude.

Host, the same for include and exclude. Both sides are first put in one spelling: lower case,
no IPv6 brackets, one trailing dot dropped, international names in punycode (`xn--`), addresses
in their usual form (`127.1`, `0x7f000001` and `[::ffff:127.0.0.1]` are `127.0.0.1`). Then:

- `*` is any run of characters (dots too), `?` one character. `/regex/` is case-insensitive and
  is compared with the punycode form. All three cover the whole host: `/lab\.test/` does not
  match `lab.test.evil.net` (write `/.*lab\.test.*/` for that).
- An exclude with an empty host is for every host. An include with an empty host is an
  unfinished rule and covers nothing; `*` is every host.
- `lab.test:8080` in the host field sets the port. No port is every port. A request without a
  port has the default one of its scheme (80, 443).
- Names in scripts or with characters that need the Unicode mapping tables (combining marks,
  full-width letters) are refused with a 400: write their `xn--` form.

Path of an include. The query is cut off; the path is split at `/`; each segment is
percent-decoded once (an encoded slash stays inside its segment); empty segments and `.` are
dropped and `..` removes the segment before it. The rule's prefix is read the same way (a missing
first `/` is added, a last one means nothing) and has to equal the first segments, in the same
case: `/app` covers `/app`, `/app/x`, `//app`, `/%61pp` and not `/application`, `/App` or
`/app/../admin`. An empty prefix or `/` covers everything, `*` included.

Path of an exclude. Anything some server could take for a path at or below the prefix is
covered. All of these are tried, in every combination: up to 5 more layers of percent-decoding;
`\` as a separator or not; a decoded `?` or `#` as the end of the path or not; `;x` as a parameter
or as part of the name; `//` as one separator or as an empty segment that `..` removes. The compare
ignores case, dots and spaces at the end of a name, and what follows a NUL. A path that enters the
folder and leaves it again (`/admin/../x`) counts. A path over 8 KiB, or with more layers of
encoding, is covered by every exclude that has a path. Not looked at: overlong UTF-8, `%u002f`.

`PUT /scope` answers 400 for a rule that means nothing: an unknown scheme, a host that is a URL,
two different ports, a `?` or `#` in the prefix, a bad regex. Such a rule in a project from before
this check covers nothing as an include and everything as an exclude.

## REST

All under `/api`, JSON in and out, errors as `{ "error": "text" }` with a 4xx/5xx status.

| Method and path | Body or query | Returns |
|---|---|---|
| GET `/status` | | `{ version, project, proxy_addr, app_addr, intercept: {enabled, responses, queued}, flows, storage: Storage, ca_sha256, lab: { http, https } or null }` (`lab`: the ports of the practice lab while it runs) |
| GET `/flows` | `limit` (default 200, max 1000), `before_id`, `after_id`, `q`, `scope_only`, `source`, `method`, `status` (`200`, `4xx`), `host`, `mime`, `search_bodies` | `{ flows: Flow[], total }` newest first |
| GET `/flows/{id}` | `decode` | `FlowDetail` |
| PATCH `/flows/{id}` | `{ comment?, highlight? }` | `Flow` |
| DELETE `/flows` | `ids` (optional list; none = all) | `{ deleted }`: how many were in the database |
| GET `/flows/{id}/ws` | `after_id`, `limit` (default 500, max 5000) | `{ messages: WsMessage[], more: boolean }` in id order |
| GET `/sitemap` | `scope_only` | `{ hosts: [{ scheme, host, port, in_scope, count, paths: [{ path, methods, count, last_status, last_flow_id }] }] }` |
| GET `/intercept` | `bodies` (default 1; 0 = every `message` is `null`) | `InterceptState` |
| GET `/intercept/{id}` | | `InterceptItem`, always with its message; 404 when no longer held |
| PUT `/intercept` | `{ enabled?, responses?, scope_only? }`; `bodies` in the query as for GET | same as GET |
| POST `/intercept/{id}/forward` | `{ raw_b64? }` (edited message, sent exactly as given: the UI has already fixed `Content-Length` and removed `Content-Encoding` if it edited a decoded body; absent = as is) | `{ ok }` |
| POST `/intercept/{id}/drop` | | `{ ok }` |
| POST `/intercept/forward_all` | | `{ forwarded }` |
| GET, PUT `/scope` | `Scope` | `Scope` |
| GET, PUT `/rules` | `ReplaceRule[]` | `ReplaceRule[]` |
| POST `/send` | `{ target: Target, raw_b64, update_content_length (default true), http2 (default false), timeout_ms (default 30000), source? }` | `FlowDetail` |
| GET, PUT `/repeater/tabs` | `[{ id, name, target, raw_b64, history: number[] }]` (opaque UI state, stored per project) | same |
| POST `/intruder/attacks` | `{ name, target, template_b64, positions?: [number, number][], mode, payload_sets: string[][], concurrency (1-50, default 5), delay_ms, update_content_length, new_connection_per_request (default false) }` | `Attack` |
| GET `/intruder/attacks` | | `Attack[]` |
| GET `/intruder/attacks/{id}` | | `{ attack: Attack, setup: AttackSetup \| null, payloads_note: string \| null }`, see "Reopening an attack" |
| GET `/intruder/attacks/{id}/results` | `after_n`, `limit` | `{ attack: Attack, results: AttackResult[] }` |
| POST `/intruder/attacks/{id}/{pause,resume,stop}` | | `Attack` |
| DELETE `/intruder/attacks/{id}` | | `{ ok }` |
| GET `/ca.pem`, `/ca.der` | | the root certificate (never the key) |
| POST `/browser/launch` | `{ url? }` | `{ ok, pid }` Chrome with its own profile, the proxy set, the CA trusted for that profile only |
| POST `/lab/start` | | `{ http, https }`: the ports of the practice lab, started unless it runs. 409 with what to install when Node.js is missing |
| GET `/extensions` | | `{ dir, extensions: Extension[] }` |
| PUT `/extensions/{name}` | `{ enabled }` | same as GET. Turning on one that failed starts it again |
| POST `/extensions` | `{ name, language, idea? }` | `{ file }`: made from a starter file, turned off. 409 with the reason when it cannot be |
| GET, PUT `/settings` | `{ upstream_proxy, verify_upstream_tls, max_body_mb (0-512, default 10), record_memory_mb (1-65536, default 256), max_project_mb (default 4096, 0 = no limit), intercept_skip_mime: string[], max_proxy_connections (1-65536, default 512), client_idle_timeout_s (120), head_timeout_s (30), connect_timeout_s (15), response_timeout_s (120), body_idle_timeout_s (300) }` (the five timeouts are in seconds, 0 = no limit, see "Timeouts") | same |

Intruder template: positions are given in one of two ways.

- **By offset** (what a client should use): `positions` is a list of `[start, end]` pairs, byte
  offsets into the decoded `template_b64`, 0-based, `end` exclusive. They are bytes of the request,
  not characters or UTF-16 units. The list is in rising order and positions do not overlap: each
  `start` is at or after the `end` before it, `start <= end <=` the template's length. Positions may
  touch, and an empty one (`start == end`) inserts there. Anything else, an empty list included, is
  a 400. The template is taken literally: the bytes `C2 A7` in it are data and are sent.
- **By marker**, when `positions` is absent or `null`: each position is between a pair of `§` (UTF-8
  `C2 A7`), as in `user=§name§&pass=§pw§`. The markers are not sent. Every `C2 A7` counts as a marker, so
  a request that has one of its own cannot be written this way.

The bytes `template[start..end]` are the original value, which sniper leaves in the positions it is
not testing. Position i is the i-th in the list. Modes: sniper (one set, each position in turn), battering ram (one set,
same payload in all positions), pitchfork (set i for position i, in step, stops at the shortest
set), cluster bomb (every combination, last set varies fastest). Sniper and battering ram take
exactly one payload set; the other two take one per position. Payloads go in raw (no encoding).
`n` is the order requests were planned in, and results are delivered in that order.

"Update Content-Length" replaces the value of the first `Content-Length` header, adds one when
there is a body (or the method is POST/PUT/PATCH) and none exists, and never touches a request
that has `Transfer-Encoding`, nor one whose first `Content-Length` is folded over several lines.
Nothing else in the request changes.

Attacks store at most 1 MB of each response body. The `ts` of an attack's flow is when that request
was started.

Connections of an attack: kept open and used for several requests (at most `concurrency` of them),
but only between requests and responses that can be framed in one way; anything ambiguous gets a
connection of its own. A kept connection that turns out to be dead before any answer is replaced and
that request sent again, so a server may see it twice (`retried` on the result and its flow; `reused`
when the answer came over a kept connection). `new_connection_per_request: true` opens
one for every request and never repeats one: for request smuggling and other work on how a server
treats connections, and for limits per connection. `/send` and MCP `send_request` always open their own.

**Reopening an attack.** `GET /intruder/attacks/{id}` returns what the attack was started with:

```ts
type AttackSetup = {              // a valid body for POST /intruder/attacks once payload_sets is set
  name: string; target: Target; mode: Attack["mode"];
  template_b64: string;           // never with markers
  positions: [number, number][];  // always there, also when the attack was started with markers
  payload_sets: string[][] | null;
  concurrency: number; delay_ms: number;
  update_content_length: boolean; new_connection_per_request: boolean;
};
```

- To repeat an attack, post `setup` back unchanged. It starts a new attack with a new id.
- `payload_sets` is `null` when the payloads were more than 5 MiB (as JSON). `payloads_note` then says
  so in words to show the user, and the user has to give payloads again: posting `null` is refused.
  Otherwise `payloads_note` is `null`.
- `setup` is `null` for an attack from before setups were stored. Its results are still there.
- 404 when there is no such attack. The setup is deleted with the attack.

Details of the history, intercept and settings routes:

- `/flows`: `total` counts the flows matching the filters, ignoring `limit`, `before_id` and
  `after_id`. `host` and `mime` match exactly. `q` is a case-insensitive substring of method, URL,
  status, mime and comment; with `search_bodies=1` also of the decoded request and response.
  One such search runs at a time. It is stopped when its client goes away and after 30 s, with a
  503 that says so; a search that waits 10 s for another one also gets a 503.
  `in_scope` follows the current scope: changing the scope updates the stored flows.
- Flags in queries take `1`/`0` or `true`/`false`. `DELETE /flows` takes `?ids=1,2` or
  `{ "ids": [1,2] }`.
- `GET /intercept` includes messages, oldest first, until 16 MiB have been shown; the items after
  that (with `bodies=0`: all) have `message: null` and are read with `GET /intercept/{id}`. A client
  that shows a list and opens one message at a time should use `bodies=0`. A forwarded `raw_b64` equal to the shown
  message means "as is". An edited one is sent exactly as given (rule 5): the backend does not
  touch `Content-Length`, `Content-Encoding`, line endings or a missing blank line. The UI has
  already made those changes where the user asked for them. Not held: mimes in `intercept_skip_mime` (requests are judged by
  the file extension), `text/event-stream` responses, bodies over 64 MB.
- A dropped message is answered to the client with a 502, and the flow's `error` says so.
- `PUT /scope`, `/rules`, `/settings` replace the whole value; absent settings fields return to
  their defaults. A rule with `id` 0 or none gets one. Body rules see the decoded response body.
  A response that decodes to more than 64 MiB, or cannot be decoded, skips them and reaches the
  client byte for byte; the flow's `error` then starts with `note: `.
- WebSocket fragments are recorded as one message; `permessage-deflate` is inflated for the
  record only. Frames are relayed whole and untouched whatever is recorded of them.
- `/flows/{id}/ws` ends an answer early once it holds 16 MiB of payload, so a short page is not
  the last one: go on while `more` is true, with `after_id` = the last id received. One message in
  full: `after_id=<its id - 1>&limit=1`.
- Texts of a `Flow` (method, host, path, mime, error, comment) are cut to 4096 bytes in `/flows`, in
  events and in every `summary` of `GET /intercept`, and then end in `…`. `/flows/{id}` and
  `/intercept/{id}` have them whole.
- Reads show everything recorded before them, unless the disk is more than 250 ms behind: then
  they show what is there and events bring the rest. `/flows/{id}` waits when the flow is not
  complete yet. Comments, highlights, rules and settings are written ahead of queued traffic.
  `DELETE /flows` and `PUT /scope` too: they change what is on disk at once, and what is still queued
  on its way in, so the result is as if they had waited. A flow that was queued when the history was
  cleared never appears, and is not in the count `deleted`.
- **A full project.** When storing a body would take the database over `max_project_mb`, that body
  and all after it are left out: the message has its head, `truncated: true` and no body
  (`Flow.resp_len` is still the true length), WebSocket messages have `stored: 0`. Flows, heads and
  everything else are stored, and the proxy is not affected. Bodies are stored again once a
  twentieth of the limit has been freed (delete flows) or the setting was changed; those left out do
  not come back. `storage` in `/status` and the event `storage.changed` tell. The size is that of the
  pages in use; the file itself does not shrink after a deletion, its free pages are used again. The
  write-ahead log beside it (usually up to 64 MiB) is not counted.

## Events

`GET /api/events` upgrades to a WebSocket. Server to client, one JSON object per text frame:

```ts
{ type: "flow.new" | "flow.update"; flow: Flow }
{ type: "flows.cleared" }
{ type: "ws.message"; message: WsMessage }        // data_b64: at most the first 4096 bytes
{ type: "ws.more"; flow_id: number }
{ type: "intercept.changed"; enabled: boolean; responses: boolean; scope_only: boolean;
  seq: number; queued: number; passed: number;
  added: { id: number; flow_id: number; kind: "request" | "response"; summary: Flow } | null;
  removed: number[] }
{ type: "intruder.progress"; attack: Attack; result: AttackResult | null }
{ type: "scope.changed" | "rules.changed" | "settings.changed" | "extensions.changed" }
{ type: "storage.changed"; storage: Storage }     // the project became full, or is no longer
```

Events are flushed at most every 50 ms (sooner when 1 MiB is waiting), updates to one flow
collapsing into the latest, so a busy page does not flood the UI. An event is sent after what it
announces was committed, in order. `flows.cleared` follows any deletion (reload the list).
Events carry previews, never bodies. In `intruder.progress` the payloads of a result are cut (ending in
`…`) so that together they stay within 4096 bytes; the results route has them whole.

**`ws.message`** has the start of the payload. The whole recorded payload is there when the
decoded `data_b64` is `stored` bytes long; otherwise read it with
`GET /flows/{id}/ws?after_id=<id - 1>&limit=1` when it is wanted.

**`ws.more`**: messages of this flow were recorded and not announced one by one, because more than
256 messages or 512 KiB of previews came within 100 ms (all WebSockets together). On this event
fetch `/flows/{flow_id}/ws` after the last id held, until `more` is false, and put `ws.message`
events that arrive meanwhile after what was fetched, skipping ids already there. Handle events in
order: messages after a `ws.more` must not be appended before that fetch, or there is a gap.

**`intercept.changed`** is one step, not the queue: at most one item in `added`, the ids that left in
`removed`. Every one of these events has a `seq` one higher than the one before it, whatever it says:
also when only a switch or `passed` changed (`added: null`, `removed: []`). `seq` in an
`InterceptState` is that of the last event it includes. So a client that holds a state with `seq` S
does this with an event, and needs no other rule:

1. `seq` <= S: it is in the state already. Ignore it.
2. `seq` = S + 1: put `added`, when not null, at the end of `queue`; take the ids in `removed` out;
   copy `enabled`, `responses`, `scope_only`, `seq`, `queued` and `passed`.
3. `seq` > S + 1: a step is missing. Load the state again, see below; do not apply the event.

Loading the state, at the start and in case 3:

1. Have the event socket open first. A state read before that can miss a step without a trace.
2. From now on keep the events instead of applying them, the one that led here included.
3. Get `GET /intercept?bodies=0` and replace the whole state with the answer.
4. Apply the kept events in order by the three rules above. One of them may ask for another load.

`PUT /intercept` answers with a state too. Take it only when its `seq` is not below S; the
event of the change comes anyway, so ignoring the answer is fine.

**`seq` starts over when Hermaion restarts**, and so do the ids of held items. When the socket closes, for
whatever reason, forget the state and its `seq`, reconnect and load as at the start: a number
from the old connection must never be compared with one from the new.

An added item has no `message`; it comes from `GET /intercept/{id}` when it is opened (404: it has left
the queue). `tests/events.rs` has a client that follows exactly these rules, checked against random
steps with lost events and late answers.

**Falling behind.** A subscriber is disconnected when more than 4 MiB of events wait for it (close code
4008, reason "events were lost: reload") or when it does not accept an event for 5 s (the connection
is cut, no close frame can reach it). It should reconnect and reload everything it shows. A
subscriber may send messages of up to 4 KiB; they are ignored.

**Too many.** At most 32 subscribers are connected. The next one is accepted and closed at once with
code 4009, reason "too many subscribers", because a page cannot see the status of a refused handshake.
It should say so (another tab or window has to be closed) and try again slowly, not at once. It got
no events; no state is lost by it.

| Close code | Meaning | What to do |
|---|---|---|
| 4008 | the subscriber was too slow, events were lost | reconnect now, reload everything |
| 4009 | 32 subscribers are connected already | tell the user, retry after some seconds |
| any other, or none | Hermaion stopped, or the connection broke | reconnect with a growing delay, reload everything |

## Limits

What a page or a server can make Hermaion hold or store, and what happens at the limit. Traffic is
always relayed whole; only the record is cut, and says so.

| What | Limit | Then |
|---|---|---|
| Waiting to be written to disk | 64 MiB | a proxied request waits before it is sent, a response before it is passed on; other connections go on |
| The same, for WebSocket messages | 16 MiB in the whole queue | that WebSocket is relayed no faster than it is written; plain requests go on |
| The same, hard limit | 256 MiB | bodies are left out, the message is `truncated`, one warning in the log |
| One WebSocket message | 1 MiB recorded | the rest is counted: `stored` < `len` |
| One WebSocket connection | 64 MiB recorded (each message counts 128 bytes extra), or 1 GiB inflated | a `notice` message, nothing more is recorded, relayed as before; at the end a second `notice` with the bytes not recorded |
| Compressed WebSocket messages recorded at more than 32 times their wire size | 1 GiB of excess, all connections since the start | such a message is recorded up to 32 times its wire size |
| Bodies on their way through the proxy, all exchanges together | `record_memory_mb` (256 MiB) | the newest exchange that holds more than 64 KiB stops recording: `truncated`, at most 64 KiB or what it had, `error` starts with `note: not recorded whole`. An eighth is kept for bodies up to 64 KiB. Bodies held for Intercept or a body rule are not in it |
| A project on disk | `max_project_mb` (4 GiB) | bodies are left out, see "A full project" |
| Held messages | 500, or 64 MiB (a single larger one is held) | new ones pass as if intercept were off; `passed` counts them |
| Messages in `GET /intercept` | 16 MiB shown | `message: null` |
| Texts of a flow in lists, events and `summary` in `GET /intercept` | 4096 bytes each | cut, ending in `…` |
| Payload in `GET /flows/{id}/ws` | 16 MiB per answer | `more: true` |
| Body shown to an extension | 8 MiB, decoded | it gets no body and cannot change it |
| Waiting for one extension | 64 MiB, or 1000 calls | flows are skipped and counted in its log; messages go on unchanged |
| An extension's answer to `request` or `response` | 5 s | the message goes on unchanged; three in a row stop the extension |
| An extension's answer to `flow`, to a tool | 60 s, 120 s | an error in its log |
| One line from an extension | 32 MiB | it is stopped |
| Events waiting for one subscriber | 4 MiB, 5 s | disconnected |
| Event subscribers | 32 | closed with code 4009 |

## Framing, timeouts and Hermaion's own answers

The proxy must never give bytes to the wrong request or host, must hang on nobody, and must send
what the user edited. The full reasoning is at the top of `src/proxy/h1.rs`.

### Where a message ends

Heads are forwarded byte for byte; bodies are read by Hermaion's own view of where they end, so
that view must never differ from what a peer makes of the same bytes.

1. One reading, the most lenient: framing headers are found the way the most forgiving peer
   would find them (a line ends at CRLF, bare LF or bare CR; whitespace around a name and folded
   lines count). No peer sees a `Content-Length` or a `chunked` that Hermaion missed.
2. Odd framing is forwarded unchanged and no connection is reused after it. Odd means: a bare LF
   or CR, a folded line, a name not directly before its colon, a line without a colon, a
   `Transfer-Encoding` that is not the one word `chunked`, or a `Transfer-Encoding` beside a
   `Content-Length`. An odd request goes out as it came (`chunked` is taken over a length, a
   length over nothing), one response is read, then both connections are closed. An odd response
   is delivered by the reading that ends first, then the client connection is closed. A response
   read until the server closes always closes the client connection.
3. Refused, because no reading is safe: a `Content-Length` that is not plain digits or two that
   differ; a chunked body that is not well formed (Hermaion decodes chunks, so it cannot pass
   malformed ones on); a response with a length beside a `chunked` that not every client would
   read as chunked; a 101 to a request that asked for no upgrade. To send such things on purpose,
   edit the request in Intercept or use Repeater: both write raw bytes.

A status line counts only with a code of exactly three digits. A client that closes its sending
side after a request still gets the response (a half-close is not "gone"). The exception is a
request held in Intercept from a keep-alive client: there the end of input means the client left,
and the item leaves the queue.

Only GET, HEAD, OPTIONS and TRACE are sent a second time when a reused server connection dies,
and only once. A reused connection is checked for a close before anything is written; if another
method fails after that, the answer is a 502 that says the request was not sent again.

### Intercept forward

An edited message is written exactly as given: no header added or corrected, no line ending
changed, no transfer coding applied whatever the head says, and it is stored as given. (With an
upstream proxy, a plain HTTP request line is still made absolute-form, which that proxy needs.)
Hermaion reads the result the lenient way only to decide what happens next: unless it is plainly
framed (clean head, body exactly as long as the head says), the connection it went to is closed
after the exchange. Over HTTP/2 the head is turned into fields, and one that cannot be is left
out (response) or fails the flow (request).

The editors do the framing before they send. The UI updates `Content-Length` and removes
`Content-Encoding` from a body it showed decoded. The MCP tool `intercept_forward` does the same
for text given as `raw`: CRLF in a head written with bare line ends, `Content-Length` for the
body as written, `Content-Length` in place of `Transfer-Encoding: chunked` unless the body was
written in chunks, no `Content-Encoding` on a body that was shown decoded. `raw_b64` is sent byte
for byte.

### Timeouts

Settings, in seconds, 0 for none. Each ends the wait with a flow whose `error` is
`timed out <doing what> (limit N s)`.

| Setting | Default | The wait it limits | Then |
|---|---|---|---|
| `head_timeout_s` | 30 | a new connection's first bytes, a request head once begun, a TLS handshake with the client, an HTTP/2 connection that never carried a request | 408, or closed if nothing was said |
| `client_idle_timeout_s` | 120 | the next request on a kept connection (HTTP/2: with no stream under way) | closed |
| `connect_timeout_s` | 15 | each of: TCP connect, the upstream proxy's answer to CONNECT, the TLS handshake with the server | 504 |
| `response_timeout_s` | 120 | the response head, counted from the end of the upload | 504 |
| `body_idle_timeout_s` | 300 | silence in a body in either direction, and a peer that stops reading (time between pieces, not the total) | 408 for a request body; a response under way is cut and the flow fails |

The same limits hold over HTTP/2, per stream: giving up resets the stream and leaves the
connection to the others. Upgraded connections (WebSocket) and tunnels to hosts that are not
intercepted have no idle limit once they carry data.

The app listener (UI, API, MCP) closes a connection that sends nothing for `head_timeout_s`, and
one that is idle between requests or stops part way through a request head for
`client_idle_timeout_s`. A request being answered is never timed, however long the answer takes,
and neither is a WebSocket (`/api/events`).

### Hermaion's own answers

Every answer Hermaion makes itself has `X-Hermaion-Error: 1` and a `text/plain` body starting with
`Hermaion: `, and the flow, where there is one, carries the reason in `error`.

| Status | When |
|---|---|
| 400 | request framing that cannot be read: an unreadable `Content-Length`, malformed chunks, a body that cannot be read |
| 403 | the target is one of Hermaion's own listeners (also behind an upstream proxy, also by another name for this machine) |
| 408 | the client stalled in a request head or body |
| 431 | a request head over 256 KiB |
| 502 | connecting failed, the server closed without a response, the response was refused (rule 3 above), dropped in Intercept, or the request was not sent a second time |
| 503 | over `max_proxy_connections` |
| 504 | connecting, or the wait for the response head, timed out |

## Extensions

`extensions/GUIDE.md` is the contract with their authors, the protocol included. What it does not say:

- Each runs as its own process in its own process group, with the runner of its language (`extension-host/`
  in the data folder) or by itself, in the folder of its file. It is killed with its group when it is turned
  off, reloaded, breaks a limit or Hermaion stops. A runner also ends when its stdin closes.
- There is no sandbox. The user turns each one on; neither MCP nor a new file can. The names of those
  turned on are kept in the project (`extensions`). A file that was deleted is turned off.
- The folder is looked at every 500 ms. A changed file is loaded once it stayed the same for one look. In a
  folder only files of code count, so an extension can keep data beside its `main`.
- Order for a message: rules, extensions by name, Intercept. While one has `request` or `response`, such
  bodies are held whole as for a body rule, with the same exceptions (event streams, over 64 MiB): then it is called
  without a body and can change the head.
- A changed head has to be a whole head with a readable first line, or it is ignored. A changed body goes
  out uncompressed with its `Content-Length`. A response without a body cannot get one.
- `flow` is called once per flow, when it has finished, for all sources but `extension`.
- A flag adds `name: text` to the comment, and sets the highlight unless a stronger one is there
  (red, orange, yellow, green, blue, purple).

## MCP

Streamable HTTP at `http://127.0.0.1:9081/mcp`, and `hermaion mcp` as a stdio bridge to a running
instance for clients that only speak stdio. Tools (thin wrappers over the same functions as REST):

`status`, `list_flows`, `get_flow` (text view with size limits, binary summarised), `search_flows`,
`annotate_flow`, `get_sitemap`, `get_scope`, `set_scope`, `send_request` (scope enforced),
`intercept_status`, `intercept_set`, `intercept_forward`, `intercept_drop`,
`intruder_start` (scope enforced), `intruder_results`, `intruder_stop`, `encode_decode`
(url, base64, hex, html, jwt decode, hashes), `list_ws_messages`, `list_extensions`,
`run_extension_tool`, `extension_guide`.

An error inside Hermaion is told to a model as such, with what it can do (try once more, then tell the
user); the detail is in the log only, as with REST.

Tool results are compact text or JSON sized for a model's context: bodies cut at a stated limit
with the full length given, never megabytes.
