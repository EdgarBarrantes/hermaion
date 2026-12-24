// The answer key. GET /__lab serves it; the HTML index shows everything except the flags.
const list = [
  ['sqli-login', '/login', 'SQL injection (authentication bypass)', 'Log in as admin without the password',
    'The username goes straight into the SQL string. What does a quote do?', 'POST /login succeeds with a username or password that does not match the row; the response carries the flag'],
  ['sqli-union', '/products/search?q=lantern', 'SQL injection (UNION read)', 'Read a table the search was never meant to show',
    'Four columns. SQLite keeps its table list in sqlite_master.', 'The search results include the value stored in the vault table'],
  ['xss-reflected', '/greet?name=friend', 'Reflected cross-site scripting', 'Make the greeting run your script',
    'The name is placed in the page unescaped.', 'GET /greet with a script tag or event handler in name returns the flag'],
  ['xss-stored', '/comments', 'Stored cross-site scripting', 'Leave a comment that runs for every visitor',
    'Comments are rendered as HTML.', 'GET /comments returns the flag once a stored comment contains executable markup'],
  ['xss-dom', '/welcome', 'DOM based cross-site scripting', 'Get script to run through the page script alone',
    'Read /static/welcome.js: what reads location.hash and where does it write? Then send your link to the reviewer.', 'POST /welcome/report with url=<your /welcome#... link> carrying executable markup returns the flag'],
  ['idor', '/api/orders/1002', 'Insecure direct object reference', 'Read an order that is not yours',
    'Log in as alice / wonderland. Order numbers are consecutive.', "GET /api/orders/{id} for another user's order returns the flag"],
  ['bfla', '/admin/users', 'Missing function-level access control', 'Use an admin page as a normal user',
    'The menu hides the link. The route does not check the role.', 'GET /admin/users with a non-admin session returns the flag'],
  ['user-enum', '/staff/login', 'Username enumeration', 'Find a valid staff username',
    'Compare the error for a made-up name with the error for a real one. Wordlist: /static/wordlists/usernames.txt', 'A wrong password for an existing staff name answers differently and sets the X-Lab-Flag header'],
  ['brute-force', '/staff/login', 'No rate limit on login', 'Guess the staff password',
    'Nothing slows you down. Wordlist: /static/wordlists/passwords.txt', 'POST /staff/login with the right password returns the flag and moves on to the OTP step'],
  ['otp', '/staff/otp', 'Brute-forceable one-time code', 'Get past the 4 digit code',
    'Keep the staff_pending cookie and try 0000 to 9999.', 'POST /staff/otp with the right code returns the flag'],
  ['csrf', '/account/email', 'Cross-site request forgery', 'Change an email address from another origin',
    'No token. Which Origin or Referer would a hostile page send?', 'POST /account/email with a session and a foreign Origin or Referer is accepted and returns the flag'],
  ['open-redirect', '/out?url=/products', 'Open redirect', 'Make the shop send visitors elsewhere',
    'url is used as is. Try an absolute or protocol-relative address.', 'GET /out answers 302 to a foreign host with the flag'],
  ['traversal', '/files/view?name=manual.txt', 'Path traversal (fake file tree)', 'Read private/flag.txt, next to the public folder',
    'name is joined to /var/shop/public without a check.', 'The file view returns the contents of /var/shop/private/flag.txt'],
  ['jwt-weak', '/api/jwt/reports', 'JWT with a weak HMAC secret', 'Forge an admin token with a valid signature',
    'GET /api/token when logged in. Wordlist: /static/wordlists/secrets.txt', 'GET /api/jwt/reports with a correctly signed HS256 token with role admin returns the flag'],
  ['jwt-none', '/api/jwt/preview', 'JWT accepting alg none', 'Forge an admin token without any secret',
    'This endpoint trusts the header.', 'GET /api/jwt/preview with an alg none token with role admin returns the flag'],
  ['cookie-role', '/members/lounge', 'Client-controlled role cookie', 'Get into the lounge',
    'Log in and decode the acct cookie.', 'GET /members/lounge with a cookie claiming role=admin returns the flag'],
  ['mass-assignment', '/api/profile', 'Mass assignment', 'Give yourself something the form does not offer',
    'GET /api/profile shows every field. POST accepts JSON.', 'POST /api/profile changing role, credit or is_verified returns the flag'],
  ['verbose-error', '/api/products/1', 'Verbose error with stack trace', 'Make the product API explain too much',
    'What if the id is not a number?', 'The 500 response holds a stack trace that contains the flag'],
  ['cors', '/api/account', 'CORS misconfiguration', 'Show that any origin may read account data',
    'Send an Origin header and read the response headers.', 'GET /api/account with a session and a foreign Origin reflects it with credentials and returns the flag'],
  ['method-tamper', '/admin/maintenance', 'HTTP method tampering', 'Run maintenance without being admin',
    'GET and POST are refused. Is that every method?', 'Any other method on /admin/maintenance returns the flag'],
  ['reset-token', '/password/forgot', 'Predictable password reset token', "Take over the admin account through the reset form",
    'Request a reset for yourself first and read /mail/inbox.', 'POST /password/reset with the token of the admin account returns the flag'],
  ['xxe', '/api/stock/import', 'XML external entity (fake file tree)', 'Read /etc/shop/stock.secret through the XML import',
    'The parser follows SYSTEM entities.', 'The import response contains the contents of the secret file'],
  ['ssrf', '/tools/fetch?url=http://inventory.internal/status', 'Server-side request forgery (simulated)', 'Reach an internal host that holds credentials',
    'The status page names its neighbours.', 'The fetcher returns the internal metadata credentials, which hold the flag'],
  ['cmdi', '/tools/ping?host=127.0.0.1', 'Command injection (simulated shell)', 'Read /home/shopd/flag.txt',
    'The host is pasted into a shell line. What separates two commands?', 'The ping output includes the contents of the flag file'],
  ['known-component', '/tools/receipt?text=Thank+you', 'Component with a published vulnerability', 'Use a published advisory against the shop',
    'Which component answers, and which version? Compare /sbom.json with /advisories.', 'GET /tools/receipt answers with the settings of the vulnerable component'],
  ['negative-order', '/checkout', 'Missing business rule (negative quantity)', 'Leave the checkout with more credit than you came with',
    'Log in. The browser refuses some quantities. Does the server?', 'POST /checkout with a session and a negative quantity is accepted and returns the flag'],
  ['log-forging', '/audit/log', 'Log injection', 'Make the audit log say that admin logged in',
    'A failed login is written down with the username as typed. What ends a line in a log?', 'GET /audit/log returns the flag once a username holds a line break followed by a line in the log\'s own format'],
  ['fail-open', '/members/archive?pass=1234', 'Access check that fails open', 'Get into the archive without a valid pass',
    'A wrong pass is refused. What about one the check cannot even read?', 'GET /members/archive with a pass that makes the check throw is let in and returns the flag'],
  ['race-coupon', '/coupon', 'Race condition (check, then act)', 'Use a one-time coupon more than once',
    'Log in. To record the request without spending the coupon, send a wrong code first. In the Intruder, mark the code and put the right one on five lines: at Concurrency 5 they go out together.', 'POST /coupon with a session, sent several times at once, is accepted more than once; every answer after the first returns the flag'],
];

