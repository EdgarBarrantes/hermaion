// Messages that break naive editors, for the unit tests and the browser tests.
import { latin1ToBytes as L } from '../src/lib/bytes';

let seed = 20261222;
export const rnd = (n: number) => (seed = (seed * 48271) % 2147483647) % n;

// Pieces with awkward neighbours, for generated messages.
export const PIECES = ['\r', '\n', '\r\n', '\r\r\n', '\n\r', '\0', '\x7f', '\xa7', '\xc2\xa7', '\xc2', '\xff\xfe', '\xe2\x82\xac', '\xe2\x82', '\xf0\x9f\x98\x80', '\xf0\x9f',
  '\xed\xa0\x80', '\xed\xb2\x80', '\xc0\xaf', '\xf4\x90\x80\x80', '\xef\xbb\xbf', '\xe2\x80\xa8', '\x85', 'e\xcc\x81', 'Host: a', 'X: ', 'abc', ' ', '\t'];
export const CORPUS = [
  '', '\r', '\n', '\r\n', '\0', '\xff', '\xef\xbb\xbfGET / HTTP/1.1\r\n\r\n',
  'POST /x HTTP/1.1\r\nHost: a\r\nX-Smuggle: a\rb\r\n\r\nline1\rline2',
  'GET / HTTP/1.1\nHost: a\nX: 1\n\nbody', 'GET / HTTP/1.1\r\nHost: a\nX: 1\r\n\r\na\nb\r\nc', 'GET / HTTP/1.1\r\nHost: a', 'GET / HTTP/1.1\r\nHost: a\r\n', 'GET / HTTP/1.1\n\r\nx', 'GET / HTTP/1.1\r\n\nx',
  'POST / HTTP/1.1\r\nHost: a\r\n\r\nx=1&bin=\xff\xfe\x80', 'POST / HTTP/1.1\r\n\r\nk=\xa7\x01\xa7&\xff', 'POST / HTTP/1.1\r\n\r\n\n\n\r\r\n\n',
  'POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n5c\r\nGPOST / HTTP/1.1\r\n\r\n0\r\n\r\n',
  String.fromCharCode(...Array.from({ length: 256 }, (_, i) => i)),
].map(L);
const GENERATED = Array.from({ length: 3000 }, (_, i) =>
  i % 2 ? Uint8Array.from({ length: rnd(80) }, () => rnd(256)) : L(Array.from({ length: rnd(30) }, () => PIECES[rnd(PIECES.length)]).join('')));
export const ALL = [...CORPUS, ...GENERATED];
