// clio-memory in the cloud: keeps the engine's operation log and a readable copy of the memories
// in D1. Runs on Cloudflare Workers: no node: imports here.

const PROTOCOL = 1;
const WORKER_VERSION = 1;
const EXPORT_FORMAT = 'clio-memory-export';
const EXPORT_FORMAT_VERSION = '1.1.0';
const SCHEMA_VERSION = 2;

// The small tables, replaced whole by PUT /v1/tables, in the order the engine exports them
// (scopes and actors before the log, the rest after it).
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
const bad = (detail) => new HttpError(400, { error: 'bad_request', detail });
const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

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
  if (!isObject(b)) throw bad('the body is not an object');
  if (typeof b.device !== 'string' || b.device === '') throw bad('device is missing');
  return b;
}

// The first device to write to an empty cloud is number 0 and the writer.
const registerDevice = (db, device) =>
  db
    .prepare('INSERT INTO devices(name, number, joined_at, writer) SELECT ?, 0, ?, 1 WHERE NOT EXISTS (SELECT 1 FROM devices)')
    .bind(device, nowSecs());

const writerOf = async (db) => (await db.prepare('SELECT name FROM devices WHERE writer = 1').first())?.name ?? null;

// An empty cloud has no writer yet: the first device to write becomes it.
function refuseOthers(writer, device) {
  if (writer !== null && writer !== device) throw new HttpError(409, { error: 'writer', writer });
}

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
    if (!t || !Array.isArray(rows) || !rows.every(isObject)) throw bad(`cannot replace table ${name}`);
    stmts.push(db.prepare(`DELETE FROM ${name}`));
    const insert = db.prepare(`INSERT INTO ${name}(${t.cols.join(', ')}) VALUES (${marks(t.cols.length)})`);
    for (const r of rows) stmts.push(insert.bind(...t.cols.map((c) => val(r[c]))));
  }
  for (const [name, hash] of Object.entries(hashes)) {
    if (!Object.hasOwn(TABLES, name)) throw bad(`${name} is not a table`);
    if (typeof hash !== 'string') throw bad(`the hash of ${name} is not a string`);
    stmts.push(setMeta(db, `hash:${name}`, hash));
  }
  refuseOthers(await writerOf(db), device);
  await db.batch(stmts);
  return { ok: true };
}

function checkOperation(op) {
  const fits = (c) => isObject(c) && isObject(c.after) && (c.before == null || isObject(c.before));
  if (!Number.isInteger(op.id) || !Array.isArray(op.changes) || !op.changes.every(fits)) throw bad(`operation ${op.id} is malformed`);
  // the engine writes a purge as one memory and no changes
  if (op.kind === 'Purge' && (!Number.isInteger(op.memory) || op.changes.length > 0)) throw bad(`purge ${op.id} must name one memory and carry no changes`);
  return op;
}

// The engine's `scrub`: what identifies a memory's content goes; ids, state, validity and links
// stay. title and category are None there, which the engine does not serialize.
function scrub(row) {
  Object.assign(row, { content: '', content_hash: '', topic_key: null, session: null, episode: null, source: null });
  delete row.title;
  delete row.category;
}
const scrubChanges = (changes, memory) => {
  for (const c of changes.filter((c) => c.memory === memory)) {
    scrub(c.after);
    if (c.before) scrub(c.before);
  }
};

// `purge_one` and `fold::forget`, minus the log rewrite and the decisions (postOps does those).
const purgeStatements = (db, memory) => [
  ...['memories WHERE id = ?', 'pins WHERE memory = ?', 'reviews WHERE memory = ?', 'feedback WHERE memory = ?',
    'block_memories WHERE memory = ?'].map((w) => db.prepare(`DELETE FROM ${w}`).bind(memory)),
  // a relation names both memories: it goes when either does
  db.prepare('DELETE FROM relations WHERE source = ? OR target = ?').bind(memory, memory),
];

