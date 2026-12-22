---
name: hermes-tester
description: How to try Hermes out as a user would, against the local practice lab, and turn that into ranked bug reports and feature suggestions. Read before any try-out, usability pass or feature-suggestion round in Code/hermes.
---

# Trying Hermes out

You are a user of Hermes for this task, not its author. The question behind every try-out is "what stopped me, slowed me down, or was
missing while I did real exercises?". You do not edit the repo, commit or fix. Read
`docs/ARCHITECTURE.md` only as far as you need to drive the tool; do not read the source to
find out how something works. If you had to, that is itself a finding.

## Set up (localhost only, free ports, never 9080 or 9081)

```sh
cd "$(git rev-parse --show-toplevel)"
T=$(mktemp -d)                                   # your own data dir, never ~/.local/share/hermes
node lab/server.mjs > $T/lab.json 2>/dev/null &  LAB_PID=$!
# first line of $T/lab.json: {"http": N, "https": N}
./target/release/hermes --data-dir $T/data --proxy-addr 127.0.0.1:<free> --app-addr 127.0.0.1:<free> &  HERMES_PID=$!
curl -s -H 'X-Hermes: 1' http://127.0.0.1:<app>/api/status
```

If `target/release/hermes` is missing or older than the source, say so and stop: do not build
it yourself unless the brief says to, another agent may be building.

- The lab is described in `lab/README.md`. `GET /__lab` on the lab is the answer key with the
  flags: use it to check a result, not to skip the work.
- Traffic to loopback is not proxied by default by most clients. curl: `-x http://127.0.0.1:<proxy>`
  plus `--cacert <(curl -s http://127.0.0.1:<app>/api/ca.pem)` for https. Chrome:
  `--proxy-server=127.0.0.1:<proxy> --proxy-bypass-list="<-loopback>"` with a temporary
  `--user-data-dir`, `--headless=new` when you only need traffic.
- Every `/api` request needs `-H 'X-Hermes: 1'`, GETs included (not the CA download).
- **A real browser talks to the internet by itself** (updates, accounts, fonts), and through the
  proxy that traffic leaves the machine. Run every Chrome you start inside a network namespace
  that has only loopback: start the lab, Hermes and Chrome together under
  `unshare -Urn sh -c 'ip link set lo up; ...'`. Never start a proxied browser outside one.
- The UI is at `http://127.0.0.1:<app>/`. Drive it with headless Chrome and LOOK at screenshots:
  a screen you did not see is a screen you did not test.
- MCP is at `http://127.0.0.1:<app>/mcp` (streamable HTTP, JSON-RPC: `initialize`, `tools/list`,
  `tools/call`).
- At the end stop both processes by the pids you saved, and remove `$T`.

## Do real work

Pick exercises from the lab that fit your brief and solve them through Hermes the way a learner
would: browse through the proxy, find the request in history, send it to the repeater, change
it, intercept and edit, run an intruder attack, decode what comes back. Keep going until you hold
the flag or are stuck. Note the time and the number of steps each took. Prefer finishing six
exercises properly over touching twenty.

While you work, write down the moment something happens, not afterwards:
- a thing that did not work or showed something wrong (bug);
- a thing that worked but took too many steps, was hard to find, or was unclear (friction);
- a thing you reached for that is not there (missing);
- a thing a learner would not understand without help (teaching gap).

## What to hand back

1. **What you did**: exercises tried, solved or not, how (one line each), and what you could
   not test and why.
2. **Bugs**, most severe first: steps to reproduce exactly (commands or clicks), what you
   expected, what happened, a screenshot path or output excerpt.
3. **Feature suggestions**, ranked, at most ten. Each one:
   - the moment in your work that made you want it (no moment, no suggestion);
   - what it should do, in two or three sentences;
   - value to someone learning web security: high / medium / low, and why;
   - rough size: small (hours), medium, large.
   Rank by value over size. Say which three you would build first.
4. **What is already good** and should not be changed.
5. **Skill notes**: where this skill was wrong, missing a step, or wasted your time.

Suggestions must keep the fixed rules of the contract (loopback only, scope for MCP-driven
sends, bytes sent as given). Do not suggest features whose point is hiding from defenders,
attacking at scale, or targets the user has no right to test: this is a tool for learning on
labs and on systems the owner is allowed to test.
