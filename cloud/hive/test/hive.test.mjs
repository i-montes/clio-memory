// Against a running `wrangler dev` of the hive (see ../README in the plan):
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

console.log(`ok: seq ${seq0} → ${(await req("GET", "/v1/state")).body.seq}`);
