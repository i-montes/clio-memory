// What the engine needs from the Durable Object's SQLite, in the shape Rust reads back.

/** Runs one statement: [rows (each an array of columns), rows read, rows written]. */
export function exec(storage, sql, params) {
  const cursor = storage.sql.exec(sql, ...params);
  const rows = cursor.raw().toArray();
  return [rows, cursor.rowsRead, cursor.rowsWritten];
}

/** Runs `f` in one transaction; `f` returning false rolls back everything it wrote. */
export function txSync(storage, f) {
  storage.transactionSync(() => {
    if (!f()) throw new Error("clio-memory: rolled back");
  });
}
