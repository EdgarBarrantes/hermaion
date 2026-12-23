---
name: hermaion-tester
description: How to try Hermaion out as a user would, against the local practice lab, and turn that into ranked bug reports and feature suggestions. Read before any try-out, usability pass or feature-suggestion round in Code/hermaion.
---

# Trying Hermaion out

You are a user of Hermaion for this task, not its author. The question behind every try-out is "what stopped me, slowed me down, or was
missing while I did real exercises?". You do not edit the repo, commit or fix. Read
`docs/ARCHITECTURE.md` only as far as you need to drive the tool (its REST and Scope sections;
`docs/MCP.md` for the MCP tools); do not read the source to
find out how something works. If you had to, that is itself a finding.

## Set up: one session, in a box with no network

A real browser talks to the internet by itself (updates, accounts, fonts), and through the proxy
that traffic would leave the machine. So every try-out runs in a container that has no network
at all, only its own loopback. `session.sh` next to this file does it:

```sh
cd "$(git rev-parse --show-toplevel)"
S=.claude/skills/hermaion-tester/session.sh       # zsh: call "$S" directly, never `$CMD args` in a variable
$S up mine1                                     # or: $S up mine1 /path/to/a/frozen/hermaion
$S run mine1 curl -s -H 'X-Hermaion: 1' http://127.0.0.1:9081/api/status
$S run mine1 sh -c '...several commands...'
$S put mine1 /path/to/my-script.mjs             # lands in /work/in/
$S get mine1 /work/out /path/to/my/folder       # screenshots and logs out
$S down mine1                                   # at the end, always
```

`up` waits until Hermaion and the lab answer, so there is nothing to poll. Choose a session name of
your own (letters and digits); several sessions can run side by side, and inside each one the
addresses are the same:

| What | Where (inside the session) |
|---|---|
| Hermaion UI, REST, MCP | `http://127.0.0.1:9081/`, `/api`, `/mcp` |
| Proxy | `127.0.0.1:9080` |
| Lab | `http://127.0.0.1:7080`, `https://127.0.0.1:7443` |
| Hermaion CA | `/work/ca.pem` |
| Your files | `/work/in` (from `put`), `/work/out` (for `get`); `/work` is memory, gone at `down` |
| The repo, read only | `/repo` (wordlists: `/repo/lab/wordlists/`, node modules: `/repo/ui/node_modules`) |
| Logs | `/work/hermaion.log`, `/work/lab.err` |

Rules:
- Nothing of the try-out runs on the host: no Hermaion, no lab, no browser, no curl at them. The
  host only runs `session.sh`. Keep your own scripts and results in a folder you made with
  `mktemp -d` inside the session scratchpad, and remove only that folder.
- If `image hermaion-try` is missing, `$S build` makes it (minutes, needs the network once).
- If the binary is missing or older than the source (`find src crates ui/src -newer <binary>`
  prints files), say so and stop: do not build it unless the brief says to.
- Every `/api` request needs `-H 'X-Hermaion: 1'`, GETs included (not `/api/ca.pem`). `POST /mcp`
  needs `-H 'Content-Type: application/json'` and nothing else; `initialize` is optional.
- curl through the proxy: `curl --noproxy '' -x http://127.0.0.1:9080 --cacert /work/ca.pem ...`.
- A browser through the proxy: best is Hermaion's own launcher, as the owner will use it
  (`POST /api/browser/launch` with `{"url": ...}`, or the button in Settings): it opens a window
  on the session's virtual screen with the CA trusted. To script one yourself:
  `chromium --proxy-server=127.0.0.1:9080 --proxy-bypass-list="<-loopback>" --user-data-dir=/work/p1`
  plus `--remote-debugging-port=9222` and `playwright-core` from `/repo/ui/node_modules`
  (`chromium.connectOverCDP`), or `--headless=new --screenshot=/work/out/x.png` for one picture.
  In the box `chromium` already carries `--no-sandbox`; never use that flag anywhere else.
- The launcher's browser has no debugging port, so a scripted browser is a second Chromium.
  Its own background requests show in History too: before you blame Hermaion for one, check which
  browser made it (only requests from the launcher's browser count against Hermaion).
- For a long UI session keep one driver script running in the box (`$S run mine1 sh -c 'setsid
  node /work/in/driver.mjs > /work/out/driver.log 2>&1 &'`) that holds the browser open and runs
  step files you `put` one after another, with a screenshot after each step.
- `get mine1 /work/out <dir>` creates `<dir>/out/`.
- A flow can take up to a second to show in `/api/flows` after the response arrived.
- The UI is at `http://127.0.0.1:9081/`. Drive it with a scripted browser and LOOK at the
  screenshots (`get` them, then read them): a screen you did not see is a screen you did not
  test. A single `--screenshot` cannot catch a toast or a live update; use the scripted browser.
- The lab is described in `lab/README.md`; its index page lists the exercises and wordlists.
  `GET /__lab` is the answer key with the flags: use it to check a result, not to skip the work.
- Requests to names outside the box fail with a name resolution error. If Hermaion's history shows
  the browser trying (update or account hosts), that is a finding: write it down.

## Do real work

Pick exercises from the lab that fit the task you were given (if it names none: one each of
injection, access control, authentication and session handling) and solve them through Hermaion the way a learner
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
