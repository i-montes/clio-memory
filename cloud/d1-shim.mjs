// The slice of the D1 API that worker.js uses, over node:sqlite, so tests and the dev server run
// the same worker without Cloudflare.
import { DatabaseSync } from 'node:sqlite';

const plain = (rows) => rows.map((r) => ({ ...r }));

export function d1(path = ':memory:') {
  const db = new DatabaseSync(path);
  const statement = (sql, args = []) => ({
    sql,
    args,
    bind: (...a) => statement(sql, a),
    async run() {
      const r = db.prepare(sql).run(...args);
      return { success: true, meta: { changes: Number(r.changes), last_row_id: Number(r.lastInsertRowid) } };
    },
    async all() {
      return { success: true, results: plain(db.prepare(sql).all(...args)) };
    },
    async first() {
      const r = db.prepare(sql).get(...args);
      return r ? { ...r } : null;
    },
  });
  return {
    prepare: (sql) => statement(sql),
    // All or nothing, like D1's batch.
    async batch(statements) {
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
  };
}
