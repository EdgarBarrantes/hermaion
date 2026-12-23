#!/usr/bin/env node
// Hermaion practice lab: a DELIBERATELY VULNERABLE fictional shop. Loopback only.
import http from 'node:http';
import https from 'node:https';
import { selfSigned } from './lib/cert.mjs';
import { handle, hostAllowed } from './lib/app.mjs';
import { upgrade } from './lib/ws.mjs';
import { reset } from './lib/state.mjs';

// Fixed on purpose. There is no option, variable or flag that changes it.
const BIND = '127.0.0.1';

function parseArgs(argv) {
  const ports = { 'http-port': 0, 'https-port': 0 };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--until-stdin-closes') {
      // Started by Hermaion: when Hermaion ends, in whatever way, so does this.
      process.stdin.on('end', () => process.exit(0)).resume();
      continue;
    }
    const m = /^--(http-port|https-port)(?:=(.*))?$/.exec(argv[i]);
    const value = m ? Number(m[2] ?? argv[++i]) : NaN;
    if (!m || !Number.isInteger(value) || value < 0 || value > 65535) {
      console.error('usage: node lab/server.mjs [--http-port N] [--https-port N]');
      process.exit(2);
    }
    ports[m[1]] = value;
  }
  return ports;
}

function listen(server, port) {
  server.on('upgrade', (req, socket, head) => upgrade(req, socket, head, hostAllowed));
  server.on('clientError', (_err, socket) => socket.destroy());
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, BIND, () => resolve(server.address().port));
  });
}

const ports = parseArgs(process.argv.slice(2));
reset();
try {
  const httpPort = await listen(http.createServer(handle), ports['http-port']);
  const httpsPort = await listen(https.createServer(selfSigned(), handle), ports['https-port']);
  console.log(`{"http": ${httpPort}, "https": ${httpsPort}}`);
} catch (err) {
  console.error(`lab: cannot listen: ${err.message}`);
  process.exit(1);
}
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
