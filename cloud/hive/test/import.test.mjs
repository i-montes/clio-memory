// Joining (Task 8): the first machine's memory goes into an empty hive, ids and all.
// Against a fresh `wrangler dev` (see hive.test.mjs), before anything else touches it:
//   CLIO_TOKEN=… node test/import.test.mjs [url]
// export.jsonl is a throwaway memory made with `clio-memory export` in an empty folder.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const BASE = process.argv[2] ?? "http://127.0.0.1:8799";
const TOKEN = process.env.CLIO_TOKEN;
assert.ok(TOKEN, "CLIO_TOKEN is required");

async function req(method, path, body) {
  const headers = { "content-type": "application/json", authorization: `Bearer ${TOKEN}`, "x-clio-protocol": "2" };
  const r = await fetch(BASE + path, { method, headers, body: body && JSON.stringify(body) });
  return { status: r.status, body: await r.json() };
}

const text = readFileSync(new URL("export.jsonl", import.meta.url), "utf8");
const half = text.indexOf("\n", text.length / 2) + 1;

assert.equal((await req("GET", "/v1/state")).body.seq, 0, "the hive must be fresh");
let r = await req("POST", "/v1/import", { piece: 0, text: text.slice(0, half) });
assert.deepEqual(r.body, { pieces: 1 });
r = await req("POST", "/v1/import", { piece: 1, text: text.slice(half), last: true });
assert.equal(r.status, 200, JSON.stringify(r.body));
assert.deepEqual(r.body, { operations: 2, seq: 2 });

// a second machine cannot restore over it
r = await req("POST", "/v1/import", { piece: 0, text, last: true });
assert.equal(r.status, 400);

// what came in is found, with its ids, from the project it was saved in
r = await req("POST", "/v1/call", { tool: "memory_search", args: { query: "postgres pedidos" }, actor: "mcp:claude-code", project: "join-fixture" });
assert.match(r.body.answer, /\[m1\]/);
r = await req("POST", "/v1/call", { tool: "memory_context", args: {}, actor: "mcp:claude-code", project: "join-fixture" });
assert.match(r.body.answer, /Postgres 16/);

// and the readable copy in D1 follows from it
let page;
for (let i = 0; i < 30 && !page?.records?.some((x) => x.type === "operation" && x.id === 2); i++) {
  await new Promise((ok) => setTimeout(ok, 500));
  page = (await req("GET", "/v1/export?op=0&decision=0")).body;
}
assert.ok(page.records.some((x) => x.type === "operation" && x.id === 2), "D1 has the imported log");

console.log("ok: import");
