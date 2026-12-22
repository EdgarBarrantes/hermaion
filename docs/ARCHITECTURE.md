# Hermes: architecture and API contract

Hermes is a local web security testing toolkit for Linux: an intercepting proxy with history,
a repeater, an intruder, a decoder and an MCP server, in one binary. It is a learning tool for
labs and for targets the user is allowed to test.

This file is the contract between the backend, the UI and the MCP server. If code has to differ
from it, change this file in the same piece of work and say so in the report.

## Shape

One Rust process, `hermes`, with two loopback listeners:

| Listener | Default | What |
|---|---|---|
| Proxy | `127.0.0.1:9080` | HTTP/HTTPS intercepting proxy (CONNECT, TLS interception, WebSocket) |
| App | `127.0.0.1:9081` | Embedded web UI at `/`, REST at `/api`, events at `/api/events` (WebSocket), MCP at `/mcp` |

No desktop toolkit: the UI is a web app embedded in the binary and opened in a browser
(`hermes --open` starts Chrome in app mode). That keeps it usable over SSH with a port forward.

```
hermes/
  Cargo.toml            the `hermes` binary crate
  src/
    main.rs             CLI (clap), config, start up
    ca.rs               root CA (rcgen), leaf certificates cached per host
    proxy/              listener, CONNECT, TLS interception, HTTP/1.1 + h2, WebSocket relay
    intercept.rs        the queue of held messages
    app.rs, lib.rs      shared state and start up (a lib, so tests run Hermes in process)
    exchange.rs         one request and response: recording, rules, intercept
    model.rs, codec.rs, events.rs
    store.rs            SQLite (rusqlite, bundled), one file per project
    scope.rs            scope rules
    rules.rs            match and replace
    intruder.rs         attacks (runs the engine from hermes-sender, stores results)
    api/                axum routes, events, embedded UI
    mcp.rs              MCP server over the same functions the API uses
  crates/hermes-sender/ library, no knowledge of the app: raw request sender (bytes as given, over
                        TCP or TLS, HTTP/1.1 and h2), response reader, Content-Length update,
                        intruder position parsing and the four payload modes
  ui/                   Svelte 5 + Vite + TypeScript, built to ui/dist
  tests/                integration tests against local test servers only
```

Stack: tokio, hyper 1 (HTTP/2), rustls (ring), rcgen, rusqlite (bundled), axum, serde, clap,
rust-embed. The proxy's HTTP/1.1 and WebSocket handling is Hermes' own code on the raw bytes, so
what was sent is what is stored and forwarded (tokio-tungstenite is used by the tests). UI: Svelte 5, Vite, TypeScript, CodeMirror 6. No telemetry, no network calls
other than the traffic the user sends.

Data lives in `~/.local/share/hermes/`: `ca/` (root key and certificate, key mode 0600) and
`projects/<name>.db`. `--project <name>` picks the project, default `default`.
`--data-dir`, `--proxy-addr`, `--app-addr` override the defaults; `--allow-remote` permits a
non-loopback address.

## Rules that are not up for change

1. **Loopback only by default.** Binding anything to a non-loopback address needs an explicit flag
   and prints a warning.
2. **The app listener defends itself against web pages.** Pages opened through the proxy can reach
   `127.0.0.1:9081`. So: reject requests whose `Host` is not the app address (`127.0.0.1`,
   `localhost`, `[::1]` with the right port); reject any `Origin` that is not the app's own; every
   non-GET request and the `/api/events` and `/mcp` endpoints need the header check above plus,
   for REST writes, `X-Hermes: 1`. No CORS headers are ever sent.
3. **The proxy never proxies to its own app listener** and never intercepts it.
4. **Active tools respect scope when driven by MCP.** `send_request` and intruder attacks started
   over MCP are refused when the target is out of scope, and refused altogether while the scope
   is empty. The UI can send anywhere (the user typed it).
5. **Fidelity over tidiness.** Repeater, intruder and MCP sends write the bytes the user gave,
   over a plain socket (or TLS), without normalising headers. Only `Content-Length` is updated,
   and only when asked.
6. **Upstream certificates are not verified by default** (labs use self-signed ones); the flow
   records whether verification would have passed. With the `verify_upstream_tls` setting on,
   bad certificates are refused.
7. **Tests talk to localhost only.**
8. **Hermes never sends to itself.** Repeater, intruder and MCP sends refuse the proxy and app
   listeners' own addresses (every loopback spelling of them), as the proxy does.
9. **A send goes to its target and nowhere else.** With an upstream proxy set, every send (http
   as well as https) goes through a `CONNECT` tunnel to the target, so the request bytes cannot
   steer it to another host. A target host containing `/ @ ? #`, whitespace or control bytes is
   refused. One response keeps at most 1 MiB of head, interim responses and trailers together.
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
`raw_b64` really was decompressed (false when decoding failed, was skipped or was not asked for). Bodies over 10 MB are stored up to the
limit and marked `truncated`.

