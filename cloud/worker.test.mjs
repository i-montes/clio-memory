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
  const call = async (method, path, body, token = TOKEN, e = env) => {
    const headers = token === null ? {} : { authorization: `Bearer ${token}` };
    const res = await worker.fetch(
      new Request(`http://w.test${path}`, {
        method,
        headers,
        body: body === undefined || method === 'GET' ? undefined : JSON.stringify(body),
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
    op(3, 'Purge', 1, []),
  ];
  const decs = [decision(1, 2), { ...decision(2, null), choice: null, confidence: null, reason: null, acted: false }];
  await post(c, [...ops, ...decs]);

  const sent = Object.entries(tables).flatMap(([n, rs]) => rs.map((r) => ({ type: typed[n], ...r })));
  sent.push(...ops, ...decs);

  const got = [];
  let after = 0, pages = 0, header;
  for (;;) {
    const { status, body } = await c.call('GET', `/v1/export?after=${after}&limit=2`);
    assert.equal(status, 200);
    pages++;
    let recs = body.records;
    if (after === 0) [header, ...recs] = recs;
    got.push(...recs);
    if (body.next === null) break;
    assert.ok(body.next > after);
    after = body.next;
  }
  assert.ok(pages > 1);
  assert.deepEqual(
    { ...header, exported_at: 0 },
    { type: 'header', format: 'clio-memory-export', format_version: '1.1.0', schema_version: 2, exported_at: 0 },
  );
  assert.ok(Number.isInteger(header.exported_at) && header.exported_at > 1.7e9 && header.exported_at < 1e11);
  assert.deepEqual(got, sent);
  const one = await c.call('GET', '/v1/export');
  assert.equal(one.body.next, null);
  assert.equal(one.body.records.length, sent.length + 1);
});
