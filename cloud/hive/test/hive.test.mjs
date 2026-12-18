// Against a fresh `wrangler dev` of the hive, with D1's schema applied to it first:
//   wrangler d1 execute clio-memory --local --persist-to DIR --file ../schema.sql
//   wrangler dev --var CLIO_TOKEN:… --persist-to DIR
//   CLIO_TOKEN=… node test/hive.test.mjs [url]
// Every vector here is made up; nothing comes from a real memory.
import assert from "node:assert/strict";

const BASE = process.argv[2] ?? "http://127.0.0.1:8799";
const TOKEN = process.env.CLIO_TOKEN;
assert.ok(TOKEN, "CLIO_TOKEN is required");
const MODEL = "granite-embedding-311m-multilingual-r2-q8@384";

async function req(method, path, body, { token = TOKEN, protocol = "2" } = {}) {
  const headers = { "content-type": "application/json" };
  if (token) headers.authorization = `Bearer ${token}`;
  if (protocol) headers["x-clio-protocol"] = protocol;
  const r = await fetch(BASE + path, { method, headers, body: body && JSON.stringify(body) });
  return { status: r.status, body: await r.json() };
}

const unit = (seed) => {
  let x = seed;
  const v = Array.from({ length: 384 }, () => ((x = (x * 1103515245 + 12345) % 2 ** 31) / 2 ** 31) * 2 - 1);
  const n = Math.hypot(...v);
  return v.map((a) => a / n);
};
const near = (v, by) => v.map((a, i) => a + (i % 7 === 0 ? by : 0));

const who = { actor: "mcp:claude-code", project: "pruebas", model: MODEL };
const call = (tool, args, extra = {}) => req("POST", "/v1/call", { tool, args, ...who, ...extra });
const vectors = (pairs, twin) => req("POST", "/v1/vectors", { ...who, vectors: pairs, twin });

let r = await req("GET", "/v1/state", null, { token: "wrong" });
assert.equal(r.status, 401);
r = await req("POST", "/v1/call", {}, { protocol: "1" });
assert.equal(r.status, 426);
assert.equal(r.body.protocol, 2);

r = await req("GET", "/v1/state");
assert.equal(r.status, 200);
assert.equal(r.body.worker_version, 2, "the hive says its Worker's version");
assert.equal(r.body.protocol, 2);
assert.equal(r.body.model, MODEL);
const seq0 = r.body.seq;

