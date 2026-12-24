// The course: one lesson for each category of the OWASP Top 10:2025. Text only: `code`, **bold** and
// [links](/path) are the markup learn.mjs understands. The exercises of a lesson come from exercises.mjs.
const OWASP = 'https://owasp.org/Top10/2025/';

export const LESSONS = [
  {
    id: 'A01', name: 'Broken Access Control', url: `${OWASP}A01_2025-Broken_Access_Control/`,
    idea: [
      'Logging in says who you are. Access control decides what you may do. It breaks when the server knows who is asking and forgets to check whether they are allowed.',
      'It is first on the list because the check has to be repeated on every route, for every method and for every record, and one missing check is enough.',
    ],
    spot: [
      'An id in a URL or body that you can change: `/api/orders/1002`.',
      'A page that is hidden from the menu, but still answers.',
      'A request that changes something and carries nothing a hostile page could not also send.',
      'A parameter that holds a URL or a file name.',
    ],
    walk: {
      exercise: 'idor',
      steps: [
        'In the browser Hermaion opened, log in at [/login](/login) as `alice` with the password `wonderland`.',
        'On the [account page](/account), open **My order**. It is number 1002.',
        'In Hermaion, open **History**, select that request and press `r` to send it to the Repeater.',
        'Change 1002 to 1001 in the first line and press **Ctrl+Enter**.',
        'You are still alice, and you are reading an order that belongs to admin. The `X-Lab-Flag` header confirms it.',
      ],
      why: 'The server checked that you were logged in. It never compared the owner of the order with you.',
    },
    fix: {
      text: 'Refuse by default, and make ownership part of the lookup so it cannot be forgotten. Changing ids to long random ones hides them, but does not replace the check.',
      bad: 'const order = orders.get(id);',
      good: 'const order = orders.find((o) => o.id === id && o.owner === user.id);\nif (!order) return notFound();',
    },
    quiz: [
      ['A shop hides the admin link from normal users. What is still missing?', 'A check on the server, in the admin route itself. A hidden link stops nobody who types the address.'],
      ['Why does CSRF belong here, when the victim is properly logged in?', 'The server acts on a request the user never meant to send. It has to check where the request came from, with a token or a SameSite cookie, and not only whose session it carries.'],
      ['Why is SSRF in this category?', 'The server is used to reach places the attacker has no access to. In the 2021 list it was a category of its own.'],
    ],
  },
  {
    id: 'A02', name: 'Security Misconfiguration', url: `${OWASP}A02_2025-Security_Misconfiguration/`,
    idea: [
      'The code may be fine and the settings around it wrong: a default password, a debug page, a storage bucket open to all, a parser with dangerous features switched on, a header that trusts everyone.',
      'Software usually ships set up to be easy to start with, not to be safe.',
    ],
    spot: [
      'Responses that repeat your `Origin` header back in `Access-Control-Allow-Origin`.',
      'Anything that accepts XML.',
      'Default pages, directory listings, version numbers and debug output.',
      'Missing security headers and cookie flags.',
    ],
    walk: {
      exercise: 'cors',
      steps: [
        'Log in as alice, then open [/api/account](/api/account).',
        'In Hermaion, select that request in **History** and press `r`.',
        'Add a header line under `Host`: `Origin: https://evil.example`. Press **Ctrl+Enter**.',
        'Read the response headers. `Access-Control-Allow-Origin` now names evil.example, and `Access-Control-Allow-Credentials` is `true`.',
      ],
      why: 'Together, those two headers tell a browser that any website may read this answer using the visitor\'s own session. Here that includes their API key.',
    },
    fix: {
      text: 'Compare the origin with a short list of exact names. For XML, switch off external entities, and document types too if you can. Keep the setup of every server in code, so that all of them are alike and can be reviewed.',
      bad: "res.setHeader('Access-Control-Allow-Origin', req.headers.origin);",
      good: "if (TRUSTED.has(req.headers.origin)) {\n  res.setHeader('Access-Control-Allow-Origin', req.headers.origin);\n  res.setHeader('Vary', 'Origin');\n}",
    },
    quiz: [
      ['A response has `Access-Control-Allow-Origin: *` and no credentials header. Is it as bad?', 'No. Browsers do not let a page read a response to a request with credentials when the header is `*`. It matters only if the data should not be public, for example on an internal network.'],
      ['Why is XXE a misconfiguration, and not an injection?', 'Loading external entities is a feature of the XML parser. The mistake is leaving it on for input you do not trust.'],
    ],
  },
  {
    id: 'A03', name: 'Software Supply Chain Failures', url: `${OWASP}A03_2025-Software_Supply_Chain_Failures/`,
    idea: [
      'Most of an application was written by someone else: libraries, the libraries those use, build tools, images. A flaw in any of them is a flaw in yours, and once it is published, anyone can look up how to use it.',
      'The category also covers attacks on the way software is made: a hijacked package, a stolen publishing token, a build server that nobody watches.',
    ],
    spot: [
      'Version numbers in headers (`Server`, `X-Powered-By`), in script file names and in error pages.',
      'A list of components, called an SBOM, that is older than the latest advisories.',
      'Nobody can say which versions run in production.',
    ],
    walk: {
      exercise: 'known-component',
      steps: [
        'Open the receipt tool at [/tools/receipt?text=Thank+you](/tools/receipt?text=Thank+you).',
        'In Hermaion, select the request in **History** and read the response headers. `X-Powered-By` gives a component and its version.',
        'Open the shop\'s [list of components](/sbom.json) and the [published advisories](/advisories).',
        'Compare them, one component at a time. Three advisories do not apply to the versions in use. One does.',
        'Send the receipt request to the Repeater with `r` and add what that advisory describes to the query.',
      ],
      why: 'You found no new flaw. You read a notice that the shop\'s owner could have read first.',
    },
    fix: {
      text: 'Know what you run, get told when it has a problem, and be able to update quickly. Install exact versions from a lock file. Remove what you do not use. Give the build system the same protection as production.',
      bad: '"receipt-press": "3.1.0"   // added two years ago, never looked at since',
      good: '# on every build, and every night\nnpm ci && npm audit      # Node\ncargo audit              # Rust\nosv-scanner scan .       # many languages',
    },
    quiz: [
      ['Hiding the `X-Powered-By` header would have stopped you. Is it a fix?', 'No. It slows down someone who is looking, but a scanner simply tries the attack on every site. Updating is the fix.'],
      ['Why not always install the newest version the day it comes out?', 'A hijacked package is newest first. Many teams wait a few days for ordinary updates, and hurry only for security fixes.'],
      ['Your project uses 12 packages. Why can an audit list 400?', 'Those 12 have dependencies of their own. All of them run with the same rights as your code.'],
    ],
  },
  {
    id: 'A04', name: 'Cryptographic Failures', url: `${OWASP}A04_2025-Cryptographic_Failures/`,
    idea: [
      'Secrets are only as good as the way they are made and used. This category covers missing encryption, old algorithms, weak keys, predictable random values and signatures that nobody checks.',
      'The mathematics is rarely what breaks. Usually a key is guessable, or a check is skipped.',
    ],
    spot: [
      'Tokens with three parts split by dots: a JWT. The first two parts are readable by anyone.',
      'Tokens or codes that go up by one, or look like a date.',
      'Passwords stored with MD5 or SHA-1.',
    ],
    walk: {
      exercise: 'jwt-none',
      steps: [
        'Log in as alice, then open [/api/token](/api/token) and copy the token.',
        'In Hermaion, open **Decoder**, paste it and choose **JWT decode**. It says who you are and that your role is `user`.',
        'Still in the Decoder, encode `{"alg":"none"}` with **Base64url encode**. Do the same with `{"sub":"alice","role":"admin"}`.',
        'Join them with a dot, and add one more dot at the end where the signature would be.',
        'Open [/api/jwt/preview](/api/jwt/preview), send that request to the Repeater, and add `Authorization: Bearer` followed by your token.',
      ],
      why: 'The token says how it should be checked, and the server believed it. You asked for no check at all.',
    },
    fix: {
      text: 'Decide the algorithm on the server. Use long random keys. Take every token from the system\'s secure random source. Store passwords with a slow hash made for them, such as Argon2id.',
      bad: 'const token = String(lastToken + 1);',
      good: "const token = randomBytes(32).toString('base64url');\n// and when checking a JWT\nverify(jwt, key, { algorithms: ['HS256'] });",
    },
    quiz: [
      ['A JWT is signed. Can you put a password in it?', 'No. Signed is not encrypted. Anyone who holds the token can read it, as you did in the Decoder.'],
      ['Why can you guess a weak signing key without sending a single request?', 'You hold a token with a valid signature. You can try keys on your own machine until one gives the same signature, and the server sees nothing.'],
      ['What is wrong with `Math.random()` for a reset token?', 'It is made to look random, not to be unpredictable. After seeing some values, others can be worked out.'],
    ],
  },
  {
    id: 'A05', name: 'Injection', url: `${OWASP}A05_2025-Injection/`,
    idea: [
      'Injection happens when input is pasted into something that will be interpreted: SQL, HTML, a shell command. The interpreter cannot tell which part came from the programmer and which from the visitor.',
      'Cross-site scripting is the same mistake, with the visitor\'s browser as the interpreter.',
    ],
    spot: [
      'A single quote `\'` that changes the answer, or causes an error.',
      'Your input appearing in the page. Look at the source: is `<` still `<`?',
      'Features that sound like a command: ping, convert, export.',
    ],
    walk: {
      exercise: 'sqli-login',
      steps: [
        'Open [/login](/login). In Hermaion, turn on **Intercept**.',
        'Type any username and password, and submit. Hermaion is now holding the request.',
        'Change the body to `username=admin\'--&password=x` and press **Ctrl+Enter** to forward it.',
        'You are logged in as admin. Turn Intercept off again.',
      ],
      why: 'The quote ended the username in the SQL, and `--` turned the rest of the line, with its password check, into a comment.',
    },
    fix: {
      text: 'Keep code and data apart. For SQL, use parameters. For HTML, let a template engine escape every value for the place it goes. For commands, call the program with a list of arguments, or better, use a library and no shell.',
      bad: "db.query(`SELECT * FROM users WHERE username = '${username}'`);",
      good: "db.query('SELECT * FROM users WHERE username = ?', [username]);",
    },
    quiz: [
      ['A developer removes every single quote from the input. Is that enough?', 'No. A number field needs no quote to be injected, and names like O\'Brien stop working. Parameters solve both.'],
      ['Your `<script>` tag appears in the page and nothing runs. Is the page safe?', 'Not necessarily. Scripts added through `innerHTML` do not run, but an event handler such as `<img src=x onerror=...>` does. The DOM exercise shows it.'],
      ['Input is escaped before it is stored in the database. What can go wrong?', 'Where it will be shown is not known yet. HTML, a URL and JavaScript each need different escaping, so do it on the way out.'],
    ],
  },
  {
    id: 'A06', name: 'Insecure Design', url: `${OWASP}A06_2025-Insecure_Design/`,
    idea: [
      'Here the code does exactly what was planned, and the plan is the problem. Nobody asked what happens if someone uses the feature against its purpose.',
      'No scanner finds these, because nothing looks broken. You have to understand what the feature is for.',
    ],
    spot: [
      'Limits that exist only in the browser: `min`, `max`, a disabled button.',
      'Steps that can be skipped, repeated or done in another order.',
      'Amounts, prices and counts that arrive from the visitor.',
      'Anything that would be a problem if done ten thousand times.',
      'Something allowed only once: a coupon, a vote, a withdrawal. What if two requests arrive at the same moment?',
    ],
    walk: {
      exercise: 'negative-order',
      steps: [
        'Log in as alice and open the [checkout](/checkout). Your credit is 20.',
        'Try to buy -1 of something. The browser refuses.',
        'Buy one pack of candles instead, so that Hermaion records a real order.',
        'In **History**, select the `POST /checkout` and press `r`. Change the quantity to `-5` and press **Ctrl+Enter**.',
        'Look at your credit in the answer.',
      ],
      why: 'The server checks that the quantity is a whole number and not too large, and -5 is both. The rule that an order must cost something was never written down.',
    },
    fix: {
      text: 'Write the rules of the business down and enforce them on the server. While designing, ask for each step: what if this is negative, repeated, skipped, or sent twice at once? Then turn the answers into tests. For something allowed once, check and mark it in a single step, so that no other request fits in between.',
      bad: 'if (!Number.isInteger(quantity)) return badRequest();\n\nif (await isUsed(coupon)) return refuse();\nawait addCredit(user);\nawait markUsed(coupon);',
      good: 'if (!Number.isInteger(quantity) || quantity < 1 || quantity > product.maxPerOrder) {\n  return badRequest();\n}\n\n// One statement: the database lets only one request change the row.\nconst { changes } = await db.run(\n  \'UPDATE coupons SET used = 1 WHERE id = ? AND used = 0\', coupon.id);\nif (changes === 0) return refuse();\nawait addCredit(user);',
    },
    quiz: [
      ['What is the difference between this and a bug?', 'A bug is code that differs from the design. Here the code matches it, so fixing the code without changing the design leaves the next feature with the same problem.'],
      ['A voucher works once per account. What would you try?', 'Creating many accounts, using it in two requests at the same moment, and cancelling the order to see whether the voucher comes back.'],
      ['The server checks that a coupon is unused, adds the credit, then marks it used. Each step is right. Why can it be used twice?', 'All requests that arrive before the mark is written see an unused coupon. This is a race condition. Sent one after another, the second is refused, so a normal test never shows it.'],
    ],
  },
  {
    id: 'A07', name: 'Authentication Failures', url: `${OWASP}A07_2025-Authentication_Failures/`,
    idea: [
      'Authentication is how the server decides who you are. It fails when guessing is cheap, when the answers give hints, or when a second factor can be guessed as easily as the first.',
      'Attackers seldom guess at random. They use lists of names and passwords leaked from other sites.',
    ],
    spot: [
      'Different messages, lengths or response times for a wrong name and a wrong password.',
      'No delay or lock after many failures.',
      'Short codes with unlimited tries.',
    ],
    walk: {
      exercise: 'user-enum',
      steps: [
        'Open [/staff/login](/staff/login) and submit any name and password.',
        'In Hermaion, select the `POST /staff/login` in **History** and press `i` to send it to the Intruder.',
        'Select the username you typed and press **Mark selection**. If anything else is marked, use **Clear markers** first.',
        'Copy the names from [the wordlist](/static/wordlists/usernames.txt) into **Payloads**, one per line, and start the attack.',
        'Press **Length** to sort the results, and look at both ends of the list. One answer is shorter than all the others: that name exists.',
      ],
      why: 'A different message for a real name turns one hard guess, name and password together, into two easy ones. Next, do the same for the password.',
    },
    fix: {
      text: 'Give one answer for every failure, and take the same time over it. Slow down repeated tries, by account and by address. Refuse passwords known from leaks. Offer a second factor, and limit tries on that too.',
      bad: "if (!user) return fail('No account with that username.');\nif (!matches) return fail('Incorrect password.');",
      good: "const ok = await verify(password, user?.hash ?? DUMMY_HASH);\nif (!user || !ok) return fail('Invalid username or password.');",
    },
    quiz: [
      ['What is `DUMMY_HASH` for in the fix?', 'Checking a password hash is slow on purpose. If it were skipped for unknown names, the quick answer would give them away.'],
      ['A 4 digit code expires after 5 minutes. Is that enough?', 'No. There are only 10,000 codes, and that many requests can be sent in much less time. Limit the tries, for example to five per code.'],
      ['Why not simply lock an account after five failures?', 'Then anyone can lock anyone out. Growing delays, limits per address and a second factor do less harm.'],
    ],
  },
  {
    id: 'A08', name: 'Software or Data Integrity Failures', url: `${OWASP}A08_2025-Software_or_Data_Integrity_Failures/`,
    idea: [
      'The application trusts data or code without checking that it is what it should be. A cookie the visitor can rewrite, a field that should never have been accepted, an update installed without a signature.',
      'A03 is about where your software comes from. This one is about checking what you are given at the moment you use it.',
    ],
    spot: [
      'Cookies and hidden fields that decode to something meaningful.',
      'API answers with more fields than the form lets you change.',
      'Objects sent in serialized form.',
      'Scripts loaded from another site without an `integrity` attribute.',
    ],
    walk: {
      exercise: 'cookie-role',
      steps: [
        'Log in as alice and open the [members lounge](/members/lounge). You are refused.',
        'In **History**, select that request and copy the value of the `acct` cookie.',
        'In **Decoder**, choose **Base64 decode**. It says `role=user`.',
        'Encode `role=admin` with **Base64 encode**.',
        'Send the lounge request to the Repeater, replace the cookie value and press **Ctrl+Enter**.',
      ],
      why: 'Base64 is a way of writing, not a protection. The server handed you a note about yourself, and believed whatever came back.',
    },
    fix: {
      text: 'Keep what matters on the server and give the browser only a random session id. If data has to travel, sign it and check the signature. Accept only the fields you expect.',
      bad: 'Object.assign(user, req.body);',
      good: 'const { display_name, email } = req.body;\nupdateUser(user.id, { display_name, email });',
    },
    quiz: [
      ['Would encrypting the cookie have solved it?', 'Only if changes are detected too. Some encrypted data can be altered without knowing the key. A signature, or authenticated encryption, is what proves it is unchanged.'],
      ['What does `integrity="sha384-..."` on a script tag do?', 'The browser refuses to run the file if its hash differs, so a changed file on someone else\'s server cannot run in your page.'],
    ],
  },
  {
    id: 'A09', name: 'Security Logging and Alerting Failures', url: `${OWASP}A09_2025-Security_Logging_and_Alerting_Failures/`,
    idea: [
      'Every attack in this lab makes noise. If nobody records it, or nobody is told, the attacker has all the time they want.',
      'A log also has to be believable. If visitors can write lines into it, it cannot be used as evidence.',
    ],
    spot: [
      'You guess a thousand passwords and nothing happens.',
      'Your input ends up in a log. A line break may start a new entry.',
      'Logs that hold passwords or tokens, or that anyone can open.',
    ],
    walk: {
      exercise: 'log-forging',
      steps: [
        'Fail to log in at [/login](/login) once, then open the [audit log](/audit/log). Your username is in it as you typed it.',
        'Look closely at how a line is built: the time, the event, the user.',
        'In Hermaion, select the failed `POST /login` in **History** and press `r`.',
        'Change the username to `x%0a2026-01-01T09:00:00.000Z login ok user=admin` and press **Ctrl+Enter**. `%0a` is a line break.',
        'Open the audit log again. It now says that admin logged in.',
      ],
      why: 'A line break ends an entry, so a visitor who can write one can write entries. Notice as well that this log is open to anyone. And if you did the staff login exercises, look for them here: nothing was recorded.',
    },
    fix: {
      text: 'Record logins, failures and important actions, with who, when and from where. Write entries in a format that escapes values, such as JSON. Never log secrets. Send the log to another machine, and have someone alerted when a pattern looks wrong.',
      bad: "log.write(`${now} login failed user=${username}\\n`);",
      good: "log.write(JSON.stringify({ time: now, event: 'login_failed', username, ip }) + '\\n');",
    },
    quiz: [
      ['Which alert would have caught the password guessing in A07?', 'Many failed logins for one account in a short time, or from one address across many accounts. A single failure means nothing. The pattern does.'],
      ['Why should an attacker who controls the web server not be able to delete its logs?', 'The logs are how you find out what they did. That is why copies go to another machine straight away.'],
      ['Someone types their password in the username field. What happens in this lab?', 'The log stores it in plain text, and anyone can read it. Many teams record a failed username only when the account exists.'],
    ],
  },
  {
    id: 'A10', name: 'Mishandling of Exceptional Conditions', url: `${OWASP}A10_2025-Mishandling_of_Exceptional_Conditions/`,
    idea: [
      'Programs are written for the normal case, and attackers look for the others: a missing value, the wrong type, a service that does not answer. What the program does then was often never decided.',
      'There are two common results. The error says too much, or the check fails and the door stays open. The category is new in 2025.',
    ],
    spot: [
      'Send letters where a number is expected. Leave a parameter out. Send it twice.',
      'Stack traces, SQL errors and file paths in a response.',
      'An empty `catch` block next to a security check.',
    ],
    walk: {
      exercise: 'fail-open',
      steps: [
        'Open [/members/archive?pass=1234](/members/archive?pass=1234). The pass is checked and refused.',
        'Send that request to the Repeater with `r`.',
        'Try other wrong numbers. All are refused, so the check does work.',
        'Now send something that is not a number at all, such as `pass=abc`.',
      ],
      why: 'Turning `abc` into a number throws an error. The code catches it and goes on, with `allowed` still at its starting value: true.',
    },
    fix: {
      text: 'Start from no, and let only a completed check turn it into yes. Handle errors where they happen. Show the visitor a short message with a reference number, and keep the details in the log.',
      bad: 'let allowed = true;\ntry { allowed = check(pass); } catch { /* ignore */ }',
      good: 'let allowed = false;\ntry { allowed = check(pass); } catch (err) { log.error(err); }\nif (!allowed) return forbidden();',
    },
    quiz: [
      ['The service that checks permissions is down. What should the application do?', 'Refuse, and say that it cannot check right now. Being unavailable for a while is better than being open to everyone.'],
      ['Why is a stack trace useful to an attacker?', 'It names files, libraries, versions and sometimes values. Each one makes the next step easier, as you saw in A03.'],
    ],
  },
];
