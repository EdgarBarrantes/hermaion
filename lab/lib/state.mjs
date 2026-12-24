// All lab data lives in memory: SQLite ':memory:', a fake file tree, maps. reset() rebuilds it.
import { DatabaseSync, constants } from 'node:sqlite';
import { randomBytes, randomInt } from 'node:crypto';
import path from 'node:path';
import { FLAGS } from './exercises.mjs';

export const state = {};

export const STAFF = { morgan: 'sunshine', backup: 'Xq7-never-in-a-wordlist-91' };

export function reset() {
  state.db?.close();
  const db = new DatabaseSync(':memory:');
  db.exec(`
    CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT UNIQUE, password TEXT, display_name TEXT,
                        email TEXT, role TEXT, credit INTEGER, is_verified INTEGER);
    CREATE TABLE products (id INTEGER PRIMARY KEY, name TEXT, description TEXT, price INTEGER);
    CREATE TABLE vault (id INTEGER PRIMARY KEY, label TEXT, secret TEXT);
  `);
  const user = db.prepare('INSERT INTO users VALUES (?,?,?,?,?,?,?,?)');
  user.run(1, 'admin', randomBytes(18).toString('base64url'), 'Head Keeper', 'admin@lantern.test', 'admin', 0, 1);
  user.run(2, 'alice', 'wonderland', 'Alice', 'alice@example.test', 'user', 20, 0);
  user.run(3, 'bob', 'builder', 'Bob', 'bob@example.test', 'user', 5, 0);
  const product = db.prepare('INSERT INTO products VALUES (?,?,?,?)');
  [['Brass Lantern', 'A lantern that has seen things.', 34],
   ['Wool Blanket', 'Woven on the slow loom.', 58],
   ['Oak Bobbin Set', 'Six bobbins, one box.', 12],
   ['Beeswax Candles', 'Burns about nine hours.', 9],
   ['Canvas Satchel', 'Holds a laptop and a sandwich.', 45],
   ['Linen Apron', 'Pockets in sensible places.', 22]].forEach((p, i) => product.run(i + 1, ...p));
  db.prepare('INSERT INTO vault VALUES (1, ?, ?)').run('union exercise', FLAGS['sqli-union']);

  state.db = db;
  state.sessions = new Map();
  state.staffSessions = new Map();
  state.orders = new Map([
    [1001, { id: 1001, owner: 1, items: ['Master key ring'], total: 0, note: `Deliver to the back door. ${FLAGS.idor}` }],
    [1002, { id: 1002, owner: 2, items: ['Brass Lantern'], total: 34, note: 'Leave with neighbour.' }],
    [1003, { id: 1003, owner: 3, items: ['Wool Blanket', 'Linen Apron'], total: 80, note: 'Gift wrap please.' }],
  ]);
  state.comments = [{ author: 'bob', text: 'The lantern is lovely.' }];
  state.mail = [];
  state.audit = [];
  state.couponUses = new Map(); // user id to count, so never more entries than there are users
  state.resetTokens = new Map();
  state.nextToken = randomInt(100000, 900000);
}

/** Runs an injectable query with SQLite locked down to reading: no ATTACH, writes, PRAGMA or recursion. */
const FUNCTIONS = new Set(['like', 'lower', 'upper', 'length', 'substr', 'substring', 'instr', 'replace', 'trim',
  'count', 'sum', 'avg', 'min', 'max', 'total', 'group_concat', 'coalesce', 'ifnull', 'nullif', 'iif', 'hex',
  'char', 'unicode', 'abs', 'round', 'sqlite_version', 'typeof', 'quote']);

export function unsafeSelect(sql, limit = 100) {
  const { db } = state;
  db.setAuthorizer((action, arg1, arg2) => {
    if (action === constants.SQLITE_SELECT || action === constants.SQLITE_READ) return constants.SQLITE_OK;
    if (action === constants.SQLITE_FUNCTION && FUNCTIONS.has(String(arg2).toLowerCase())) return constants.SQLITE_OK;
    return constants.SQLITE_DENY;
  });
  try {
    const rows = [];
    for (const row of db.prepare(sql).iterate()) {
      rows.push(row);
      if (rows.length >= limit) break;
    }
    return rows;
  } finally {
    db.setAuthorizer(null);
  }
}

// The fake file tree. These strings are the only "files" the lab can ever show.
const FILES = new Map([
  ['/var/shop/public/manual.txt', 'Lantern care: wipe with a dry cloth.\n'],
  ['/var/shop/public/returns.txt', 'Returns accepted within 30 days.\n'],
  ['/var/shop/private/flag.txt', `${FLAGS.traversal}\n`],
  ['/etc/passwd', 'root:x:0:0:root:/root:/bin/sh\nshopd:x:1000:1000::/home/shopd:/bin/sh\n'],
  ['/etc/hostname', 'lantern-lab\n'],
  ['/etc/shop/stock.secret', `${FLAGS.xxe}\n`],
  ['/home/shopd/flag.txt', `${FLAGS.cmdi}\n`],
  ['/home/shopd/notes.txt', 'TODO: stop passing the ping box straight to the shell.\n'],
]);

export const vfs = {
  resolve: (p, cwd = '/') => path.posix.resolve('/', cwd, p),
  read: (p) => FILES.get(vfs.resolve(p)) ?? null,
  list(dir) {
    const prefix = vfs.resolve(dir).replace(/\/?$/, '/');
    const names = [...FILES.keys()].filter((f) => f.startsWith(prefix)).map((f) => f.slice(prefix.length).split('/')[0]);
    return names.length ? [...new Set(names)].sort() : null;
  },
};
