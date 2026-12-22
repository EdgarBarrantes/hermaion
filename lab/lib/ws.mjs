// Minimal RFC 6455 server: handshake, masked frames, fragments, ping, close. No extensions.
import { createHash } from 'node:crypto';

const MAX = 1 << 20;

function frame(opcode, payload) {
  const n = payload.length;
  let head;
  if (n < 126) head = Buffer.from([0x80 | opcode, n]);
  else if (n < 65536) {
    head = Buffer.from([0x80 | opcode, 126, 0, 0]);
    head.writeUInt16BE(n, 2);
  } else {
    head = Buffer.alloc(10);
    head[0] = 0x80 | opcode;
    head[1] = 127;
    head.writeBigUInt64BE(BigInt(n), 2);
  }
  return Buffer.concat([head, payload]);
}

export function upgrade(req, socket, head, hostAllowed) {
  socket.on('error', () => socket.destroy());
  const refuse = (line) => socket.end(`HTTP/1.1 ${line}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`);
  if (!hostAllowed(req)) return refuse('421 Misdirected Request');
  const key = req.headers['sec-websocket-key'];
  if (req.url.split('?')[0] !== '/ws/chat' || !key) return refuse('404 Not Found');
  const accept = createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);

  const send = (opcode, data) => socket.writable && socket.write(frame(opcode, data));
  const close = (code) => {
    const body = Buffer.alloc(2);
    body.writeUInt16BE(code, 0);
    send(8, body);
    socket.end();
  };
  send(1, Buffer.from(JSON.stringify({ from: 'shopbot', text: 'Welcome to the Lantern & Loom chat. I echo what you say.' })));

  let buffer = Buffer.alloc(0);
  let parts = [];
  let size = 0;
  let type = 0;
  const feed = (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    while (buffer.length >= 2 && !socket.writableEnded) {
      const fin = buffer[0] & 0x80;
      const opcode = buffer[0] & 0x0f;
      let len = buffer[1] & 0x7f;
      let at = 2;
      if (!(buffer[1] & 0x80)) return close(1002);
      if (len === 126) {
        if (buffer.length < 4) return;
        len = buffer.readUInt16BE(2);
        at = 4;
      } else if (len === 127) {
        if (buffer.length < 10) return;
        len = Number(buffer.readBigUInt64BE(2));
        at = 10;
      }
      if (len > MAX) return close(1009);
      if (buffer.length < at + 4 + len) return;
      const mask = buffer.subarray(at, at + 4);
      const data = Buffer.from(buffer.subarray(at + 4, at + 4 + len));
      for (let i = 0; i < data.length; i++) data[i] ^= mask[i & 3];
      buffer = buffer.subarray(at + 4 + len);

      if (opcode === 8) {
        send(8, data.subarray(0, 125));
        return socket.end();
      }
      if (opcode === 9) send(10, data);
      else if (opcode === 10) continue;
      else {
        if (opcode) type = opcode;
        parts.push(data);
        size += data.length;
        if (size > MAX) return close(1009);
        if (fin) {
          send(type, Buffer.concat(parts));
          parts = [];
          size = 0;
        }
      }
    }
  };
  socket.on('data', feed);
  if (head.length) feed(head);
}
