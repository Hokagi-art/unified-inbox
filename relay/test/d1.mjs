/**
 * A tiny D1 stand-in over Node's built-in SQLite.
 *
 * The Worker talks to D1 through `prepare().bind().first()/all()/run()`, so implementing those
 * four methods over `node:sqlite` lets the real SQL and the real migrations run in tests. Nothing
 * here is shipped to production.
 */

import { readFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';

/** Create an in-memory database with the given migration files applied. */
export function createDatabase(migrationPaths) {
  const db = new DatabaseSync(':memory:');
  for (const path of migrationPaths) {
    db.exec(readFileSync(path, 'utf8'));
  }
  return {
    prepare(sql) {
      return new Statement(db, sql, []);
    },
    /** Run several statements, like D1's batch. */
    async batch(statements) {
      return Promise.all(statements.map((statement) => statement.run()));
    },
    /** Escape hatch for tests that want to inspect rows directly. */
    raw: db,
  };
}

class Statement {
  constructor(db, sql, params) {
    this.db = db;
    this.sql = sql;
    this.params = params;
  }

  bind(...params) {
    return new Statement(this.db, this.sql, params.map(normalize));
  }

  async first(column) {
    const statement = this.db.prepare(this.sql);
    const row = statement.get(...this.params);
    if (row === undefined) return null;
    if (column) return row[column] ?? null;
    return row;
  }

  async all() {
    const statement = this.db.prepare(this.sql);
    return { results: statement.all(...this.params), success: true, meta: {} };
  }

  async run() {
    const statement = this.db.prepare(this.sql);
    const info = statement.run(...this.params);
    return {
      success: true,
      meta: {
        changes: Number(info.changes ?? 0),
        last_row_id: Number(info.lastInsertRowid ?? 0),
      },
    };
  }
}

function normalize(value) {
  if (typeof value === 'boolean') return value ? 1 : 0;
  if (value === undefined) return null;
  return value;
}