What the proxy changes on its own, and nothing else:

- The request line of a plain proxy request is rewritten from absolute-form to origin-form, and
  `Proxy-Connection` / `Proxy-Authorization` are removed; the stored head is what was sent.
- `Expect: 100-continue` is answered by Hermes itself (the header is still forwarded).
- Chunk boundaries and chunk extensions are not kept; the body is re-chunked.
- HTTP/2 (both sides; offered to the client only when the server chose it): header names are
  lowercase, repeated headers are grouped by name, `Cookie` lines are joined with `; `, and the
  stored request starts with a `Host` line made from `:authority`.

`body_len` in a message is the length of the body inside `raw_b64` (decoded when decoded);
`Flow.req_len` / `resp_len` are the full lengths seen on the wire, also when truncated.

In a CONNECT tunnel TLS is intercepted; a payload that starts like an HTTP request (browsers do
this for `ws://`) is handled as HTTP; anything else is relayed untouched and not recorded. A
client that rejects the certificate leaves a `CONNECT` flow with the error.

## Types

```ts
type Flow = {
  id: number;            // rising, per project
  ts: number;            // ms since epoch, request start
  source: "proxy" | "repeater" | "intruder" | "mcp";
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
  error: string | null;  // connect/TLS/timeout error text
  comment: string; highlight: string | null;  // highlight: red|orange|yellow|green|blue|purple
};

type FlowDetail = Flow & {
  request: Message; response: Message | null;
  original_request: Message | null;   // present when edited
  original_response: Message | null;
  tls: { version: string; cipher: string; verified: boolean } | null;
  remote_addr: string | null;
};

type WsMessage = { id: number; flow_id: number; ts: number; dir: "out" | "in";
                   opcode: "text" | "binary" | "ping" | "pong" | "close"; data_b64: string; len: number };

type InterceptItem = { id: number; flow_id: number; kind: "request" | "response";
                       summary: Flow; message: Message };

type ScopeRule = { enabled: boolean; scheme: "any" | "http" | "https";
                   host: string;       // glob: *.example.com, exact host, or /regex/
                   port: number | null; path_prefix: string };
type Scope = { include: ScopeRule[]; exclude: ScopeRule[] };  // empty include = nothing in scope

type ReplaceRule = { id: number; enabled: boolean; comment: string;
                     target: "request_head" | "request_body" | "response_head" | "response_body";
                     is_regex: boolean; find: string; replace: string; scope_only: boolean };

type Target = { scheme: "http" | "https"; host: string; port: number };

type Attack = { id: number; name: string; state: "running" | "paused" | "done" | "stopped";
                mode: "sniper" | "battering_ram" | "pitchfork" | "cluster_bomb";
                target: Target; total: number; sent: number; created: number };
type AttackResult = { n: number; payloads: string[]; flow_id: number; status: number | null;
                      resp_len: number | null; duration_ms: number | null; error: string | null };
```

## REST

All under `/api`, JSON in and out, errors as `{ "error": "text" }` with a 4xx/5xx status.

| Method and path | Body or query | Returns |
|---|---|---|
| GET `/status` | | `{ version, project, proxy_addr, app_addr, intercept: {enabled, responses, queued}, flows, ca_sha256 }` |
| GET `/flows` | `limit` (default 200, max 1000), `before_id`, `after_id`, `q`, `scope_only`, `source`, `method`, `status` (`200`, `4xx`), `host`, `mime`, `search_bodies` | `{ flows: Flow[], total }` newest first |
| GET `/flows/{id}` | `decode` | `FlowDetail` |
| PATCH `/flows/{id}` | `{ comment?, highlight? }` | `Flow` |
| DELETE `/flows` | `ids` (optional list; none = all) | `{ deleted }` |
| GET `/flows/{id}/ws` | `after_id`, `limit` | `{ messages: WsMessage[] }` |
| GET `/sitemap` | `scope_only` | `{ hosts: [{ scheme, host, port, in_scope, count, paths: [{ path, methods, count, last_status, last_flow_id }] }] }` |
| GET `/intercept` | | `{ enabled, responses, scope_only, queue: InterceptItem[] }` |
| PUT `/intercept` | `{ enabled?, responses?, scope_only? }` | same as GET |
| POST `/intercept/{id}/forward` | `{ raw_b64? }` (edited message, sent exactly as given: the UI has already fixed `Content-Length` and removed `Content-Encoding` if it edited a decoded body; absent = as is) | `{ ok }` |
| POST `/intercept/{id}/drop` | | `{ ok }` |
| POST `/intercept/forward_all` | | `{ forwarded }` |
| GET, PUT `/scope` | `Scope` | `Scope` |
| GET, PUT `/rules` | `ReplaceRule[]` | `ReplaceRule[]` |
| POST `/send` | `{ target: Target, raw_b64, update_content_length (default true), http2 (default false), timeout_ms (default 30000), source? }` | `FlowDetail` |
| GET, PUT `/repeater/tabs` | `[{ id, name, target, raw_b64, history: number[] }]` (opaque UI state, stored per project) | same |
| POST `/intruder/attacks` | `{ name, target, template_b64, mode, payload_sets: string[][], concurrency (1-50, default 5), delay_ms, update_content_length }` | `Attack` |
| GET `/intruder/attacks` | | `Attack[]` |
| GET `/intruder/attacks/{id}/results` | `after_n`, `limit` | `{ attack: Attack, results: AttackResult[] }` |
| POST `/intruder/attacks/{id}/{pause,resume,stop}` | | `Attack` |
| DELETE `/intruder/attacks/{id}` | | `{ ok }` |
| GET `/ca.pem`, `/ca.der` | | the root certificate (never the key) |
| POST `/browser/launch` | `{ url? }` | `{ ok, pid }` Chrome with its own profile, the proxy set, the CA trusted for that profile only |
| GET, PUT `/settings` | `{ upstream_proxy, verify_upstream_tls, max_body_mb, intercept_skip_mime: string[] }` | same |

