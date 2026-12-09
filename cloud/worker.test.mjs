import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import worker from './worker.js';
import { d1 } from './d1-shim.mjs';

const TOKEN = 'secret-token';
const schema = readFileSync(new URL('./schema.sql', import.meta.url), 'utf8');

function cloud() {
  const DB = d1();
  DB.exec(schema);
  const env = { DB, CLIO_TOKEN: TOKEN };
  // A string body goes as it is (to send what is not JSON).
  const call = async (method, path, body, token = TOKEN, e = env, extra = {}) => {
    const headers = token === null ? { ...extra } : { authorization: `Bearer ${token}`, ...extra };
    const res = await worker.fetch(
      new Request(`http://w.test${path}`, {
        method,
        headers,
        body: body === undefined || method === 'GET' ? undefined : typeof body === 'string' ? body : JSON.stringify(body),
      }),
      e,
    );
    return { status: res.status, body: await res.json() };
  };
  return { DB, env, call };
}

const row = (id, over = {}) => ({
  id, scope: 1, kind: 'Semantic', content: `memoria ${id} ñ "q"`, content_hash: `h${id}`,
  topic_key: null, origin: 'Agent', actor: 2, session: 's', episode: 'e', source: 'src',
  state: 'Active', valid_from: 100, valid_to: null, known_since: 100, replaced_by: null,
  supersedes: null, ...over,
});
const op = (id, kind, memory, changes, over = {}) => ({
  type: 'operation', id, scope: 1, kind, memory, changes, actor: 2, reason: 'new',
  at: 100 + id, reverts: null, trace_id: `t${id}`, ...over,
});
const add = (id) => op(id, 'Add', id, [{ memory: id, before: null, after: row(id) }]);
const decision = (id, opId) => ({
  type: 'decision', id, scope: 1, op: opId, provider: 'p', mode: 'Active', status: 'Decided',
  choice: 'Add', confidence: 0.75, reason: 'r', acted: true, at: 100,
});
const post = (c, records, extra = {}) =>
  c.call('POST', '/v1/ops', { device: 'portatil', prev_hash: null, last_hash: 'h', records, ...extra });

test('without the token nothing answers', async () => {
  const c = cloud();
  for (const [m, p] of [['GET', '/v1/state'], ['PUT', '/v1/tables'], ['POST', '/v1/ops'], ['GET', '/v1/export'], ['GET', '/nada']]) {
    assert.equal((await c.call(m, p, {}, null)).status, 401, `${m} ${p} no header`);
    assert.equal((await c.call(m, p, {}, 'otro')).status, 401, `${m} ${p} wrong token`);
    assert.equal((await c.call(m, p, {}, TOKEN.slice(0, -1))).status, 401, `${m} ${p} short token`);
  }
  const unset = { DB: c.DB };
  assert.equal((await c.call('GET', '/v1/state', undefined, TOKEN, unset)).status, 401);
  assert.equal((await c.call('GET', '/v1/state', undefined, '', unset)).status, 401);
  assert.equal((await c.call('GET', '/nada')).status, 404);
});

test('an empty cloud says so', async () => {
  const { call } = cloud();
  const { status, body } = await call('GET', '/v1/state');
  assert.equal(status, 200);
  assert.deepEqual(body, {
    protocol: 1, worker_version: 1, writer: null, last_op: 0, last_op_hash: null,
    last_decision: 0, tables: {},
  });
});

test('operations land in order and memories follow', async () => {
  const c = cloud();
  const r = await post(c, [add(1), add(2), add(3), decision(1, 3)], { last_hash: 'hash3' });
  assert.deepEqual([r.status, r.body], [200, { last_op: 3 }]);
  const { body: st } = await c.call('GET', '/v1/state');
  assert.equal(st.writer, 'portatil');
  assert.equal(st.last_op, 3);
  assert.equal(st.last_decision, 1);
  assert.equal(st.last_op_hash, 'hash3');
  const mems = (await c.DB.prepare('SELECT * FROM memories ORDER BY id').all()).results;
  assert.equal(mems.length, 3);
  assert.deepEqual(mems.map((m) => m.device), ['portatil', 'portatil', 'portatil']);
  const { device, ...rest } = mems[0];
  assert.deepEqual(rest, { ...row(1), title: null, category: null });
  const dev = (await c.DB.prepare('SELECT name, number, writer FROM devices').all()).results;
  assert.deepEqual(dev, [{ name: 'portatil', number: 0, writer: 1 }]);
  const links = (await c.DB.prepare('SELECT memory, op FROM operation_memories ORDER BY op').all()).results;
  assert.deepEqual(links, [{ memory: 1, op: 1 }, { memory: 2, op: 2 }, { memory: 3, op: 3 }]);
});

