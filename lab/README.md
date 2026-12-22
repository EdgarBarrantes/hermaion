# Hermes practice lab

**This app is deliberately vulnerable.** It exists so you can practise web security testing with
Hermes offline, on your own machine. It listens on `127.0.0.1` only (hard-coded), refuses any
`Host` that is not `localhost`, `127.0.0.1` or `[::1]`, keeps everything in memory, never writes
or reads your files, never runs a command and never makes a connection. Do not reuse its code.

## Run

Needs Node 24. No packages to install.

```sh
node lab/server.mjs                                   # free ports
node lab/server.mjs --http-port 8800 --https-port 8843
```

The first line of output is JSON with the ports: `{"http": 40123, "https": 40124}`.
(Node may also print an "SQLite is experimental" warning on stderr.) HTTPS uses a certificate
generated in memory at each start. Open `http://127.0.0.1:<port>/` for the exercise list,
`/shop` for the shop. `POST /__reset` or a restart puts all data back. `GET /__lab` is the answer
key: every exercise with its flag.

Accounts: `alice / wonderland`, `bob / builder`. A solved exercise returns its `FLAG{...}` in the
`X-Lab-Flag` response header, and usually in the body too.

Using a browser through a proxy: browsers often skip the proxy for loopback addresses. Chrome
needs `--proxy-bypass-list="<-loopback>"`, Firefox `network.proxy.allow_hijacking_localhost`.

## Exercises

| id | URL | Weakness |
|---|---|---|
| sqli-login | `/login` | SQL injection, login bypass |
| sqli-union | `/products/search?q=` | SQL injection, UNION read |
| xss-reflected | `/greet?name=` | Reflected XSS |
| xss-stored | `/comments` | Stored XSS |
| xss-dom | `/welcome` (report to `/welcome/report`) | DOM XSS |
| idor | `/api/orders/{id}` | Insecure direct object reference |
| bfla | `/admin/users` | Missing function-level access control |
| user-enum | `/staff/login` | Username enumeration |
| brute-force | `/staff/login` | No rate limit, weak password |
| otp | `/staff/otp` | 4 digit code, no rate limit |
| csrf | `/account/email` | Cross-site request forgery |
| open-redirect | `/out?url=` | Open redirect |
| traversal | `/files/view?name=` | Path traversal (fake file tree) |
| jwt-weak | `/api/jwt/reports` | Weak HMAC secret |
| jwt-none | `/api/jwt/preview` | `alg: none` accepted |
| cookie-role | `/members/lounge` | Role stored in a base64 cookie |
| mass-assignment | `/api/profile` | Mass assignment |
| verbose-error | `/api/products/{id}` | Stack trace and debug data in errors |
| cors | `/api/account` | Origin reflected with credentials |
| method-tamper | `/admin/maintenance` | HTTP method tampering |
| reset-token | `/password/forgot`, `/password/reset` | Predictable reset token |
| xxe | `/api/stock/import` | XML external entity (fake file tree) |
| ssrf | `/tools/fetch?url=` | SSRF (made-up internal hosts) |
| cmdi | `/tools/ping?host=` | Command injection (pretend shell) |

Solved by the server's judgement, not a browser: the three XSS exercises flag a payload that
looks executable (a script tag, an event handler, a `javascript:` URL). Check in a browser that
yours really runs.

## Other traffic to work on

`/shop` (cookies with and without flags), `/api/products` (gzip), `/api/catalog/stream`
(chunked), `/events/ticker` (server-sent events, `?count=N` to end), `/ws/chat` (WebSocket echo),
`/download/catalog.bin` (5 MB), `/slow` (2 s), `/upload` (multipart, 2 MB limit), `/home` and
`/account/old` (redirects), `/debug/crash` (500), any unknown path (404).
Wordlists for the intruder are under `/static/wordlists/`.

## Test

```sh
node --test lab/
```
