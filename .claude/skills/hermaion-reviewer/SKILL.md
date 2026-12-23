---
name: hermaion-reviewer
description: How to review code in the Hermaion repo (the local web security proxy toolkit): what to look for in a proxy, a raw HTTP sender, the local API and the UI, how to prove a finding, and the findings format. Read before any code review in Code/hermaion.
---

# Reviewing Hermaion

Read `.claude/skills/hermaion-builder/SKILL.md` and `docs/ARCHITECTURE.md` first: the review is
against those. You read and run; you do not edit, commit or fix. A separate fixer works from your
findings, so each one has to stand on its own.

## What matters here, in order

1. **The tool turning on its user.** Hermaion sits between a browser and hostile pages, holds a CA
   key the user's browser trusts, and exposes an API that can send requests.
   - Can a web page opened through the proxy reach `/api`, `/api/events` or `/mcp`? Try the
     Host, Origin and `X-Hermaion` checks with real requests: wrong Host, foreign Origin, no
     Origin, `Origin: null`, GET routes that change state, the WebSocket upgrade, DNS rebinding
     names, IPv6 and decimal forms of loopback.
   - Can the proxy be made to reach its own app listener, or be used as an open relay from
     another machine? Is anything bound beyond loopback without the flag?
   - Can the CA key leave: served, logged, world readable, in an error message?
   - Can response content become code in the UI? Traffic is attacker controlled: every place the
     UI renders a header, body, URL, comment or WebSocket frame is an injection point. Look for
     `{@html}`, `innerHTML`, `href` built from traffic, and the CSP.
   - Can an MCP client act outside scope (rule 4), including through redirects, a Host header
     that differs from the target, or an upstream proxy setting?
2. **Wrong bytes.** The user must be able to trust what is shown and what is sent.
   - Sent bytes equal the bytes given (rule 5). Shown bytes equal the bytes received, in order.
   - Parsing of hostile input: huge or missing headers, bad chunk sizes, conflicting lengths,
     early close, invalid UTF-8, compression bombs, a response that never ends.
   - base64 and byte handling in the UI: no path through a string that corrupts binary.
3. **Falling over.** A panic, a deadlock, unbounded memory, a task that never ends, a queue with
   no limit, a lock held across an await on the proxy path, SQLite on the hot path.
4. **Contract drift.** Routes, types and events that differ from `docs/ARCHITECTURE.md`.
5. **Ordinary correctness and speed**, then clarity. Style alone is not a finding.

## Prove it

A finding is confirmed when you made it happen: a failing test you wrote in a temp dir, a curl
against a copy you started on free ports, a script against the lab. Say which. If you could not
run it, mark it `plausible` and say what stopped you. For memory findings measure with a
counting global allocator, not by eye. Run overflow and limit cases in both debug and release:
the results differ. A second Vite dev server in a copy of `ui/` needs `--bypass-lock`. An in-process counting allocator also counts
the test's own clients: run the client in another process or subtract it. For odd host names
use `*.localhost` names and loopback literals: documentation addresses (192.0.2.x) and `.test`
names still leave the machine. To test a non-loopback bind without touching the network, use
`unshare -rn` with a dummy interface. `curl --noproxy '*'` overrides `-x`. To run Hermaion with
a browser or with anything that could reach out, use the no-network box:
`.claude/skills/hermaion-tester/session.sh up <name> <your binary>` (see the tester skill). Start the release
and test builds (`cargo build --release`, `cargo test --no-run`) before you start reading: they take minutes. Do not report what you only suspect from
reading without marking it so. Localhost only, free ports, stop what you started by pid.

## Checking a fix

A fix is new code: verify it like a finding, not like a promise. Re-run the original trigger
yourself, and read the fixer's test before trusting its name. Then look at what the fix cost or
opened: test any claim about "what was sent" or "what was received" over TLS as well as plain
TCP (they buffer differently), measure the speed of any loop the fix changed (a decoder made
safe by taking tiny steps may now be ten times slower), and try the inputs next to the trigger,
not only the trigger. Build large fixtures in release.

## Findings format

Most severe first. Each finding:

```
[severity] short title                      (critical | high | medium | low)
where:     path:line
status:    confirmed | plausible
what:      the defect, in one or two sentences
trigger:   the exact input or steps, and what happens
fix:       the smallest change that closes it, and a test that would catch it
```

End with: what you reviewed and what you did not, what you ran, and things that are good and
should not be "fixed" by a later agent (deliberate choices that look odd).

If these skills told you something wrong, left out something you needed, or sent you down a
path that wasted time, add a last section `Skill notes` saying exactly what and where.