test('an update replaces the row, it does not add one', async () => {
  const c = cloud();
  const after = row(1, { content: 'cambiada', state: 'Replaced', title: 'T', category: 'Preference' });
  await post(c, [add(1), op(2, 'Update', 1, [{ memory: 1, before: row(1), after }])]);
  const mems = (await c.DB.prepare('SELECT * FROM memories').all()).results;
  assert.equal(mems.length, 1);
  assert.equal(mems[0].content, 'cambiada');
  assert.equal(mems[0].state, 'Replaced');
  assert.equal(mems[0].title, 'T');
  assert.equal(mems[0].category, 'Preference');
});

test('small tables are replaced whole', async () => {
  const c = cloud();
  const put = (pins) => c.call('PUT', '/v1/tables', { device: 'portatil', tables: { pins }, hashes: { pins: `h${pins.length}` } });
  assert.equal((await put([{ memory: 1, at: 5 }, { memory: 2, at: 6 }])).status, 200);
  assert.equal((await put([{ memory: 2, at: 6 }])).status, 200);
  const pins = (await c.DB.prepare('SELECT memory, at FROM pins').all()).results;
  assert.deepEqual(pins, [{ memory: 2, at: 6 }]);
  const { body } = await c.call('GET', '/v1/state');
  assert.deepEqual(body.tables, { pins: 'h1' });
  assert.equal(body.writer, 'portatil');
  assert.equal((await c.call('PUT', '/v1/tables', { device: 'd', tables: { nope: [] }, hashes: {} })).status, 400);
});

// Reads every page of the export with the id cursors; `between(n, next)` runs after page n.
async function exportAll(c, limit, between = async () => {}) {
  const pages = [];
  let q = `op=0&decision=0&limit=${limit}`;
  for (;;) {
    const { status, body } = await c.call('GET', `/v1/export?${q}`);
    assert.equal(status, 200);
    pages.push(body.records);
    if (body.next === null) break;
    assert.deepEqual(Object.keys(body.next).sort(), ['decision', 'op']);
    q = `op=${body.next.op}&decision=${body.next.decision}&limit=${limit}`;
    await between(pages.length, body.next);
  }
  const [header, ...got] = pages.flat();
  return { pages, header, got };
}

test('export gives back what came in, by pages', async () => {
  const c = cloud();
  const tables = {
    scopes: [{ id: 1, name: 'clio', language: 'es', retention_days: null }],
    actors: [{ id: 2, name: 'mcp', kind: 'Agent', quota_max: 500, quota_window: 3600 }],
    blocks: [{ id: 1, scope: 1, name: 'identidad', budget_tokens: 150 }],
    block_memories: [{ block: 1, position: 0, memory: 1 }],
    feedback: [{ id: 1, memory: 1, actor: 2, signal: 'Wrong', at: 7, spent: true }],
    pins: [{ memory: 1, at: 5 }],
    reviews: [{ memory: 2, at: 6 }],
    relations: [{ source: 1, target: 2, relation: 'Supersedes', by: 'judge', confidence: 0.5, at: 8 }],
  };
  const typed = { scopes: 'scope', actors: 'actor', blocks: 'block', block_memories: 'block_memory', feedback: 'feedback', pins: 'pin', reviews: 'review', relations: 'relation' };
  await c.call('PUT', '/v1/tables', { device: 'portatil', tables, hashes: {} });
  const ops = [
    add(1),
    op(2, 'Update', 1, [{ memory: 1, before: row(1), after: row(1, { state: 'Replaced', replaced_by: 2 }) }, { memory: 2, before: null, after: row(2, { title: 'T', category: 'Fact' }) }]),
    op(3, 'Purge', 9, []),
  ];
  const decs = [decision(1, 2), { ...decision(2, null), choice: null, confidence: null, reason: null, acted: false }];
  await post(c, [...ops, ...decs]);

  // The engine's own order (export_all): scopes, actors, the log, then the rest.
  const typedRows = (names) => names.flatMap((n) => tables[n].map((r) => ({ type: typed[n], ...r })));
  const sent = [
    ...typedRows(['scopes', 'actors']),
    ...ops, ...decs,
    ...typedRows(['blocks', 'block_memories', 'feedback', 'pins', 'reviews', 'relations']),
  ];

  const { pages, header, got } = await exportAll(c, 2);
  assert.ok(pages.length > 1);
  assert.deepEqual(pages[0].slice(0, 3).map((r) => r.type), ['header', 'scope', 'actor']);
  assert.deepEqual(pages.at(-1).slice(-6).map((r) => r.type), ['block', 'block_memory', 'feedback', 'pin', 'review', 'relation']);
  assert.deepEqual(
    { ...header, exported_at: 0 },
    { type: 'header', format: 'clio-memory-export', format_version: '1.1.0', schema_version: 2, exported_at: 0 },
  );
  assert.ok(Number.isInteger(header.exported_at) && header.exported_at > 1.7e9 && header.exported_at < 1e11);
  assert.deepEqual(got, sent);
  assert.ok(!got.some((r) => r.type === 'usage'));
  const one = await c.call('GET', '/v1/export');
  assert.equal(one.body.next, null);
  assert.equal(one.body.records.length, sent.length + 1);
});

