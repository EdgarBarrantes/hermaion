<h1 align="center">Hermaion</h1>

<p align="center">
  <b>A web security testing toolkit that runs entirely on your own machine.</b><br>
  Intercept, replay and attack HTTP traffic from a fast, keyboard-friendly UI,<br>
  or hand the controls to an AI assistant over MCP.
</p>

<p align="center">
  <img alt="Linux" src="https://img.shields.io/badge/platform-Linux-informational">
  <img alt="Rust" src="https://img.shields.io/badge/backend-Rust-orange">
  <img alt="Svelte" src="https://img.shields.io/badge/UI-Svelte%205-ff3e00">
  <img alt="MCP" src="https://img.shields.io/badge/MCP-21%20tools-8a2be2">
</p>

<p align="center"><img src="docs/img/intruder.png" alt="The Intruder screen with marked payload positions" width="860"></p>

**[Try the first exercise in your browser](https://edgarbarrantes.github.io/hermaion/)**, without installing anything.

## Why Hermaion

- **Easy to begin with.** The app shows you what to do first, and each screen explains itself.
- **One command.** `hermaion learn` starts the proxy, the UI, the MCP server and the practice lab together.
- **Fast.** 50,000 recorded requests in about 14 seconds, using 32 MB of memory. Attacks run at
  several thousand requests per second. It restarts in well under a second.
- **Your bytes, exactly, over HTTP/1.1.** What you type is what goes on the wire: bare line feeds,
  duplicate headers, conflicting lengths. That is what request smuggling practice needs. HTTP/2
  requests are tidied up before they are sent.
- **Built to learn on.** It ships with a course on the [OWASP Top 10](#learn-the-owasp-top-10) and
  a practice lab of 28 vulnerable exercises, each with a flag to capture.
- **Works with AI assistants.** Claude Code, Codex, Pi, or any MCP client, can read your history
  and send requests, but only inside the scope you set.
- **Yours to extend.** Say what you want, and your AI assistant [writes the extension](#make-your-own-extensions).
- **Private.** Everything listens on localhost unless you open the proxy to other machines
  yourself. No account, no telemetry, no cloud.

> Use Hermaion only on the practice lab and on systems you are allowed to test.

## How it compares

Each of these tools is good at something different:

| Tool | Cost and license | Scanner | Extensions | AI (MCP) | Choose it for |
|---|---|---|---|---|---|
| [Burp Suite Professional](https://portswigger.net/burp/pro) | Paid, proprietary | Yes | Yes | Built in | Professional testing; the industry standard |
| [Burp Suite Community](https://portswigger.net/burp/communitydownload) | Free, proprietary | No | Yes | Through an extension | Learning, with the free Web Security Academy |
| [ZAP](https://www.zaproxy.org) | Free, Apache-2.0 | Yes | Yes | Official add-on (alpha) | Automated scans and CI |
| [Open Suite](https://github.com/open-web-security/open-suite) | Free, AGPL-3.0 | Yes, the ZAP engine | Yes | Built in | A complete open source toolkit in one app |
| [Caido](https://caido.io) | Free tier with limits, paid plans, proprietary | Not built in | Yes | Official skill, community server | A light, modern interface for manual testing |
| **Hermaion** | Free, MIT | No | Yes, one file in JavaScript or Python | Built in | Learning web security hands-on, with a course and a lab built in; exact control over requests |

Compared in December 2026 from each project's own pages and general knowledge, not from
side-by-side tests. These tools change quickly, so check their sites.

## What is inside

| Tool | What you do with it |
|---|---|
| **Proxy and History** | Record HTTP/1.1, HTTP/2 and WebSocket traffic; search it, bodies included |
| **Intercept** | Hold a request or response, edit it, forward or drop it |
| **Repeater** | Resend a request with changes, as often as you like, with a history per tab |
| **Intruder** | Payload attacks in four modes: sniper, battering ram, pitchfork, cluster bomb |
| **Decoder** | Chain URL, Base64, hex, HTML and gzip steps; decode JWTs; compute hashes |
| **Target** | Site map and scope rules that decide what counts as yours to test |
| **Rules** | Match and replace on requests and responses, with regular expressions |
| **Extensions** | Teach it something new with one file of JavaScript or Python, written by you or your AI assistant |
| **MCP server** | 21 tools for an AI assistant: read, search, send, attack, intercept, and those your extensions add |

<p align="center"><img src="docs/img/history.png" alt="The History screen" width="860"></p>

## Quick start

### 1. Install

On Linux (x86-64), in a terminal:

```sh
curl -fsSL https://github.com/EdgarBarrantes/hermaion/releases/latest/download/install.sh | sh
```

It downloads the latest release, checks it, and installs it for you alone, without root: the program
in `~/.local`, and two entries in the applications menu. It runs on Ubuntu 22.04, Debian 12, Fedora 36
and anything newer.

You also want [Chrome or Chromium](https://www.google.com/chrome/), for the windows Hermaion opens, and
[Node.js](https://nodejs.org) 24 or newer, for the practice lab and for extensions in JavaScript.
Extensions in Python need Python 3.

To remove it, run the same command with `| sh -s -- --uninstall` at the end. Your projects stay.

### 2. Start

```sh
hermaion learn
```

This starts everything: Hermaion, the practice lab, a browser that already goes through the proxy with
the [OWASP Top 10 course](#learn-the-owasp-top-10) open in it, and the Hermaion window next to it.
Ctrl-C stops all of it except the browser windows.

To work without the lab, use `hermaion --open`. The lab can still be started from the app.

### 3. Follow the first steps

New to tools like this? The **Start** screen walks you through the main ones in five steps, and ticks
each off when you have done it. By the third you have found your first security hole. Every other
screen says at the top what it is for and what to do there; **Hide guide** puts that away.

<p align="center"><img src="docs/img/start.png" alt="The Start screen with the first steps" width="860"></p>

| What | Where |
|---|---|
| UI | http://127.0.0.1:9081 |
| Proxy | `127.0.0.1:9080` |
| MCP | http://127.0.0.1:9081/mcp |
| Lab | http://127.0.0.1:9082, or a free port if that one is taken: `hermaion learn` prints it |

Prefer your own browser? Set its HTTP and HTTPS proxy to `127.0.0.1:9080` and install the
certificate from http://127.0.0.1:9081/api/ca.pem. Browsers often skip the proxy for local
addresses, so the lab may not show up in History: [lab/README.md](lab/README.md#run) has the
setting to change.

## Your first exercise, in five minutes

A login that can be bypassed with SQL injection:

1. In the lab, open **Login**.
2. In Hermaion, go to **Intercept** and turn it on. Then type any username and password in the lab
   and submit.
3. The request is now held in Hermaion. Change the body to `username=admin'--&password=x`.
4. Press **Ctrl+Enter** to forward it.
5. The lab answers with a flag. Turn Intercept off again.

From there: press `r` on any History row to send it to the Repeater, `i` for the Intruder, and
`?` for every shortcut. The lab's exercises are listed in [lab/README.md](lab/README.md).

## Learn the OWASP Top 10

The lab holds a course on the [OWASP Top 10:2025](https://owasp.org/Top10/2025/), the ten most
serious kinds of security problems in web applications. `hermaion learn` opens it.

Each of the ten lessons has:

1. The idea in plain words, and how to spot the problem.
2. A flaw to exploit, step by step, with Hermaion.
3. More exercises to solve on your own, with hints you can open (in most lessons).
4. The repair, with code before and after.
5. Questions to check that you understood it.

No earlier security knowledge is needed. It helps to know roughly what a web request is. The lab
remembers what you solved until you stop it.

**With a tutor.** Get a copy of this project (`git clone https://github.com/EdgarBarrantes/hermaion`), open
Claude Code in its folder and ask it to "teach me the OWASP Top 10". It uses
the `hermaion-tutor` skill: it gives hints one at a time and asks you to explain, and does not hand you
the answers. With another assistant, point it to
[.claude/skills/hermaion-tutor/SKILL.md](.claude/skills/hermaion-tutor/SKILL.md). To let it see what you
tried, connect it as described below.

## Connect an AI assistant

With Hermaion running:

```sh
claude mcp add --transport http hermaion http://127.0.0.1:9081/mcp
```

Then ask, for example, "look at what I just browsed and tell me what is worth testing". The
assistant can read everything in your history. It can send requests only to hosts you have put
in scope, and Hermaion refuses the rest. The tools are described in [docs/MCP.md](docs/MCP.md).

Clients that speak MCP over stdio can use `hermaion mcp` as the command.

## Make your own extensions

An extension is one file with one function in it. No setup, nothing to import:

```js
// Marks pages that mention a password.
export function flow(flow) {
  if (flow.response?.body.includes('password')) flow.flag('mentions a password', 'red');
}
```

It can watch traffic, change requests and responses on their way, or give your AI assistant a new tool.
Python works just as well.

1. Open the **Extensions** screen and say what it should do.
2. Press **Copy request for your AI assistant** and paste it into Claude Code, Codex or Pi. Or press
   **Create the file** and write it yourself from a commented example.
3. Turn it on. It reloads every time the file is saved, and its log and errors show on the same screen.

Three examples are there from the start. Turn on `upside-down` and reload a page.

<p align="center"><img src="docs/img/extensions.png" alt="The Extensions screen" width="860"></p>

> **When you send an agent to stare into the wrong site, the site stares back.** An extension runs as
> you, with no sandbox, and reads whatever a site sends it. Stay in the lab, or on sites you are allowed
> to test.

Everything an extension can do is in [extensions/GUIDE.md](extensions/GUIDE.md), which fits in one read
for you and for an assistant.

## Options

```sh
hermaion --help
```

| Option | Default | Meaning |
|---|---|---|
| `learn` | | Start the practice lab too, and open the course. `learn --no-browser` opens no windows |
| `extension new <name>` | | Start an extension from a commented example. Add `--python` for Python |
| `extension check <file>` | | Try an extension on made-up traffic and show what it does |
| `--open` | off | Open the UI in a browser window |
| `--project <name>` | `default` | Keep separate history, scope and rules per project |
| `--proxy-addr <addr>` | `127.0.0.1:9080` | Where the proxy listens |
| `--app-addr <addr>` | `127.0.0.1:9081` | Where the UI, API and MCP listen (this machine only) |
| `--allow-remote` | off | Let `--proxy-addr` be an address other machines can reach. The proxy has no password, so use it only on a network you trust |
| `--data-dir <dir>` | `~/.local/share/hermaion` | Where projects and the certificate are kept |

## Safe by design

- The UI, API and MCP server listen on localhost only, and that cannot be changed. The proxy does
  too, unless you start Hermaion with `--allow-remote`.
- Requests an assistant sends over MCP, or an extension sends through Hermaion, are refused unless the
  target is in your scope.
- No extension runs until you turn it on. After that it is a program like any other on your computer,
  so read it first.
- Traffic shown to an assistant is marked as untrusted data, so text planted in a web page is
  not taken for an instruction.
- Your data stays on your computer, in `~/.local/share/hermaion`. Nothing is sent anywhere except the
  traffic you cause.

## Build it yourself

You need Linux, [Rust](https://rustup.rs), [Node.js](https://nodejs.org) 24 or newer,
[pnpm](https://pnpm.io/installation) 10 or newer and a C compiler. Then, from the project folder:

```sh
./install.sh
```

It builds Hermaion, which takes a few minutes the first time, and installs it as above. If something is
missing, it says what. `./install.sh --package` makes the archive of a release instead.

## Run the tests

```sh
cargo test                                          # backend
(cd crates/hermaion-sender && cargo test --release)   # the sending library
(cd ui && pnpm test)                                # UI unit tests
(cd ui && pnpm e2e)                                 # UI in a real browser
node --test lab/                                    # practice lab
```

`pnpm e2e` drives Chrome inside a network namespace that has no internet access, so it needs
unprivileged user namespaces. Ubuntu 23.10 and later restrict them by default, so the browser
tests may fail there until you allow them.

## For developers

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): the design, the REST API, the events and the
  rules that do not change.
- [docs/MCP.md](docs/MCP.md): the MCP tools.
- [extensions/GUIDE.md](extensions/GUIDE.md): how to write an extension.
- `docs/index.html` and `docs/site/` are the [project page](https://edgarbarrantes.github.io/hermaion/).
- `src/` is the Rust backend, `crates/hermaion-sender/` the library that sends raw requests,
  `ui/` the Svelte interface, `lab/` the practice target.

## Before you commit

Turn on the hooks that refuse a commit or a push containing a secret. They need
[gitleaks](https://github.com/gitleaks/gitleaks):

```sh
git config core.hooksPath .githooks
```
