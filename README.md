# Hermes

A local intercepting proxy and web security testing toolkit for Linux, built for learning: one
fast binary with a browser UI and an MCP server, plus a practice lab to work on.

Use it only on the lab and on systems you are allowed to test.

## What it does

- **Proxy and history**: records HTTP/1.1, HTTP/2 and WebSocket traffic, with search and filters.
- **Intercept**: hold, edit and forward requests and responses.
- **Repeater**: resend a request with changes; bytes are sent exactly as written.
- **Intruder**: payload attacks in four modes, several thousand requests per second.
- **Decoder, scope, site map, match and replace rules**.
- **MCP server**: Claude Code or any MCP client can read the history and, inside the scope you
  set, send requests.
- **Practice lab**: 24 deliberately vulnerable exercises on localhost.

## Build and run

Needs Rust (stable), Node 24 and pnpm; Chrome or Chromium for the browser launcher.

```sh
cd ui && pnpm install && pnpm build && cd ..
cargo build --release
./target/release/hermes --open
```

The UI is at `http://127.0.0.1:9081`, the proxy at `127.0.0.1:9080`. Use "Launch browser" in
Settings for a browser that already trusts the Hermes CA, or point your own at the proxy and
install the CA from `http://127.0.0.1:9081/api/ca.pem`.

Start the lab with `node lab/server.mjs` (see [lab/README.md](lab/README.md)).

## Connect an MCP client

```sh
claude mcp add --transport http hermes http://127.0.0.1:9081/mcp
```

Tools and safety rules are in [docs/MCP.md](docs/MCP.md).

## Safety

Everything listens on loopback only. The UI and API are never reachable from other machines.
Requests sent over MCP are refused outside the scope. Data stays in `~/.local/share/hermes`;
nothing is sent anywhere except the traffic you cause.

## Development

```sh
cargo test                           # backend
cd crates/hermes-sender && cargo test --release
cd ui && pnpm test && pnpm e2e       # UI unit and browser tests
node --test lab/                     # lab
```

Design and the API contract: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
