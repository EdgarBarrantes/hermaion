---
name: hermaion-builder
description: Rules and working method for any agent that writes code in the Hermaion repo (the local web security proxy toolkit). Read before building, fixing or reviewing anything in Code/hermaion.
---

# Building in Hermaion

Hermaion is a local web security testing toolkit for Linux: intercepting proxy, history, repeater,
intruder, decoder, MCP server, one Rust binary with an embedded Svelte UI. It is
for learning and practising web security, on labs and on targets the user is allowed to test.

## Before writing anything

1. Read `docs/ARCHITECTURE.md`. It is the contract between backend, UI and MCP: layout, the nine
   fixed rules, message format, types, REST, events. The MCP tools are in `docs/MCP.md`.
2. Know your territory. The brief names the paths you own. Other agents are usually working in
   the same checkout at the same time, so a file outside your paths is not yours to edit, even to
   fix something obvious. Report it instead.
3. If the contract is wrong or silent, decide, write the decision into `docs/ARCHITECTURE.md` in
   the same piece of work (only when the brief gives you that file), and list it in your report.

## Territories

| Path | What |
|---|---|
| `Cargo.toml`, `src/`, `tests/` | the `hermaion` binary: proxy, store, API, MCP |
| `crates/hermaion-sender/` | raw sender and intruder engine; knows nothing about the app |
| `ui/` | Svelte 5 + Vite + TypeScript; built to `ui/dist`, embedded by the binary |
| `lab/` | the local practice target used for trying Hermaion out |
| `.claude/skills/` | these skills; changed by the coordinator |

## Rules that hold everywhere

- **Localhost only.** Tests, smoke tests and try-outs never send traffic to any host but
  loopback. Never use ports 9080 or 9081 (the owner may be running a copy): pick free ports.
- **The nine rules in the contract are fixed.** Above all: loopback binds by default, the app
  listener's Host/Origin/`X-Hermaion` defence, scope enforcement for MCP-driven sends, and sending
  the user's bytes untouched. A feature that needs one of them loosened is reported, not built.
- **No sudo, no apt.** Missing a tool: say so in the report. The owner installs toolchains.
- **Secrets stay unseen.** Never print, read or quote `.env` files, tokens or keys. The CA
  private key is a secret: never log it, never serve it, file mode 0600.
- **Do not commit or push.** The coordinator commits after checking your work.
- **Your own temp folder.** Make one with `mktemp -d` inside the session scratchpad and keep
  everything there. Never delete or overwrite a path in the scratchpad you did not create:
  other agents keep their files next to yours.
- **A real browser reaches the internet by itself.** Run a browser, and any Hermaion it talks
  to, only in a box with no network: `.claude/skills/hermaion-tester/session.sh` (`up`, `run`,
  `put`, `get`, `down`; the tester skill has the table of addresses) starts Hermaion and the lab
  in a container with loopback alone. Pass your own build as the second argument of `up`. The
  repo's own browser tests (`pnpm e2e`, the `inside_the_namespace` tests) isolate themselves
  with a loopback-only namespace and may run as they are.
- **Stop only what you started,** by pid. Never `pkill hermaion` or kill by name.
- **No em dashes** in code comments, UI copy, docs or reports.
- **No network at runtime** beyond the user's own traffic: no telemetry, no fonts or scripts
  from a CDN, no update checks.
- Rust: stable toolchain, rustls with the `ring` provider (there is no clang, so no aws-lc),
  rusqlite `bundled`. A panic in one connection must never take the process down. Nothing on the
  proxy hot path waits on disk or on a global lock.
- Every queue, buffer, cache and channel has a bound in bytes and a stated behaviour when it is
  full (back pressure, drop with a count, or refuse). Every wait on a peer has a timeout. A
  hostile page or server must not be able to grow memory or hold a connection without limit.
- UI: original design (never an imitation of another product's look), dense and keyboard driven,
  smooth with 100,000 history rows, relative `/api` URLs, `X-Hermaion: 1` on every `/api` request, GETs included.

## Done means checked

Before reporting, run what applies and put the real output in the report:

```sh
cargo build --release && cargo test && cargo clippy --all-targets -- -D warnings   # repo root
(cd crates/hermaion-sender && cargo test && cargo clippy --all-targets -- -D warnings)
(cd ui && pnpm build && pnpm check && pnpm test)
```

Then use the thing for real, not only its tests: start the binary on free ports with a temp data
dir, drive the feature through the proxy or the API against the lab, look at the result, stop the
process. For UI work, look at screenshots of what you changed. A feature you did not see working
is reported as "built, not verified", never as done.

Measuring in headless Chrome: a long task started from a DevTools `Runtime.evaluate` call is not
reported by `PerformanceObserver`, so the reading is 0 ms. Start the click from a `setTimeout`.
A second Vite dev server in the same project needs `--bypass-lock`. Time limits in tests should
take the best of three runs: other agents load the machine.

## The report

Your last message goes to the coordinator, not the owner. Keep it factual and in this order:

1. What is built and how you verified each part (commands, counts, what you saw).
2. What is not done, weak, or only partly verified.
3. Every deviation from the contract and every place it was unclear.
4. Files outside your territory that need a change, with the change.
5. Fidelity and performance limits a user would hit.

Say failures plainly. A report that hides a failing test costs more than the failure.
