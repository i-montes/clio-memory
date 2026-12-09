// The slice of the D1 API that worker.js uses, over node:sqlite, so tests and the dev server run
// the same worker without Cloudflare.
import { DatabaseSync } from 'node:sqlite';

const plain = (rows) => rows.map((r) => ({ ...r }));

export function d1(path = ':memory:') {
  const db = new DatabaseSync(path);
  // Not part of D1: how many statements ran (each of a batch counts, as D1 counts them per
  // invocation); a test sets it to 0 before a request and reads it after.
  const shim = { statements: 0 };
  const statement = (sql, args = []) => ({
    sql,
    args,
    bind: (...a) => statement(sql, a),
    async run() {
      shim.statements++;
      const r = db.prepare(sql).run(...args);
      return { success: true, meta: { changes: Number(r.changes), last_row_id: Number(r.lastInsertRowid) } };
    },
    async all() {
      shim.statements++;
      return { success: true, results: plain(db.prepare(sql).all(...args)) };
    },
    async first() {
      shim.statements++;
      const r = db.prepare(sql).get(...args);
      return r ? { ...r } : null;
    },
  });
  return Object.assign(shim, {
    prepare: (sql) => statement(sql),
    // All or nothing, like D1's batch.
    async batch(statements) {
      shim.statements += statements.length;
      db.exec('BEGIN');
      try {
        const out = statements.map((s) => ({ success: true, results: plain(db.prepare(s.sql).all(...s.args)) }));
        db.exec('COMMIT');
        return out;
      } catch (e) {
        db.exec('ROLLBACK');
        throw e;
      }
    },
    // Not part of D1: applies schema.sql.
    exec: (sql) => db.exec(sql),
  });
}