test('an upload between two pages is neither repeated nor makes the restore skip', async () => {
  const c = cloud();
  await post(c, [add(1), add(2), add(3), decision(1, 1), decision(2, 2)], { last_hash: 'h3' });
  // Upload once paging is in the decisions: an offset would then skip operation 4 and repeat decision 1.
  let uploaded = false;
  const { got } = await exportAll(c, 2, async (page, next) => {
    if (page !== 2) return;
    assert.deepEqual(next, { op: 3, decision: 1 });
    await post(c, [add(4), add(5), decision(3, 4)], { prev_hash: 'h3', last_hash: 'h5' });
    uploaded = true;
  });
  assert.ok(uploaded);
  const keys = got.map((r) => `${r.type}:${r.id}`);
  assert.equal(new Set(keys).size, keys.length, `repeated: ${keys}`);
  for (const k of ['operation:1', 'operation:2', 'operation:3', 'operation:4', 'operation:5', 'decision:1', 'decision:2', 'decision:3']) {
    assert.ok(keys.includes(k), k);
  }
});

// Every table of the cloud, as rows.
async function dump(c) {
  const names = (await c.DB.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all()).results;
  const out = {};
  for (const { name } of names) out[name] = (await c.DB.prepare(`SELECT * FROM ${name}`).all()).results;
  return out;
}
const count = async (c, table) => (await c.DB.prepare(`SELECT COUNT(*) AS n FROM ${table}`).first()).n;

test('a device that is not the writer changes nothing', async () => {
  const c = cloud();
  await post(c, [add(1)]);
  const before = await dump(c);
  const r = await post(c, [add(2)], { device: 'servidor', prev_hash: 'h' });
  assert.deepEqual([r.status, r.body], [409, { error: 'writer', writer: 'portatil' }]);
  const t = await c.call('PUT', '/v1/tables', { device: 'servidor', tables: { pins: [] }, hashes: { pins: 'x' } });
  assert.deepEqual([t.status, t.body], [409, { error: 'writer', writer: 'portatil' }]);
  assert.deepEqual(await dump(c), before);
});

test('a gap is refused', async () => {
  const c = cloud();
  await post(c, [add(1)]);
  const before = await dump(c);
  const r = await post(c, [add(3)], { prev_hash: 'h' });
  assert.deepEqual([r.status, r.body], [409, { error: 'gap', last_op: 1 }]);
  assert.deepEqual(await dump(c), before);
});

test('a history that split is refused', async () => {
  const c = cloud();
  const empty = await post(c, [add(1)], { prev_hash: 'otra' });
  assert.deepEqual([empty.status, empty.body], [409, { error: 'diverged' }]);
  assert.equal(await count(c, 'operations'), 0);
  await post(c, [add(1)]);
  const before = await dump(c);
  const r = await post(c, [add(2)], { prev_hash: 'otra' });
  assert.deepEqual([r.status, r.body], [409, { error: 'diverged' }]);
  assert.deepEqual(await dump(c), before);
  assert.equal((await post(c, [add(2)], { prev_hash: 'h' })).status, 200);
});

test('the same batch twice leaves one copy', async () => {
  const c = cloud();
  const batch = [add(1), add(2), decision(1, 2)];
  assert.equal((await post(c, batch)).status, 200);
  const before = await dump(c);
  const r = await post(c, batch, { prev_hash: 'h' });
  assert.deepEqual([r.status, r.body], [409, { error: 'gap', last_op: 2 }]);
  assert.deepEqual(await dump(c), before);
});

