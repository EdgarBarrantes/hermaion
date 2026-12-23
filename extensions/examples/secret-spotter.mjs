// Marks responses that give away keys, tokens or password hashes, and cookies that scripts can read.

const SECRETS = {
  'AWS access key': /\bAKIA[0-9A-Z]{16}\b/,
  'private key': /-----BEGIN [A-Z ]*PRIVATE KEY-----/,
  'GitHub token': /\bgh[pousr]_[A-Za-z0-9]{36,}\b/,
  'JSON Web Token': /\beyJ[\w-]{8,}\.eyJ[\w-]{8,}\.[\w-]+/,
  'password hash': /\$2[aby]\$\d\d\$[./A-Za-z0-9]{53}/,
  'field named password': /"(password|passwd|secret|api_?key)"\s*:\s*"[^"]+"/i,
};

export function flow(flow) {
  if (!flow.response) return;

  for (const [name, pattern] of Object.entries(SECRETS)) {
    if (pattern.test(flow.response.body)) flow.flag(`${name} in the response`, 'red');
  }

  for (const cookie of flow.response.headers.getAll('Set-Cookie')) {
    if (!/;\s*httponly/i.test(cookie)) flow.flag(`cookie ${cookie.split('=')[0]} can be read by scripts`);
  }
}
