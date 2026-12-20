// clio-memory in the cloud: keeps the engine's operation log and a readable copy of the memories
// in D1. Runs on Cloudflare Workers: no node: imports here.

const PROTOCOL = 1;
// 4: the export says schema 3 (each snapshot may carry its channel), and the hive's engine knows
// channels.
const WORKER_VERSION = 4;
const EXPORT_FORMAT = 'clio-memory-export';
const EXPORT_FORMAT_VERSION = '1.3.0';
const SCHEMA_VERSION = 3;

// D1's limits (developers.cloudflare.com/d1/platform/limits): 50 queries per Worker invocation on
// the free plan and 1,000 on paid, each statement of a batch counted; 100 KB per SQL statement;
// 2 MB per string, BLOB or row; 100 bound parameters per query. So every request here runs at
// most a fixed number of statements whatever the number of rows (set-based SQL over json_each), and
// binds its data as one JSON parameter per kind, which the client keeps under 1 MB (a log piece
// of at most 500 KB of records, a small table in pieces of the same size). worker.test.mjs counts
// them: at most 20 a request.
// An export page stops adding records past this many bytes of them (the client reads at most 64 MB).
const PAGE_BYTES = 8 * 1024 * 1024;

// The small tables, replaced whole by PUT /v1/tables, in the order the engine exports them
// (scopes and actors before the log, the rest after it).
const TABLES = {
  scopes: { type: 'scope', cols: ['id', 'name', 'language', 'retention_days'], order: 'id' },
  actors: { type: 'actor', cols: ['id', 'name', 'kind', 'quota_max', 'quota_window'], order: 'id' },
  blocks: { type: 'block', cols: ['id', 'scope', 'name', 'budget_tokens'], order: 'id' },
  block_memories: { type: 'block_memory', cols: ['block', 'position', 'memory'], order: 'block, position' },
  feedback: { type: 'feedback', cols: ['id', 'memory', 'actor', 'signal', 'at', 'spent'], order: 'id' },
  pins: { type: 'pin', cols: ['memory', 'at'], order: 'memory' },
  reviews: { type: 'review', cols: ['memory', 'at'], order: 'memory' },
  relations: {
    type: 'relation',
    cols: ['source', 'target', 'relation', 'by', 'confidence', 'at'],
    order: 'source, target',
  },
  // Worker version 3: the person's sectors
  sectors: { type: 'sector', cols: ['id', 'name', 'color', 'at'], order: 'id' },
  sector_memories: { type: 'sector_memory', cols: ['sector', 'memory', 'at'], order: 'sector, at, memory' },
};

const OP_COLS = ['id', 'scope', 'kind', 'memory', 'changes', 'actor', 'reason', 'at', 'reverts', 'trace_id'];
const DECISION_COLS = ['id', 'scope', 'op', 'provider', 'mode', 'status', 'choice', 'confidence', 'reason', 'acted', 'at'];
const MEMORY_COLS = [
  'id', 'scope', 'kind', 'content', 'content_hash', 'topic_key', 'origin', 'actor', 'session', 'episode',
  'source', 'state', 'valid_from', 'valid_to', 'known_since', 'replaced_by', 'supersedes', 'title', 'category',
];