test('another protocol is told so', async () => {
  const c = cloud();
  const r = await c.call('GET', '/v1/state', undefined, TOKEN, c.env, { 'x-clio-protocol': '2' });
  assert.deepEqual([r.status, r.body], [426, { error: 'protocol', protocol: 1 }]);
  const p = await c.call('POST', '/v1/ops', { device: 'portatil', prev_hash: null, last_hash: 'h', records: [add(1)] }, TOKEN, c.env, { 'x-clio-protocol': '0' });
  assert.equal(p.status, 426);
  assert.equal(await count(c, 'operations'), 0);
  assert.equal((await c.call('GET', '/v1/state', undefined, TOKEN, c.env, { 'x-clio-protocol': '1' })).status, 200);
});

const SECRET = { content: 'TEXTO-PURGADO', content_hash: 'HASH-PURGADO', topic_key: 'TEMA-PURGADO', session: 'SES-PURGADA', episode: 'EPI-PURGADO', source: 'SRC-PURGADO', title: 'TITULO-PURGADO', category: 'Preference' };
const TRACES = ['TEXTO-PURGADO', 'HASH-PURGADO', 'TEMA-PURGADO', 'SES-PURGADA', 'EPI-PURGADO', 'SRC-PURGADO', 'TITULO-PURGADO', 'RAZON-PURGADA'];
const smallTables = (m, other) => ({
  pins: [{ memory: m, at: 1 }, { memory: other, at: 1 }],
  reviews: [{ memory: m, at: 1 }, { memory: other, at: 1 }],
  feedback: [{ id: 1, memory: m, actor: 2, signal: 'Wrong', at: 1, spent: false }, { id: 2, memory: other, actor: 2, signal: 'Wrong', at: 1, spent: false }],
  block_memories: [{ block: 1, position: 0, memory: m }, { block: 1, position: 1, memory: other }],
  relations: [
    { source: m, target: other, relation: 'Supersedes', by: 'judge', confidence: 0.5, at: 1 },
    { source: other, target: m, relation: 'Supersedes', by: 'judge', confidence: 0.5, at: 1 },
    { source: other, target: 7, relation: 'Supersedes', by: 'judge', confidence: 0.5, at: 1 },
  ],
});
const assertNoTrace = async (c) => {
  const all = JSON.stringify(await dump(c));
  for (const t of TRACES) assert.ok(!all.includes(t), `${t} is still in D1`);
};

test('a purge leaves the text nowhere', async () => {
  const c = cloud();
  await c.call('PUT', '/v1/tables', { device: 'portatil', tables: smallTables(1, 2), hashes: {} });
  const born = row(1, SECRET);
  const changed = row(1, { ...SECRET, content: 'TEXTO-PURGADO 2', state: 'Replaced', replaced_by: 2 });
  await post(c, [
    op(1, 'Add', 1, [{ memory: 1, before: null, after: born }]),
    op(2, 'Update', 1, [{ memory: 1, before: born, after: changed }, { memory: 2, before: null, after: row(2) }]),
    { ...decision(1, 1), reason: 'RAZON-PURGADA' },
    decision(2, 2),
  ]);
  const r = await post(c, [op(3, 'Purge', 1, [])], { prev_hash: 'h', last_hash: 'h3' });
  assert.equal(r.status, 200);
  await assertNoTrace(c);
  // what identifies the chain stays: ids, state, links; the other memory is untouched
  const op2 = JSON.parse((await c.DB.prepare('SELECT changes FROM operations WHERE id = 2').first()).changes);
  // scrubbed as the engine does: title and category gone (None is not serialized), the rest empty
  const { title: _t, category: _c, ...kept } = changed;
  assert.deepEqual(op2[0].after, { ...kept, content: '', content_hash: '', topic_key: null, session: null, episode: null, source: null });
  assert.equal(op2[0].before.state, 'Active');
  assert.deepEqual(op2[1].after, row(2));
  const reasons = (await c.DB.prepare('SELECT id, reason FROM decisions ORDER BY id').all()).results;
  assert.deepEqual(reasons, [{ id: 1, reason: null }, { id: 2, reason: null }]);
  assert.equal((await c.call('GET', '/v1/state')).body.last_op_hash, 'h3');
});

