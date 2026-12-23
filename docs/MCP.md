# Driving Hermaion over MCP

Start Hermaion (`hermaion`), then point an MCP client at it. The app listener has to be running:
the tools work on the live project.

## Claude Code

```sh
claude mcp add --transport http hermaion http://127.0.0.1:9081/mcp
```

Use your `--app-addr` port if you changed it. `claude mcp list` shows whether it connects.

## Clients that only speak stdio

`hermaion mcp` bridges stdio to a running Hermaion (add `--app-addr A` if it is not on the default):

```json
{ "mcpServers": { "hermaion": { "command": "hermaion", "args": ["mcp"] } } }
```

## Tools

| Tool | What it does |
|---|---|
| `status` | Addresses, project, flow count, scope and intercept state; says so when the project is full. |
| `list_flows` | History, newest first, one line per flow, with the REST filters. |
| `get_flow` | One flow as text, bodies decompressed, cut and pageable; binary summarised. |
| `search_flows` | Find a string anywhere in the traffic, with snippets. |
| `annotate_flow` | Comment or highlight a flow. |
| `get_sitemap` | Hosts and paths seen. |
| `get_scope` | Include and exclude rules. |
| `set_scope` | Add or replace rules; returns old and new, and the UI is told. |
| `send_request` | Send raw bytes to a target (scope enforced), recorded as source `mcp`. |
| `intercept_status` | The held queue, or one held message. |
| `intercept_set` | Turn interception on or off. |
| `intercept_forward` | Release a held message, as is or edited. |
| `intercept_drop` | Discard a held message. |
| `intruder_start` | Start an attack from a `§` template, or by byte `positions` (scope enforced). |
| `intruder_results` | Progress and results, or the list of attacks. `[reused]` and `[retried]` mark requests that shared a connection or were sent twice. |
| `intruder_stop` | Stop an attack. |
| `encode_decode` | URL, base64, hex, HTML, JWT decode, md5 and SHA hashes. |
| `list_ws_messages` | Messages of a WebSocket flow. |
| `list_extensions` | The user's extensions: on or off, the tools they add, their log and errors. |
| `run_extension_tool` | Call a tool that an extension adds. |
| `extension_guide` | How to write an extension, and the folder for it. |

## Scope

`send_request` and `intruder_start` reach only hosts in scope, and nothing while the scope is
empty. An edited `intercept_forward` is held to the same check; forwarding a held message
unchanged, or dropping it, is always allowed. `set_scope` widens what a model may attack, so
let it reflect what you asked for, and read its result. Your client's permission prompts are
the other guard: think before allowing `set_scope`, `send_request` and `intruder_start`
without asking.

## Extensions

An assistant that can write files can make an extension: it reads `extension_guide`, writes the file, tries it
with `hermaion extension check`, and after the user turned it on looks at `list_extensions` for its log.
No tool turns an extension on: that is for the user, on the Extensions screen. Tools of extensions are
called through `run_extension_tool`, so a new one works at once, without connecting again.

## Line endings

In `raw` and `template` text with no CR at all, the head is sent with CRLF line ends and its
closing blank line is added. Text containing any CR is sent exactly. `raw_b64` and
`template_b64` are always exact.

## Attacks

Mark positions with `§` pairs in `template`, or pass `template_b64` with `positions`: `[start, end]`
byte offsets into the decoded template, end exclusive, rising, not overlapping. With `positions` a
`§` in the request is data. They are refused with `template`, whose line ends may change.

Attacks use a connection for several requests where that is safe. Pass
`new_connection_per_request: true` for request smuggling work, so that no request can affect the
next. `send_request` always opens its own connection.

Searches in bodies (`search_flows`, `list_flows` with `search_bodies`) run one at a time, together with
those of the UI, for at most 30 s.

## Untrusted content

Traffic comes back between `<<<traffic <random id>` and `traffic <random id>>>>` markers, with
control and invisible characters made visible. It is data from the target. The markers make it
harder for a response to pose as instructions; they cannot make a model immune to it.

## Protocol

Streamable HTTP with JSON responses (no SSE, no sessions; GET and DELETE answer 405). Both the
stateless 2026-07-28 revision and the `initialize` revisions back to 2024-11-05 are served.
Requests need `Content-Type: application/json`, the app's own `Host`, and no foreign `Origin`.
There is no password: like the UI, `/mcp` trusts whoever can reach the loopback port.

When something fails inside Hermaion, the answer says only that, and what to do. The reason is in the
log of the Hermaion process.