export class HttpError extends Error {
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

async function sha256Hex(text) {
  const d = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

// Device keys found in D1 lately, by their hash: a call of the hive does not read D1 each time.
// Only a key that was found is kept; a wrong one reads D1 every time.
const KNOWN_FOR_MS = 60_000;
const known = new Map();

// The Worker's CLIO_TOKEN, or a device's own key (its sha256 in device_keys). A database without
// that table yet (an older schema, or a deploy before its schema) knows no device key: a no.
export async function authorized(request, env) {
  const m = /^Bearer (.+)$/.exec(request.headers.get('authorization') ?? '');
  if (m === null) return false;
  if (env.CLIO_TOKEN && sameToken(m[1], env.CLIO_TOKEN)) return true;
  if (!env.DB) return false;
  const hash = await sha256Hex(m[1]);
  const seen = known.get(hash);
  if (seen !== undefined && Date.now() - seen < KNOWN_FOR_MS) return true;
  let row = null;
  try {
    row = await env.DB.prepare('SELECT 1 AS ok FROM device_keys WHERE hash = ?').bind(hash).first();
  } catch {
    return false;
  }
  if (row === null) {
    known.delete(hash);
    return false;
  }
  known.set(hash, Date.now());
  return true;
}

export { WORKER_VERSION };

// The keys whose integers may go past ±2^53 (times and quotas, which an import can set). Ids and
// links must be safe integers: a record with another one is refused.
const WIDE = new Set(['valid_from', 'valid_to', 'known_since', 'at', 'retention_days', 'quota_max', 'quota_window', 'budget_tokens']);

// JSON.parse without rounding: an integer past ±2^53 comes as a BigInt (only to check the shape;
// what is stored is the text, read again by SQLite).
function parse(text) {
  return JSON.parse(text, (key, v, context) => {
    if (typeof v !== 'number' || Number.isSafeInteger(v) || !/^-?\d+$/.test(context?.source ?? '')) return v;
    if (!WIDE.has(key)) throw bad(`${key} is not a safe integer`);
    return BigInt(context.source);
  });
}

// A device is named as the client cleans it (`cloud::device_name`): a-z, 0-9 and inner dashes.
const DEVICE = /^[a-z0-9]+(-[a-z0-9]+)*$/;

async function body(request) {
  let b;
  try {
    b = parse(await request.text());
  } catch (e) {
    if (e instanceof HttpError) throw e;
    throw bad('the body is not JSON');
  }
  if (!isObject(b)) throw bad('the body is not an object');
  if (typeof b.device !== 'string' || !DEVICE.test(b.device) || b.device.length > 40) throw bad('device is not a clean name');
  return b;
}

// Records travel as their JSON text, which is kept as it came.
function recordsOf(list, what) {
  if (!Array.isArray(list) || !list.every((r) => typeof r === 'string')) throw bad(`${what} is not a list of records`);
  return list.map((text) => {
    let r;
    try {
      r = parse(text);
    } catch (e) {
      if (e instanceof HttpError) throw e;
      throw bad(`a record of ${what} is not JSON`);
    }
    if (!isObject(r)) throw bad(`a record of ${what} is not an object`);
    return [text, r];
  });
}

// A legible column gets a safe integer as a number and any other as its digits.
const SAFE = Number.MAX_SAFE_INTEGER;
const exact = (e) => `(CASE WHEN typeof(${e}) = 'integer' AND (${e} > ${SAFE} OR ${e} < -${SAFE}) THEN CAST(${e} AS TEXT) ELSE ${e} END)`;
const field = (src, path) => exact(`json_extract(${src}, '${path}')`);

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

export async function state(_request, db) {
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

// One piece of one small table: `{device, table, rows, piece, last, hash}`. Pieces before the
// last wait in `staged`; the last replaces the table with all of them and notes its hash. Piece
// 0 starts over, so a replace cut halfway is simply sent again.
export async function putTables(request, db) {
  const { device, table, rows, piece, last, hash } = await body(request);
  const t = typeof table === 'string' && Object.hasOwn(TABLES, table) ? TABLES[table] : null;
  if (!t) throw bad(`cannot replace table ${table}`);
  const got = recordsOf(rows, table);
  if (!got.every(([, r]) => r.type === t.type)) throw bad(`a row of ${table} is not a ${t.type}`);
  if (!Number.isSafeInteger(piece) || piece < 0 || typeof last !== 'boolean') throw bad('piece or last is missing');
  if (last && typeof hash !== 'string') throw bad(`the hash of ${table} is not a string`);
  const [writer, staged] = (
    await db.batch([
      db.prepare('SELECT name FROM devices WHERE writer = 1'),
      db.prepare('SELECT COALESCE(MAX(piece), -1) AS n FROM staged WHERE tbl = ?').bind(table),
    ])
  ).map((r) => r.results);
  refuseOthers(writer[0]?.name ?? null, device);
  if (piece > 0 && staged[0].n !== piece - 1) throw new HttpError(409, { error: 'staged', piece: staged[0].n + 1 });
  const data = JSON.stringify(rows);
  const stmts = [registerDevice(db, device)];
  if (piece === 0) stmts.push(db.prepare('DELETE FROM staged WHERE tbl = ?').bind(table));
  if (!last) {
    stmts.push(db.prepare('INSERT INTO staged(tbl, piece, rows) VALUES (?, ?, ?)').bind(table, piece, data));
  } else {
    stmts.push(
      db.prepare(`DELETE FROM ${table}`),
      db
        .prepare(
          `INSERT INTO ${table}(${t.cols.join(', ')}, record) SELECT ${t.cols.map((c) => field('r.v', `$.${c}`)).join(', ')}, r.v ` +
            'FROM (SELECT j.value AS v FROM staged s, json_each(s.rows) j WHERE s.tbl = ?1 UNION ALL SELECT value FROM json_each(?2)) r',
        )
        .bind(table, data),
      db.prepare('DELETE FROM staged WHERE tbl = ?').bind(table),
      setMeta(db, `hash:${table}`, hash),
    );
  }
  await db.batch(stmts);
  return { ok: true };
}

function checkOperation(op) {
  const fits = (c) => isObject(c) && Number.isSafeInteger(c.memory) && isObject(c.after) && (c.before == null || isObject(c.before));
  if (!Number.isSafeInteger(op.id) || !Array.isArray(op.changes) || !op.changes.every(fits)) throw bad(`operation ${op.id} is malformed`);
  // the engine writes a purge as one memory and no changes
  if (op.kind === 'Purge' && (!Number.isSafeInteger(op.memory) || op.changes.length > 0)) throw bad(`purge ${op.id} must name one memory and carry no changes`);
  return op;
}

function checkDecision(d) {
  if (!Number.isSafeInteger(d.id)) throw bad('a decision is malformed');
  return d;
}

const increasing = (rs) => rs.every(([, r], i) => i === 0 || r.id > rs[i - 1][1].id);

// The operations of this request's purges ?1 (`[{id, memory}]`) touched before them: the log's
// rows whose snapshots of that memory a purge empties, and whose decisions lose their reason.
const TOUCHED =
  'SELECT om.op FROM operation_memories om, json_each(?1) p ' +
  "WHERE om.memory = json_extract(p.value, '$.memory') AND om.op < json_extract(p.value, '$.id')";

// The engine's `scrub` on one side of a change `v`: what identifies a memory's content goes; ids,
// state, validity and links stay. title and category are None there, which the engine does not
// serialize.
const scrubSide = (v, side) =>
  `json_remove(json_set(${v}, '$.${side}.content', '', '$.${side}.content_hash', '', '$.${side}.topic_key', NULL, ` +
  `'$.${side}.session', NULL, '$.${side}.episode', NULL, '$.${side}.source', NULL), '$.${side}.title', '$.${side}.category')`;
const scrubChange = (v) =>
  `(CASE WHEN json_type(${v}, '$.before') = 'object' THEN ${scrubSide(scrubSide(v, 'after'), 'before')} ELSE ${scrubSide(v, 'after')} END)`;
// The changes of the row `operations`, with those of a memory a later purge of ?1 took scrubbed.
const SCRUBBED_CHANGES =
  '(SELECT json_group_array(json(CASE WHEN EXISTS (SELECT 1 FROM json_each(?1) p ' +
  "WHERE json_extract(p.value, '$.memory') = json_extract(c.value, '$.memory') AND json_extract(p.value, '$.id') > operations.id) " +
  `THEN ${scrubChange('c.value')} ELSE c.value END)) FROM json_each(operations.record, '$.changes') c)`;

// `{device, prev_hash, last_hash, records}`: the log's next records, each as its JSON text.
export async function postOps(request, db) {
  const { device, prev_hash, last_hash, records } = await body(request);
  const got = recordsOf(records, 'records');
  if (typeof last_hash !== 'string') throw bad('last_hash is missing');
  if (prev_hash !== null && typeof prev_hash !== 'string') throw bad('prev_hash is neither a string nor null');
  const ops = [];
  const decisions = [];
  for (const [text, r] of got) {
    if (r.type === 'operation') ops.push([text, checkOperation(r)]);
    else if (r.type === 'decision') decisions.push([text, checkDecision(r)]);
    else throw bad('a record is neither an operation nor a decision');
  }
  if (!increasing(ops) || !increasing(decisions)) throw bad('records are not in id order');
  const purges = ops.filter(([, o]) => o.kind === 'Purge').map(([, o]) => ({ id: o.id, memory: o.memory }));

  // Reads first; every write below goes in one batch.
  const [writer, last, hash] = (
    await db.batch([
      db.prepare('SELECT name FROM devices WHERE writer = 1'),
      db.prepare('SELECT COALESCE(MAX(id), 0) AS n FROM operations'),
      db.prepare("SELECT value FROM meta WHERE key = 'last_op_hash'"),
    ])
  ).map((r) => r.results);
  refuseOthers(writer[0]?.name ?? null, device);
  const lastOp = last[0].n;
  if (ops.length > 0 && ops[0][1].id !== lastOp + 1) throw new HttpError(409, { error: 'gap', last_op: lastOp });
  if (prev_hash !== (hash[0]?.value ?? null)) throw new HttpError(409, { error: 'diverged' });

  const opTexts = JSON.stringify(ops.map(([text]) => text));
  const purged = JSON.stringify(purges);
  const gone = JSON.stringify([...new Set(purges.map((p) => p.memory))]);
  const stmts = [registerDevice(db, device)];
  if (ops.length > 0) {
    stmts.push(
      db
        .prepare(
          // a record of the hive names the machine that made it; a device's own records do not
          `INSERT INTO operations(${OP_COLS.join(', ')}, device, seq, record) SELECT ` +
            OP_COLS.map((c) => (c === 'changes' ? "json_extract(r.value, '$.changes')" : field('r.value', `$.${c}`))).join(', ') +
            ", COALESCE(json_extract(r.value, '$.device'), ?2), json_extract(r.value, '$.id'), r.value FROM json_each(?1) r",
        )
        .bind(opTexts, device),
      db
        .prepare(
          'INSERT OR IGNORE INTO operation_memories(memory, op) SELECT m, op FROM (' +
            "SELECT json_extract(r.value, '$.memory') AS m, json_extract(r.value, '$.id') AS op FROM json_each(?1) r " +
            "UNION SELECT json_extract(c.value, '$.memory'), json_extract(r.value, '$.id') FROM json_each(?1) r, json_each(r.value, '$.changes') c" +
            ') WHERE m IS NOT NULL',
        )
        .bind(opTexts),
    );
  }
  if (purges.length > 0) {
    // `purge_one` and `fold::forget`: the memory's row and what names it
    const IN = 'IN (SELECT value FROM json_each(?))';
    for (const w of ['memories WHERE id', 'pins WHERE memory', 'reviews WHERE memory', 'feedback WHERE memory', 'block_memories WHERE memory', 'sector_memories WHERE memory']) {
      stmts.push(db.prepare(`DELETE FROM ${w} ${IN}`).bind(gone));
    }
    // a relation names both memories: it goes when either does
    stmts.push(db.prepare(`DELETE FROM relations WHERE source ${IN} OR target ${IN}`).bind(gone, gone));
  }
  if (ops.length > 0) {
    // The fold of the changes into `memories`: the last `after` wins, as in the engine, and a
    // change before a purge of its memory in this request does not bring it back.
    stmts.push(
      db
        .prepare(
          `INSERT OR REPLACE INTO memories(${MEMORY_COLS.join(', ')}, device) SELECT ` +
            MEMORY_COLS.map((k) => field('c.value', `$.after.${k}`)).join(', ') +
            ", COALESCE(json_extract(r.value, '$.device'), ?2) FROM json_each(?1) r, json_each(r.value, '$.changes') c " +
            "WHERE NOT EXISTS (SELECT 1 FROM json_each(?3) p WHERE json_extract(p.value, '$.memory') = json_extract(c.value, '$.memory') " +
            "AND json_extract(p.value, '$.id') > json_extract(r.value, '$.id')) " +
            "ORDER BY json_extract(r.value, '$.id'), c.key",
        )
        .bind(opTexts, device, purged),
    );
  }
  if (decisions.length > 0) {
    stmts.push(
      db
        .prepare(
          `INSERT INTO decisions(${DECISION_COLS.join(', ')}, record) SELECT ` +
            DECISION_COLS.map((c) => field('r.value', `$.${c}`)).join(', ') +
            ', r.value FROM json_each(?1) r',
        )
        .bind(JSON.stringify(decisions.map(([text]) => text))),
    );
  }
  if (purges.length > 0) {
    // after the decisions and operations of this request, so theirs are covered too
    stmts.push(
      db.prepare(`UPDATE decisions SET reason = NULL, record = json_set(record, '$.reason', NULL) WHERE op IN (${TOUCHED})`).bind(purged),
      // redact_operations: the snapshots of the memory before its purge
      db
        .prepare(
          `UPDATE operations SET changes = ${SCRUBBED_CHANGES}, record = json_set(record, '$.changes', json(${SCRUBBED_CHANGES})) ` +
            `WHERE id IN (${TOUCHED})`,
        )
        .bind(purged),
    );
  }
  stmts.push(setMeta(db, 'last_op_hash', last_hash));
  await db.batch(stmts);
  return { last_op: ops.at(-1)?.[1].id ?? lastOp };
}

// Takes the writer's place; a new device gets the next number. With `only_if_free`, only when
// nobody writes yet or this device already does (409 writer otherwise).
export async function setWriter(request, db) {
  const { device, only_if_free } = await body(request);
  if (only_if_free !== undefined && typeof only_if_free !== 'boolean') throw bad('only_if_free is not a boolean');
  if (only_if_free) refuseOthers(await writerOf(db), device);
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
// other small tables (never usage), each record the text it came in. `op`/`decision` are the
// last ids already read: an upload between two pages neither repeats nor skips a record. Header,
// scopes and actors come on the page that starts at 0/0, the other small tables on the last page
// (next is null). A page holds at most `limit` log records and, past one, PAGE_BYTES of them.
export async function exportPage(_request, db, url) {
  const op = intParam(url, 'op', 0);
  const decision = intParam(url, 'decision', 0);
  const limit = Math.min(Math.max(intParam(url, 'limit', 500), 1), 1000);
  const records = [];
  const small = async (names) => {
    const all = await db.batch(names.map((n) => db.prepare(`SELECT record FROM ${n} ORDER BY ${TABLES[n].order}`)));
    for (const { results } of all) records.push(...results.map((r) => r.record));
  };
  if (op === 0 && decision === 0) {
    records.push(
      JSON.stringify({
        type: 'header',
        format: EXPORT_FORMAT,
        format_version: EXPORT_FORMAT_VERSION,
        schema_version: SCHEMA_VERSION,
        exported_at: nowSecs(),
      }),
    );
    await small(['scopes', 'actors']);
  }
  let bytes = 0;
  // the rows that fit in the page, at least one
  const fit = (rows) => {
    const kept = [];
    for (const r of rows) {
      if (bytes > 0 && bytes + r.record.length > PAGE_BYTES) break;
      bytes += r.record.length;
      kept.push(r);
    }
    return kept;
  };
  const page = async (table, after, n) =>
    (await db.prepare(`SELECT id, record FROM ${table} WHERE id > ? ORDER BY id LIMIT ?`).bind(after, n).all()).results;
  const opRows = await page('operations', op, limit);
  const ops = fit(opRows);
  const opsDone = opRows.length < limit && ops.length === opRows.length;
  const decRows = opsDone ? await page('decisions', decision, limit - ops.length) : [];
  const decisions = fit(decRows);
  records.push(...ops.map((r) => r.record), ...decisions.map((r) => r.record));
  let next = null;
  if (opsDone && decRows.length < limit - ops.length && decisions.length === decRows.length) {
    await small(['blocks', 'block_memories', 'feedback', 'pins', 'reviews', 'relations', 'sectors', 'sector_memories']);
  } else {
    next = { op: ops.at(-1)?.id ?? op, decision: decisions.at(-1)?.id ?? decision };
  }
  // the records' own text, never parsed again: an integer past 2^53 comes back digit for digit
  return new Response(`{"records":[${records.join(',')}],"next":${JSON.stringify(next)}}`, {
    headers: { 'content-type': 'application/json' },
  });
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
    if (!(await authorized(request, env))) return json({ error: 'unauthorized' }, 401);
    const protocol = request.headers.get('x-clio-protocol');
    if (protocol !== null && protocol !== String(PROTOCOL)) return json({ error: 'protocol', protocol: PROTOCOL }, 426);
    const url = new URL(request.url);
    const route = ROUTES[`${request.method} ${url.pathname}`];
    if (!route) return json({ error: 'not found' }, 404);
    try {
      const out = await route(request, env.DB, url);
      return out instanceof Response ? out : json(out);
    } catch (e) {
      if (e instanceof HttpError) return json(e.body, e.status);
      return json({ error: String(e?.message ?? e) }, 500);
    }
  },
};