test('a purge takes the row, the pins and the relations', async () => {
  const c = cloud();
  await c.call('PUT', '/v1/tables', { device: 'portatil', tables: smallTables(1, 2), hashes: {} });
  await post(c, [add(1), add(2), add(3)]);
  await post(c, [op(4, 'Purge', 1, [])], { prev_hash: 'h' });
  const ids = async (sql) => (await c.DB.prepare(sql).all()).results;
  assert.deepEqual(await ids('SELECT id FROM memories ORDER BY id'), [{ id: 2 }, { id: 3 }]);
  assert.deepEqual(await ids('SELECT memory FROM pins'), [{ memory: 2 }]);
  assert.deepEqual(await ids('SELECT memory FROM reviews'), [{ memory: 2 }]);
  assert.deepEqual(await ids('SELECT memory FROM feedback'), [{ memory: 2 }]);
  assert.deepEqual(await ids('SELECT memory FROM block_memories'), [{ memory: 2 }]);
  assert.deepEqual(await ids('SELECT source, target FROM relations'), [{ source: 2, target: 7 }]);
  // the purge itself stays in the log, and the other memories' operations keep their text
  assert.equal(await count(c, 'operations'), 4);
  assert.match((await c.DB.prepare('SELECT changes FROM operations WHERE id = 2').first()).changes, /memoria 2/);
});

test('a purge in the same batch leaves the text nowhere', async () => {
  const c = cloud();
  const born = row(1, SECRET);
  const r = await post(c, [
    op(1, 'Add', 1, [{ memory: 1, before: null, after: born }]),
    op(2, 'Update', 1, [{ memory: 1, before: born, after: { ...born, content: 'TEXTO-PURGADO 2' } }]),
    { ...decision(1, 2), reason: 'RAZON-PURGADA' },
    op(3, 'Purge', 1, []),
    add(4),
  ]);
  assert.equal(r.status, 200);
  await assertNoTrace(c);
  assert.deepEqual((await c.DB.prepare('SELECT id FROM memories').all()).results, [{ id: 4 }]);
  assert.equal(await count(c, 'operations'), 4);
});

test('the writer changes hands', async () => {
  const c = cloud();
  await post(c, [add(1)]);
  const w = await c.call('POST', '/v1/writer', { device: 'servidor' });
  assert.deepEqual([w.status, w.body], [200, { writer: 'servidor' }]);
  assert.equal((await c.call('GET', '/v1/state')).body.writer, 'servidor');
  const r = await post(c, [add(2)], { prev_hash: 'h' });
  assert.deepEqual([r.status, r.body], [409, { error: 'writer', writer: 'servidor' }]);
  assert.equal((await post(c, [add(2)], { device: 'servidor', prev_hash: 'h' })).status, 200);
  const dev = (await c.DB.prepare('SELECT name, number, writer FROM devices ORDER BY number').all()).results;
  assert.deepEqual(dev, [{ name: 'portatil', number: 0, writer: 0 }, { name: 'servidor', number: 1, writer: 1 }]);
  await c.call('POST', '/v1/writer', { device: 'portatil' });
  const back = (await c.DB.prepare('SELECT name, number, writer FROM devices ORDER BY number').all()).results;
  assert.deepEqual(back, [{ name: 'portatil', number: 0, writer: 1 }, { name: 'servidor', number: 1, writer: 0 }]);
});

test('what does not fit is a 400 and changes nothing', async () => {
  const c = cloud();
  await post(c, [add(1)]);
  const before = await dump(c);
  const cases = [
    ['POST', '/v1/ops', { device: 'portatil', prev_hash: 'h', last_hash: 'h', records: [op(2, 'Update', 1, [{ memory: 1, before: row(1), after: null }])] }],
    ['POST', '/v1/ops', { device: 'portatil', prev_hash: 'h', last_hash: 'h', records: [op(2, 'Update', 1, [{ memory: 1, before: row(1), after: 'x' }])] }],
    ['POST', '/v1/ops', { device: 'portatil', prev_hash: 'h', records: [add(2)] }],
    ['POST', '/v1/ops', { device: 'portatil', prev_hash: 'h', last_hash: 5, records: [add(2)] }],
    // the engine always writes a purge with no changes
    ['POST', '/v1/ops', { device: 'portatil', prev_hash: 'h', last_hash: 'h', records: [op(2, 'Purge', 1, [{ memory: 1, before: row(1), after: row(1) }])] }],
    ['PUT', '/v1/tables', { device: 'portatil', tables: { pins: [] }, hashes: { pins: 'a', usage: 'b' } }],
    ['PUT', '/v1/tables', { device: 'portatil', tables: { pins: [] }, hashes: { __proto__: null, constructor: 'b' } }],
    ['POST', '/v1/ops', '{"device": "portatil", '],
    ['PUT', '/v1/tables', 'not json'],
    ['POST', '/v1/writer', '[]'],
  ];
  for (const [m, p, b] of cases) {
    const r = await c.call(m, p, b);
    assert.equal(r.status, 400, `${m} ${p} ${JSON.stringify(b)}`);
    assert.equal(r.body.error, 'bad_request');
    assert.equal(typeof r.body.detail, 'string');
  }
  assert.deepEqual(await dump(c), before);
});
