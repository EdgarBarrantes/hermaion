# Hermaion practice lab

**This app is deliberately vulnerable.** It exists so you can practise web security testing with
Hermaion offline, on your own machine. It listens on `127.0.0.1` only (hard-coded), refuses any
`Host` that is not `localhost`, `127.0.0.1` or `[::1]`, keeps everything in memory, never writes
or reads your files, never runs a command and never makes a connection. Do not reuse its code.

## Run

`hermaion learn` runs it for you. To run it alone you need Node 24, and no packages:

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

## The course

`/learn` teaches the OWASP Top 10:2025 with these exercises: ten lessons, each with a walkthrough,
the repair and questions. The text is in `lib/lessons.mjs`. `GET /__progress` lists what was
solved since the lab started; a reset of the data keeps it.

## Exercises

| id | URL | Weakness | OWASP 2025 |
|---|---|---|---|
| sqli-login | `/login` | SQL injection, login bypass | A05 |
| sqli-union | `/products/search?q=` | SQL injection, UNION read | A05 |
| xss-reflected | `/greet?name=` | Reflected XSS | A05 |
| xss-stored | `/comments` | Stored XSS | A05 |
| xss-dom | `/welcome` (report to `/welcome/report`) | DOM XSS | A05 |
| idor | `/api/orders/{id}` | Insecure direct object reference | A01 |
| bfla | `/admin/users` | Missing function-level access control | A01 |
| user-enum | `/staff/login` | Username enumeration | A07 |
| brute-force | `/staff/login` | No rate limit, weak password | A07 |
| otp | `/staff/otp` | 4 digit code, no rate limit | A07 |
| csrf | `/account/email` | Cross-site request forgery | A01 |
| open-redirect | `/out?url=` | Open redirect | A01 |
| traversal | `/files/view?name=` | Path traversal (fake file tree) | A01 |
| jwt-weak | `/api/jwt/reports` | Weak HMAC secret | A04 |
| jwt-none | `/api/jwt/preview` | `alg: none` accepted | A04 |
| cookie-role | `/members/lounge` | Role stored in a base64 cookie | A08 |
| mass-assignment | `/api/profile` | Mass assignment | A08 |
| verbose-error | `/api/products/{id}` | Stack trace and debug data in errors | A10 |
| cors | `/api/account` | Origin reflected with credentials | A02 |
| method-tamper | `/admin/maintenance` | HTTP method tampering | A01 |
| reset-token | `/password/forgot`, `/password/reset` | Predictable reset token | A04 |
| xxe | `/api/stock/import` | XML external entity (fake file tree) | A02 |
| ssrf | `/tools/fetch?url=` | SSRF (made-up internal hosts) | A01 |
| cmdi | `/tools/ping?host=` | Command injection (pretend shell) | A05 |
| known-component | `/tools/receipt?text=` | Component with a published vulnerability | A03 |
| negative-order | `/checkout` | Missing business rule | A06 |
| log-forging | `/audit/log` | Log injection | A09 |
| fail-open | `/members/archive?pass=` | Access check that fails open | A10 |
| race-coupon | `/coupon` | Race condition, a coupon used more than once | A06 |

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
