// clio-memory in the cloud: keeps the engine's operation log and a readable copy of the memories
// in D1. Runs on Cloudflare Workers: no node: imports here.

const PROTOCOL = 1;
const WORKER_VERSION = 1;
const EXPORT_FORMAT = 'clio-memory-export';
const EXPORT_FORMAT_VERSION = '1.1.0';
const SCHEMA_VERSION = 2;

// The small tables, replaced whole by PUT /v1/tables, in the order the engine exports them.
const TABLES = {
  scopes: { type: 'scope', cols: ['id', 'name', 'language', 'retention_days'], order: 'id' },
  actors: { type: 'actor', cols: ['id', 'name', 'kind', 'quota_max', 'quota_window'], order: 'id' },
  blocks: { type: 'block', cols: ['id', 'scope', 'name', 'budget_tokens'], order: 'id' },
  block_memories: { type: 'block_memory', cols: ['block', 'position', 'memory'], order: 'block, position' },
  feedback: { type: 'feedback', cols: ['id', 'memory', 'actor', 'signal', 'at', 'spent'], order: 'id', bools: ['spent'] },
  pins: { type: 'pin', cols: ['memory', 'at'], order: 'memory' },
  reviews: { type: 'review', cols: ['memory', 'at'], order: 'memory' },
  relations: {
    type: 'relation',
    cols: ['source', 'target', 'relation', 'by', 'confidence', 'at'],
    order: 'source, target',
  },
};

const OP_COLS = ['id', 'scope', 'kind', 'memory', 'changes', 'actor', 'reason', 'at', 'reverts', 'trace_id'];
const DECISION_COLS = ['id', 'scope', 'op', 'provider', 'mode', 'status', 'choice', 'confidence', 'reason', 'acted', 'at'];
const MEMORY_COLS = [
  'id', 'scope', 'kind', 'content', 'content_hash', 'topic_key', 'origin', 'actor', 'session', 'episode',
  'source', 'state', 'valid_from', 'valid_to', 'known_since', 'replaced_by', 'supersedes', 'title', 'category',
];

class HttpError extends Error {
  constructor(status, body) {
    super(body.error ?? String(status));
    this.status = status;
    this.body = body;
  }
}
const bad = (message) => new HttpError(400, { error: message });