Intruder template: positions are marked with `§` pairs (UTF-8 `C2 A7`), as in
`user=§name§&pass=§pw§`. Modes: sniper (one set, each position in turn), battering ram (one set,
same payload in all positions), pitchfork (set i for position i, in step, stops at the shortest
set), cluster bomb (every combination, last set varies fastest). Sniper and battering ram take
exactly one payload set; the other two take one per position. Payloads go in raw (no encoding).
`n` is the order requests were planned in, and results are delivered in that order.

"Update Content-Length" replaces the value of the first `Content-Length` header, adds one when
there is a body (or the method is POST/PUT/PATCH) and none exists, and never touches a request
that has `Transfer-Encoding`. Nothing else in the request changes.

Attacks store at most 1 MB of each response body.

Details of the history, intercept and settings routes:

- `/flows`: `total` counts the flows matching the filters, ignoring `limit`, `before_id` and
  `after_id`. `host` and `mime` match exactly. `q` is a case-insensitive substring of method, URL,
  status, mime and comment; with `search_bodies=1` also of the decoded request and response.
  `in_scope` follows the current scope: changing the scope updates the stored flows.
- Flags in queries take `1`/`0` or `true`/`false`. `DELETE /flows` takes `?ids=1,2` or
  `{ "ids": [1,2] }`.
- `GET`/`PUT /intercept` also return `scope_only`. A forwarded `raw_b64` equal to the shown
  message means "as is". An edited one is sent exactly as given (rule 5): the backend does not
  touch `Content-Length`, `Content-Encoding`, line endings or a missing blank line. The UI has
  already made those changes where the user asked for them. Not held: mimes in `intercept_skip_mime` (requests are judged by
  the file extension), `text/event-stream` responses, bodies over 64 MB.
- A dropped message is answered to the client with a 502, and the flow's `error` says so.
- `PUT /scope`, `/rules`, `/settings` replace the whole value; absent settings fields return to
  their defaults. A rule with `id` 0 or none gets one. Body rules see the decoded response body.
- WebSocket fragments are recorded as one message; `permessage-deflate` is inflated for the
  record only.

## Events

`GET /api/events` upgrades to a WebSocket. Server to client, one JSON object per text frame:

```json
{ "type": "flow.new" | "flow.update", "flow": Flow }
{ "type": "flows.cleared" }
{ "type": "ws.message", "message": WsMessage }
{ "type": "intercept.changed", "enabled": true, "responses": false, "queue": [InterceptItem summaries without message] }
{ "type": "intruder.progress", "attack": Attack, "result": AttackResult | null }
{ "type": "scope.changed" | "rules.changed" | "settings.changed" }
```

Events are flushed at most every 50 ms, updates to one flow collapsing into the latest, so a busy
page does not flood the UI. `flows.cleared` follows any deletion (reload the list). A subscriber
that falls too far behind is disconnected, and should reconnect and reload.

## MCP

Streamable HTTP at `http://127.0.0.1:9081/mcp`, and `hermes mcp` as a stdio bridge to a running
instance for clients that only speak stdio. Tools (thin wrappers over the same functions as REST):

`status`, `list_flows`, `get_flow` (text view with size limits, binary summarised), `search_flows`,
`annotate_flow`, `get_sitemap`, `get_scope`, `set_scope`, `send_request` (scope enforced),
`intercept_status`, `intercept_set`, `intercept_forward`, `intercept_drop`,
`intruder_start` (scope enforced), `intruder_results`, `intruder_stop`, `encode_decode`
(url, base64, hex, html, jwt decode, hashes), `list_ws_messages`.

Tool results are compact text or JSON sized for a model's context: bodies cut at a stated limit
with the full length given, never megabytes.
