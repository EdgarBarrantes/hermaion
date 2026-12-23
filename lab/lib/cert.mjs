// A throwaway self-signed certificate built in memory with node:crypto.
// Nothing is written to disk and no key is ever committed or printed.
import { generateKeyPairSync, randomBytes, sign } from 'node:crypto';

function tlv(tag, ...parts) {
  const body = Buffer.concat(parts);
  const len = [];
  for (let n = body.length; n > 0; n >>= 8) len.unshift(n & 0xff);
  const head = body.length < 128 ? [tag, body.length] : [tag, 0x80 | len.length, ...len];
  return Buffer.concat([Buffer.from(head), body]);
}
const seq = (...p) => tlv(0x30, ...p);
const oid = (hex) => tlv(0x06, Buffer.from(hex, 'hex'));
const bytes = (tag, data) => tlv(tag, Buffer.from(data));
const utcTime = (d) => bytes(0x17, d.toISOString().replace(/[-:T]/g, '').slice(2, 14) + 'Z');

export function selfSigned() {
  const { publicKey, privateKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const algorithm = seq(oid('2a8648ce3d040302')); // ecdsa-with-SHA256
  const name = seq(tlv(0x31, seq(oid('550403'), bytes(0x0c, 'hermaion-lab localhost'))));
  const serial = randomBytes(8);
  serial[0] = (serial[0] & 0x3f) | 0x40;
  const extension = (id, value) => seq(oid(id), tlv(0x04, value));
  const san = seq(
    bytes(0x82, 'localhost'),
    bytes(0x87, [127, 0, 0, 1]),
    bytes(0x87, [...Array(15).fill(0), 1]),
  );
  const now = Date.now();
  const tbs = seq(
    tlv(0xa0, bytes(0x02, [2])),
    tlv(0x02, serial),
    algorithm,
    name,
    seq(utcTime(new Date(now - 86_400_000)), utcTime(new Date(now + 90 * 86_400_000))),
    name,
    publicKey.export({ type: 'spki', format: 'der' }),
    tlv(0xa3, seq(
      extension('551d11', san),
      extension('551d13', seq()), // not a CA
      extension('551d25', seq(oid('2b06010505070301'))), // serverAuth
    )),
  );
  const signature = sign('sha256', tbs, privateKey);
  const der = seq(tbs, algorithm, tlv(0x03, Buffer.from([0]), signature));
  const cert = `-----BEGIN CERTIFICATE-----\n${der.toString('base64').match(/.{1,64}/g).join('\n')}\n-----END CERTIFICATE-----\n`;
  return { cert, key: privateKey.export({ type: 'pkcs8', format: 'pem' }) };
}