// a save, then its vector: the machine computes what the answer asks for
r = await call("memory_save", { text: "Elegimos Postgres 16 para pedidos porque ya lo operamos", kind: "semantic", category: "decision" });
assert.match(r.body.answer, /^saved: it is memory now \(m(\d+)/);
const first = Number(/\(m(\d+)/.exec(r.body.answer)[1]);
assert.deepEqual(r.body.embed.map((e) => e[0]), [first]);
assert.equal(r.body.twin, first);
const v1 = unit(7);
r = await vectors([[first, v1]], first);
assert.equal(r.body.stored, 1);
assert.equal(r.body.note, "");
assert.deepEqual(r.body.embed, []);

// a near twin: once its vector is in, the note names the first
r = await call("memory_save", { text: "Postgres 16 quedó elegido para pedidos, porque ya lo operamos", kind: "semantic", category: "decision" });
const second = Number(/\(m(\d+)/.exec(r.body.answer)[1]);
r = await vectors([[second, near(v1, 0.001)]], second);
assert.equal(r.body.stored, 1);
assert.match(r.body.note, new RegExp(`muy parecida a m${first}`));

// a vector sent again for the same memory is not stored twice
r = await vectors([[first, unit(9)]]);
assert.equal(r.body.stored, 0);

// a search with the query's vector finds both, by text and by vector
r = await call("memory_search", { query: "postgres pedidos" }, { vector: near(v1, 0.002) });
assert.match(r.body.answer, new RegExp(`\\[m${first}\\]`));
assert.match(r.body.answer, new RegExp(`\\[m${second}\\]`));

r = await call("memory_get", { id: first });
assert.match(r.body.answer, /Postgres 16/);

// refusals write nothing
const before = (await req("GET", "/v1/state")).body.seq;
r = await call("memory_save", { text: "la clave es ghp_0123456789abcdefghijklmnopqrstuvwxyzAB", kind: "semantic" });
assert.match(r.body.error, /secret/);
r = await call("memory_save", { text: "x", kind: "semantic" }, { actor: "persona" });
assert.equal(r.status, 400);
r = await call("memory_save", { text: "x", kind: "semantic" }, { model: "otro-modelo" });
assert.equal(r.status, 400);
assert.equal((await req("GET", "/v1/state")).body.seq, before);

// a machine without the model: text only, and no vectors asked of it
r = await call("memory_search", { query: "postgres" }, { model: undefined });
assert.match(r.body.answer, new RegExp(`\\[m${first}\\]`));
assert.deepEqual(r.body.embed, []);

// the machine that saved a memory is named to the others (Task 6)
r = await call("memory_save", { text: "La terraza tiene tres macetas de albahaca", kind: "semantic" }, { device: "portatil", model: undefined });
const potted = Number(/\(m(\d+)/.exec(r.body.answer)[1]);
r = await call("memory_search", { query: "macetas albahaca" }, { device: "sobremesa", model: undefined });
assert.match(r.body.answer, new RegExp(`\\[m${potted}\\] semántico · desde portatil · `));
r = await call("memory_search", { query: "macetas albahaca" }, { device: "portatil", model: undefined });
assert.doesNotMatch(r.body.answer, /desde/);

// the readable copy in D1 follows a moment later, with the machine of each operation (Task 5)
let page;
// (a round that runs out of D1 statements leaves the small tables to the next, a second later)
const done = (p) => p?.records?.some((x) => x.type === "operation" && x.memory === potted) && p.records.some((x) => x.type === "scope");
for (let i = 0; i < 30 && !done(page); i++) {
  await new Promise((ok) => setTimeout(ok, 500));
  page = (await req("GET", "/v1/export?op=0&decision=0")).body;
}
const copied = page.records.find((x) => x.type === "operation" && x.memory === potted);
assert.equal(copied?.device, "portatil");
assert.ok(page.records.some((x) => x.type === "scope"));

// a machine's local copy, page by page (delivery 3): every operation up to the hive's seq
r = await req("GET", "/v1/copy?after=0&decisions=0");
assert.equal(r.status, 200);
assert.equal(r.body.more, false);
assert.equal(r.body.last_op, (await req("GET", "/v1/state")).body.seq);
assert.ok(r.body.lines.some((l) => JSON.parse(l).type === "scope"));
r = await req("GET", `/v1/copy?after=${r.body.last_op}&decisions=${r.body.last_decision}`);
assert.ok(!r.body.lines.some((l) => JSON.parse(l).type === "operation"));

// a write made without a connection goes up once, at its moment
const offline = { device: "portatil", model: undefined };
const at = Math.floor(Date.now() / 1000) - 3600;
const pend = (tool, args, pending) => call(tool, args, { ...offline, pending: { at, ...pending } });
r = await pend("memory_save", { text: "El riego de la terraza es a las siete", kind: "semantic" }, { id: "p1" });
const watered = Number(/\(m(\d+)/.exec(r.body.answer)[1]);
const seqAfter = r.body.seq;
const again = await pend("memory_save", { text: "El riego de la terraza es a las siete", kind: "semantic" }, { id: "p1" });
assert.equal(again.body.answer, r.body.answer);
assert.equal(again.body.repeated, true);
assert.equal(again.body.seq, seqAfter);
// another machine's p1 is another write
r = await call("memory_save", { text: "Las persianas se suben a las ocho", kind: "semantic" }, { device: "sobremesa", model: undefined, pending: { id: "p1", at } });
assert.match(r.body.answer, /^saved/);

// a pending change of a memory that changed meanwhile never steps on it
r = await pend("memory_update", { id: watered, text: "El riego de la terraza es a las ocho" }, { id: "p2", hashes: { [watered]: "otra-huella" } });
assert.match(r.body.answer, new RegExp(`para revisar junto a m${watered}`));
r = await call("memory_get", { id: watered });
assert.match(r.body.answer, /a las siete/);
r = await pend("memory_forget", { id: watered }, { id: "p3", hashes: { [watered]: "otra-huella" } });
assert.match(r.body.error, /cambió en otro equipo/);
r = await pend("memory_save", { text: "x", kind: "semantic" }, { id: "p4", at: Math.floor(Date.now() / 1000) + 3600 });
assert.equal(r.status, 400);

console.log(`ok: seq ${seq0} → ${(await req("GET", "/v1/state")).body.seq}`);