// What one operation writes: its row, the memories it touched, and the fold of its changes into
// `memories` (the last `after` wins, as in the engine).
function operationStatements(db, op, device) {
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

const increasing = (rs) => rs.every((r, i) => i === 0 || r.id > rs[i - 1].id);

async function postOps(request, db) {
  const { device, prev_hash, last_hash, records } = await body(request);
  if (!Array.isArray(records)) throw bad('records is missing');
  if (typeof last_hash !== 'string') throw bad('last_hash is missing');
  if (prev_hash !== null && typeof prev_hash !== 'string') throw bad('prev_hash is neither a string nor null');
  const ops = [];
  const decisions = [];
  for (const r of records) {
    if (r?.type === 'operation') ops.push(checkOperation(r));
    else if (r?.type === 'decision') decisions.push(r);
    else throw bad('a record is neither an operation nor a decision');
  }
  if (!increasing(ops) || !increasing(decisions)) throw bad('records are not in id order');
  const purges = ops.filter((o) => o.kind === 'Purge');
  const purged = [...new Set(purges.map((p) => p.memory))];

  // Reads first; every write below goes in one batch.
  const [writer, last, hash, ...touched] = (
    await db.batch([
      db.prepare('SELECT name FROM devices WHERE writer = 1'),
      db.prepare('SELECT COALESCE(MAX(id), 0) AS n FROM operations'),
      db.prepare("SELECT value FROM meta WHERE key = 'last_op_hash'"),
      ...purged.map((m) =>
        db.prepare('SELECT o.id, o.changes FROM operation_memories m JOIN operations o ON o.id = m.op WHERE m.memory = ?').bind(m),
      ),
    ])
  ).map((r) => r.results);
  refuseOthers(writer[0]?.name ?? null, device);
  const lastOp = last[0].n;
  if (ops.length > 0 && ops[0].id !== lastOp + 1) throw new HttpError(409, { error: 'gap', last_op: lastOp });
  if (prev_hash !== (hash[0]?.value ?? null)) throw new HttpError(409, { error: 'diverged' });

  // redact_operations: the snapshots of M before its purge, in D1 and in this batch
  const stored = new Map();
  for (const p of purges) {
    for (const { id, changes } of touched[purged.indexOf(p.memory)]) {
      if (!stored.has(id)) stored.set(id, JSON.parse(changes));
      scrubChanges(stored.get(id), p.memory);
    }
    for (const o of ops) if (o.id < p.id) scrubChanges(o.changes, p.memory);
  }

  const stmts = [registerDevice(db, device)];
  // A purge's deletes go right after it: an operation after it may bring the id back.
  for (const o of ops) stmts.push(...operationStatements(db, o, device), ...(o.kind === 'Purge' ? purgeStatements(db, o.memory) : []));
  for (const d of decisions) stmts.push(decisionStatement(db, d));
  // after the decisions of this batch, so theirs are covered too
  for (const p of purges) {
    stmts.push(
      db
        .prepare('UPDATE decisions SET reason = NULL WHERE op IN (SELECT op FROM operation_memories WHERE memory = ? AND op < ?)')
        .bind(p.memory, p.id),
    );
  }
  for (const [id, changes] of stored) {
    stmts.push(db.prepare('UPDATE operations SET changes = ? WHERE id = ?').bind(JSON.stringify(changes), id));
  }
  stmts.push(setMeta(db, 'last_op_hash', last_hash));
  await db.batch(stmts);
  return { last_op: ops.at(-1)?.id ?? lastOp };
}

// Takes the writer's place; a new device gets the next number.
async function setWriter(request, db) {
  const { device } = await body(request);
  await db.batch([
    db.prepare('UPDATE devices SET writer = 0 WHERE name <> ?').bind(device),
    db
      .prepare(
        'INSERT INTO devices(name, number, joined_at, writer) VALUES (?, (SELECT COALESCE(MAX(number), -1) + 1 FROM devices), ?, 1) ' +
          'ON CONFLICT(name) DO UPDATE SET writer = 1',
      )
      .bind(device, nowSecs()),
  ]);
  return { writer: device };
}

const intParam = (url, name, fallback) => {
  const raw = url.searchParams.get(name);
  if (raw === null) return fallback;
  if (!/^\d+$/.test(raw)) throw bad(`${name} is not a number`);
  return Number(raw);
};

// The engine's order (export_all): header, scopes, actors, operations by id, decisions by id, the
// other small tables (never usage). `op`/`decision` are the last ids already read: an upload
// between two pages neither repeats nor skips a record. Header, scopes and actors come on the
// page that starts at 0/0, the other small tables on the last page (next is null).
async function exportPage(_request, db, url) {
  const op = intParam(url, 'op', 0);
  const decision = intParam(url, 'decision', 0);
  const limit = Math.min(Math.max(intParam(url, 'limit', 500), 1), 1000);
  const records = [];
  const small = async (names) => {
    for (const name of names) {
      const t = TABLES[name];
      const { results } = await db.prepare(`SELECT ${t.cols.join(', ')} FROM ${name} ORDER BY ${t.order}`).all();
      for (const r of results) {
        for (const b of t.bools ?? []) r[b] = Boolean(r[b]);
        records.push({ type: t.type, ...r });
      }
    }
  };
  if (op === 0 && decision === 0) {
    records.push({
      type: 'header',
      format: EXPORT_FORMAT,
      format_version: EXPORT_FORMAT_VERSION,
      schema_version: SCHEMA_VERSION,
      exported_at: nowSecs(),
    });
    await small(['scopes', 'actors']);
  }
  const page = async (sql, after, n) => (await db.prepare(`${sql} WHERE id > ? ORDER BY id LIMIT ?`).bind(after, n).all()).results;
  const ops = await page(`SELECT ${OP_COLS.join(', ')} FROM operations`, op, limit);
  const decisions = ops.length < limit ? await page(`SELECT ${DECISION_COLS.join(', ')} FROM decisions`, decision, limit - ops.length) : [];
  for (const r of ops) records.push({ type: 'operation', ...r, changes: JSON.parse(r.changes) });
  for (const r of decisions) records.push({ type: 'decision', ...r, acted: Boolean(r.acted) });
  if (ops.length + decisions.length < limit) {
    await small(['blocks', 'block_memories', 'feedback', 'pins', 'reviews', 'relations']);
    return { records, next: null };
  }
  return { records, next: { op: ops.at(-1)?.id ?? op, decision: decisions.at(-1)?.id ?? decision } };
}

const ROUTES = {
  'GET /v1/state': state,
  'PUT /v1/tables': putTables,
  'POST /v1/ops': postOps,
  'GET /v1/export': exportPage,
  'POST /v1/writer': setWriter,
};

export default {
  async fetch(request, env) {
    if (!authorized(request, env)) return json({ error: 'unauthorized' }, 401);
    const protocol = request.headers.get('x-clio-protocol');
    if (protocol !== null && protocol !== String(PROTOCOL)) return json({ error: 'protocol', protocol: PROTOCOL }, 426);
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