const json = (body, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

// D1 binds null, numbers and strings: absent is null, booleans are 0/1.
const val = (v) => (v === undefined ? null : typeof v === 'boolean' ? Number(v) : v);
const marks = (n) => Array(n).fill('?').join(', ');
const nowSecs = () => Math.floor(Date.now() / 1000);

// Compares the UTF-8 bytes of both, always walking the longer one.
function sameToken(a, b) {
  const enc = new TextEncoder();
  const x = enc.encode(a);
  const y = enc.encode(b);
  let diff = x.length ^ y.length;
  for (let i = 0; i < Math.max(x.length, y.length); i++) diff |= (x[i] ?? 0) ^ (y[i] ?? 0);
  return diff === 0;
}

function authorized(request, env) {
  const m = /^Bearer (.*)$/.exec(request.headers.get('authorization') ?? '');
  return Boolean(env.CLIO_TOKEN) && m !== null && sameToken(m[1], env.CLIO_TOKEN);
}

async function body(request) {
  let b;
  try {
    b = await request.json();
  } catch {
    throw bad('the body is not JSON');
  }
  if (b === null || typeof b !== 'object' || Array.isArray(b)) throw bad('the body is not an object');
  if (typeof b.device !== 'string' || b.device === '') throw bad('device is missing');
  return b;
}

// The first device to write to an empty cloud is number 0 and the writer.
const registerDevice = (db, device) =>
  db
    .prepare('INSERT INTO devices(name, number, joined_at, writer) SELECT ?, 0, ?, 1 WHERE NOT EXISTS (SELECT 1 FROM devices)')
    .bind(device, nowSecs());

const setMeta = (db, key, value) =>
  db.prepare('INSERT INTO meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value').bind(key, value);

async function state(_request, db) {
  const [writer, ops, decisions, meta] = (
    await db.batch([
      db.prepare('SELECT name FROM devices WHERE writer = 1'),
      db.prepare('SELECT COALESCE(MAX(id), 0) AS n FROM operations'),
      db.prepare('SELECT COALESCE(MAX(id), 0) AS n FROM decisions'),
      db.prepare("SELECT key, value FROM meta WHERE key = 'last_op_hash' OR key LIKE 'hash:%'"),
    ])
  ).map((r) => r.results);
  const tables = {};
  let lastHash = null;
  for (const { key, value } of meta) {
    if (key === 'last_op_hash') lastHash = value;
    else tables[key.slice('hash:'.length)] = value;
  }
  return {
    protocol: PROTOCOL,
    worker_version: WORKER_VERSION,
    writer: writer[0]?.name ?? null,
    last_op: ops[0].n,
    last_op_hash: lastHash,
    last_decision: decisions[0].n,
    tables,
  };
}

async function putTables(request, db) {
  const { device, tables, hashes } = await body(request);
  if (tables === null || typeof tables !== 'object') throw bad('tables is missing');
  if (hashes === null || typeof hashes !== 'object') throw bad('hashes is missing');
  const stmts = [registerDevice(db, device)];
  for (const [name, rows] of Object.entries(tables)) {
    const t = Object.hasOwn(TABLES, name) ? TABLES[name] : null;
    if (!t || !Array.isArray(rows)) throw bad(`cannot replace table ${name}`);
    stmts.push(db.prepare(`DELETE FROM ${name}`));
    const insert = db.prepare(`INSERT INTO ${name}(${t.cols.join(', ')}) VALUES (${marks(t.cols.length)})`);
    for (const r of rows) stmts.push(insert.bind(...t.cols.map((c) => val(r[c]))));
  }
  for (const [name, hash] of Object.entries(hashes)) {
    if (typeof hash !== 'string') throw bad(`the hash of ${name} is not a string`);
    stmts.push(setMeta(db, `hash:${name}`, hash));
  }
  await db.batch(stmts);
  return { ok: true };
}

// What one operation writes: its row, the memories it touched, and the fold of its changes into
// `memories` (the last `after` wins, as in the engine).
function operationStatements(db, op, device) {
  if (!Number.isInteger(op.id) || !Array.isArray(op.changes)) throw bad('an operation is malformed');
  const stmts = [
    db
      .prepare(`INSERT INTO operations(${OP_COLS.join(', ')}, device, seq) VALUES (${marks(OP_COLS.length + 2)})`)
      .bind(...OP_COLS.map((c) => (c === 'changes' ? JSON.stringify(op.changes) : val(op[c]))), device, op.id),
  ];
  for (const m of new Set([op.memory, ...op.changes.map((c) => c.memory)])) {
    if (m != null) stmts.push(db.prepare('INSERT OR IGNORE INTO operation_memories(memory, op) VALUES (?, ?)').bind(m, op.id));
  }
  const upsert = db.prepare(
    `INSERT OR REPLACE INTO memories(${MEMORY_COLS.join(', ')}, device) VALUES (${marks(MEMORY_COLS.length + 1)})`,
  );
  for (const c of op.changes) stmts.push(upsert.bind(...MEMORY_COLS.map((k) => val(c.after[k])), device));
  return stmts;
}

function decisionStatement(db, d) {
  if (!Number.isInteger(d.id)) throw bad('a decision is malformed');
  return db
    .prepare(`INSERT INTO decisions(${DECISION_COLS.join(', ')}) VALUES (${marks(DECISION_COLS.length)})`)
    .bind(...DECISION_COLS.map((c) => val(d[c])));
}

async function postOps(request, db) {
  const { device, last_hash, records } = await body(request);
  if (!Array.isArray(records)) throw bad('records is missing');
  const stmts = [registerDevice(db, device)];
  for (const r of records) {
    if (r?.type === 'operation') stmts.push(...operationStatements(db, r, device));
    else if (r?.type === 'decision') stmts.push(decisionStatement(db, r));
    else throw bad('a record is neither an operation nor a decision');
  }
  if (typeof last_hash === 'string') stmts.push(setMeta(db, 'last_op_hash', last_hash));
  await db.batch(stmts);
  return { last_op: (await db.prepare('SELECT COALESCE(MAX(id), 0) AS n FROM operations').first()).n };
}

const intParam = (url, name, fallback) => {
  const raw = url.searchParams.get(name);
  if (raw === null) return fallback;
  if (!/^\d+$/.test(raw)) throw bad(`${name} is not a number`);
  return Number(raw);
};

// `after` counts the log records (operations by id, then decisions by id) already read; the small
// tables and the header come once, on the page that starts at 0.
async function exportPage(_request, db, url) {
  const after = intParam(url, 'after', 0);
  const limit = Math.min(Math.max(intParam(url, 'limit', 500), 1), 1000);
  const records = [];
  if (after === 0) {
    records.push({
      type: 'header',
      format: EXPORT_FORMAT,
      format_version: EXPORT_FORMAT_VERSION,
      schema_version: SCHEMA_VERSION,
      exported_at: nowSecs(),
    });
    for (const [name, t] of Object.entries(TABLES)) {
      const { results } = await db.prepare(`SELECT ${t.cols.join(', ')} FROM ${name} ORDER BY ${t.order}`).all();
      for (const r of results) {
        for (const b of t.bools ?? []) r[b] = Boolean(r[b]);
        records.push({ type: t.type, ...r });
      }
    }
  }
  const count = async (table) => (await db.prepare(`SELECT COUNT(*) AS n FROM ${table}`).first()).n;
  const nOps = await count('operations');
  const nDecisions = await count('decisions');
  let taken = 0;
  if (after < nOps) {
    const { results } = await db
      .prepare(`SELECT ${OP_COLS.join(', ')} FROM operations ORDER BY id LIMIT ? OFFSET ?`)
      .bind(limit, after)
      .all();
    for (const r of results) records.push({ type: 'operation', ...r, changes: JSON.parse(r.changes) });
    taken += results.length;
  }
  if (taken < limit && after + taken < nOps + nDecisions) {
    const { results } = await db
      .prepare(`SELECT ${DECISION_COLS.join(', ')} FROM decisions ORDER BY id LIMIT ? OFFSET ?`)
      .bind(limit - taken, Math.max(after - nOps, 0))
      .all();
    for (const r of results) records.push({ type: 'decision', ...r, acted: Boolean(r.acted) });
    taken += results.length;
  }
  const next = after + taken < nOps + nDecisions ? after + taken : null;
  return { records, next };
}

const ROUTES = {
  'GET /v1/state': state,
  'PUT /v1/tables': putTables,
  'POST /v1/ops': postOps,
  'GET /v1/export': exportPage,
};

export default {
  async fetch(request, env) {
    if (!authorized(request, env)) return json({ error: 'unauthorized' }, 401);
    const url = new URL(request.url);
    const route = ROUTES[`${request.method} ${url.pathname}`];
    if (!route) return json({ error: 'not found' }, 404);
    try {
      return json(await route(request, env.DB, url));
    } catch (e) {
      if (e instanceof HttpError) return json(e.body, e.status);
      return json({ error: String(e?.message ?? e) }, 500);
    }
  },
};