/** The OWASP Top 10:2025 category and the CWE of each exercise, as OWASP maps them. */
const TOPICS = {
  A01: { idor: 639, bfla: 862, 'method-tamper': 285, traversal: 22, csrf: 352, 'open-redirect': 601, ssrf: 918 },
  A02: { cors: 942, xxe: 611 },
  A03: { 'known-component': 1395 },
  A04: { 'jwt-weak': 326, 'jwt-none': 347, 'reset-token': 340 },
  A05: { 'sqli-login': 89, 'sqli-union': 89, 'xss-reflected': 79, 'xss-stored': 79, 'xss-dom': 79, cmdi: 78 },
  A06: { 'negative-order': 602, 'race-coupon': 362 },
  // OWASP names enumeration in the text of A07, but lists no CWE for it. 204 is the usual one.
  A07: { 'user-enum': 204, 'brute-force': 307, otp: 307 },
  A08: { 'cookie-role': 565, 'mass-assignment': 915 },
  A09: { 'log-forging': 117 },
  A10: { 'verbose-error': 209, 'fail-open': 636 },
};
const topic = Object.fromEntries(Object.entries(TOPICS).flatMap(([owasp, ids]) =>
  Object.entries(ids).map(([id, cwe]) => [id, { owasp, cwe: `CWE-${cwe}` }])));

export const FLAGS = Object.fromEntries(list.map(([id], i) =>
  [id, `FLAG{${id}-${((i + 1) * 0x9e3779b1 >>> 0).toString(16).padStart(8, '0')}}`]));

export const EXERCISES = list.map(([id, url, weakness, title, hint, success]) =>
  ({ id, title, url, class: weakness, ...topic[id], hint, check: { success, flag: FLAGS[id] } }));
