/**
 * The relay, served on this machine for an end-to-end run.
 *
 * This is the real handler and the real schema: `dist/index.js` is the Worker's router, and the
 * database is the same D1 shim the tests use, over a SQLite file. What it is not is the Cloudflare
 * runtime, so a result from here says the handler and the store work, not that a deployment does.
 *
 *   npm run build && node scripts/serve-local.mjs
 *
 * It prints the bootstrap token to use, and the D1 file path so a run can read the stored rows back
 * with nothing but sqlite. Development only.
 */

import { createServer } from 'node:http';
import { readFileSync, existsSync, rmSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { dirname, join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';

import worker from '../dist/index.js';
import { sealerFromWasm } from '../dist/seal_wasm.js';
import { setPublicKeySealer } from '../dist/seal_payload.js';
import { instantiateCryptoWasm } from '../dist/wasm_loader.js';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..');

const MIGRATIONS = [
  '0001_init.sql',
  '0002_rate_limits.sql',
  '0003_leases.sql',
  '0004_replies.sql',
  '0005_drafts.sql',
  '0006_poll_state.sql',
  '0007_draft_envelopes.sql',
  '0008_pairing_codes.sql',
  '0009_account_public_keys.sql',
  '0010_pairing_key_blob.sql',
];

// The Worker registers its sealer in `worker.ts`, which this file does not import, so it has to do
// the same thing here. Without it a sealed account refuses every webhook with "no public key
// sealer is configured", which is a 500 the sender sees and nothing else explains.
const sealingModule = join(root, 'src', 'sealing_module.wasm');
if (!existsSync(sealingModule)) {
  console.error(`missing ${sealingModule}: run npm run build:wasm first`);
  process.exit(1);
}
setPublicKeySealer(sealerFromWasm(await instantiateCryptoWasm(readFileSync(sealingModule))));

const port = Number(process.env.PORT ?? 8787);
const dbPath = resolve(process.env.RELAY_DB ?? join(root, 'local-relay.sqlite'));
if (process.env.RELAY_FRESH === '1' && existsSync(dbPath)) {
  rmSync(dbPath);
}

const db = new DatabaseSync(dbPath);
db.exec('PRAGMA journal_mode = WAL;');
for (const name of MIGRATIONS) {
  db.exec(readFileSync(join(root, 'migrations', name), 'utf8'));
}

/** The D1 surface the Worker uses, over the file. */
const DB = {
  prepare(sql) {
    return new Statement(db, sql, []);
  },
  async batch(statements) {
    return Promise.all(statements.map((statement) => statement.run()));
  },
  raw: db,
};

class Statement {
  constructor(database, sql, params) {
    this.db = database;
    this.sql = sql;
    this.params = params;
  }

  bind(...params) {
    return new Statement(this.db, this.sql, params.map((value) => (value === undefined ? null : value)));
  }

  async first(column) {
    const row = this.db.prepare(this.sql).get(...this.params);
    if (row === undefined) return null;
    return column ? (row[column] ?? null) : row;
  }

  async all() {
    return { results: this.db.prepare(this.sql).all(...this.params), success: true, meta: {} };
  }

  async run() {
    const info = this.db.prepare(this.sql).run(...this.params);
    return { success: true, meta: { changes: Number(info.changes), last_row_id: Number(info.lastInsertRowid) } };
  }
}

const env = {
  DB,
  MASTER_KEY: process.env.MASTER_KEY ?? randomBytes(32).toString('base64url'),
  BOOTSTRAP_TOKEN: process.env.BOOTSTRAP_TOKEN ?? randomBytes(16).toString('hex'),
  META_APP_SECRET: process.env.META_APP_SECRET ?? 'local-meta-app-secret',
  META_VERIFY_TOKEN: process.env.META_VERIFY_TOKEN ?? 'local-meta-verify-token',
  TELEGRAM_WEBHOOK_SECRET: process.env.TELEGRAM_WEBHOOK_SECRET ?? 'local-telegram-secret',
  TIKTOK_APP_SECRET: process.env.TIKTOK_APP_SECRET ?? 'local-tiktok-secret',
  MESSAGE_TTL_HOURS: process.env.MESSAGE_TTL_HOURS ?? '72',
  PAIRING_TTL_SECONDS: process.env.PAIRING_TTL_SECONDS ?? '300',
};

const ctx = { waitUntil() {}, passThroughOnException() {} };

const server = createServer((request, response) => {
  const chunks = [];
  request.on('data', (chunk) => chunks.push(chunk));
  request.on('end', async () => {
    const body = chunks.length > 0 ? Buffer.concat(chunks) : undefined;
    const url = `http://${request.headers.host ?? `127.0.0.1:${port}`}${request.url}`;
    const init = { method: request.method, headers: request.headers };
    if (body) init.body = body;

    let answer;
    try {
      answer = await worker.fetch(new Request(url, init), env, ctx);
    } catch (error) {
      console.error('local relay: the handler threw', error);
      response.writeHead(500, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ error: 'internal_error' }));
      return;
    }
    const text = await answer.text();
    const headers = {};
    answer.headers.forEach((value, name) => {
      headers[name] = value;
    });
    response.writeHead(answer.status, headers);
    response.end(text);
  });
});

server.listen(port, '0.0.0.0', () => {
  console.log(`local relay on http://0.0.0.0:${port}`);
  console.log(`bootstrap token: ${env.BOOTSTRAP_TOKEN}`);
  console.log(`telegram webhook secret: ${env.TELEGRAM_WEBHOOK_SECRET}`);
  console.log(`database: ${dbPath}`);
});
