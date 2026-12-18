// The clio-memory hive: one Durable Object, "memoria", holds the engine and answers every tool
// call of every machine. The token is the Worker's secret CLIO_TOKEN, as in ../../worker.js.
import { DurableObject } from "cloudflare:workers";
import wasm from "../pkg/clio_memory_hive_bg.wasm";
import { initSync, Hive } from "../pkg/clio_memory_hive.js";
import { authorized, state, putTables, postOps, setWriter, exportPage, HttpError, WORKER_VERSION } from "../../worker.js";

initSync({ module: wasm });

const PROTOCOL = 2;
// A call is a tool's arguments and one vector; vectors come 8 at a time. Far under this.
const MAX_BODY = 1024 * 1024;

const json = (body, status = 200) => Response.json(body, { status });

// The readable copy in D1 (Task 5): the hive writes it as one more device, through the same code
// a device of delivery 1 used, in an alarm after the calls that changed something.
const COPY_AS = "colmena";
const COPY_AFTER_MS = 2000; // writes close together go in one round
const RETRY_MS = 60_000;
// D1 runs at most 50 statements an invocation on the free plan; a round stops before that.
const STATEMENT_BUDGET = 40;
const OPS_STATEMENTS = 12; // postOps, at most
const TABLE_STATEMENTS = 5; // putTables, a piece
// As a device cuts them: pieces of at most 500 KB of records (worker.js).
const PIECE_BYTES = 500 * 1024;

const asRequest = (body) => new Request("https://hive/", { method: "POST", body: JSON.stringify(body) });

function pieces(records) {
  const out = [[]];
  let bytes = 0;
  for (const r of records) {
    if (bytes > 0 && bytes + r.length > PIECE_BYTES) {
      out.push([]);
      bytes = 0;
    }
    out.at(-1).push(r);
    bytes += r.length;
  }
  return out;
}

async function sha256(text) {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export class Memory extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.hive = new Hive(ctx.storage);
  }

  async fetch(request) {
    const { pathname } = new URL(request.url);
    try {
      if (pathname === "/v1/state") return json(JSON.parse(this.hive.state()));
      if (pathname === "/v1/copy") {
        // a machine's local copy, page by page (delivery 3)
        const q = new URL(request.url).searchParams;
        return json(JSON.parse(this.hive.copy(Number(q.get("after") ?? 0), Number(q.get("decisions") ?? 0))));
      }
      const body = await request.text();
      const started = performance.now();
      if (pathname === "/v1/import") {
        const out = JSON.parse(this.hive.import(body));
        if (out.seq !== undefined) await this.ctx.storage.setAlarm(Date.now() + COPY_AFTER_MS);
        return json(out);
      }
      const out = JSON.parse(pathname === "/v1/vectors" ? this.hive.vectors(body) : this.hive.call(body));
      out.ms = performance.now() - started;
      if (out.copy && (await this.ctx.storage.getAlarm()) === null) {
        await this.ctx.storage.setAlarm(Date.now() + COPY_AFTER_MS);
      }
      delete out.copy;
      return json(out);
    } catch (e) {
      // A refused request (bad shape, another model): the engine's words, nothing written.
      return json({ error: String(e?.message ?? e) }, 400);
    }
  }

  // A failed round never undoes a call: it is tried again in a minute, from where it stopped.
  async alarm() {
    try {
      await this.copyToD1();
    } catch (e) {
      console.error(`copy to D1: ${e?.message ?? e}`);
      await this.ctx.storage.setAlarm(Date.now() + RETRY_MS);
    }
  }

  // What D1 lacks, from the cursor kept in this object's storage: the next operations, then the
  // small tables whose hash changed. A round over budget leaves the rest to the next one.
  async copyToD1() {
    const db = this.env.DB;
    if (!db) return; // no copy bound (a test without D1)
    const kv = this.ctx.storage;
    let budget = STATEMENT_BUDGET;
    let cursor = await kv.get("d1");
    if (!cursor) {
      // The first round: D1 may hold what delivery 1 uploaded, which the hive took in when it
      // joined; it goes on from there, and becomes the device that writes.
      const s = await state(null, db);
      await setWriter(asRequest({ device: COPY_AS }), db);
      cursor = { op: s.last_op, hash: s.last_op_hash, tables: s.tables };
      await kv.put("d1", cursor);
      budget -= 6;
    }
    const again = () => kv.setAlarm(Date.now() + 1000);
    const ch = JSON.parse(this.hive.changes(cursor.op));
    if (ch.ops.length > 0) {
      for (const records of pieces(ch.ops)) {
        if (budget < OPS_STATEMENTS) return again();
        const last = JSON.parse(records.at(-1)).id;
        const lastHash = `${COPY_AS}:${last}`;
        await postOps(asRequest({ device: COPY_AS, prev_hash: cursor.hash ?? null, last_hash: lastHash, records }), db);
        cursor = { ...cursor, op: last, hash: lastHash };
        await kv.put("d1", cursor);
        budget -= OPS_STATEMENTS;
      }
    }
    for (const [table, rows] of Object.entries(ch.tables)) {
      const hash = await sha256(rows.join("\n"));
      if (cursor.tables?.[table] === hash) continue;
      const parts = pieces(rows);
      if (budget < TABLE_STATEMENTS * parts.length) return again();
      for (let i = 0; i < parts.length; i++) {
        await putTables(asRequest({ device: COPY_AS, table, rows: parts[i], piece: i, last: i === parts.length - 1, hash }), db);
      }
      cursor = { ...cursor, tables: { ...cursor.tables, [table]: hash } };
      await kv.put("d1", cursor);
      budget -= TABLE_STATEMENTS * parts.length;
    }
    if (ch.more) return again();
  }
}

const ROUTES = new Set(["GET /v1/state", "GET /v1/copy", "POST /v1/call", "POST /v1/vectors", "POST /v1/import", "GET /v1/export"]);

export default {
  async fetch(request, env) {
    if (!(await authorized(request, env))) return json({ error: "unauthorized" }, 401);
    const { pathname } = new URL(request.url);
    const protocol = request.headers.get("x-clio-protocol");
    // A machine of delivery 1 speaks protocol 1: it is told to update, and nothing is written.
    if (protocol !== null && protocol !== String(PROTOCOL)) return json({ error: "protocol", protocol: PROTOCOL }, 426);
    if (!ROUTES.has(`${request.method} ${pathname}`)) return json({ error: "not found" }, 404);
    if (Number(request.headers.get("content-length") ?? 0) > MAX_BODY) return json({ error: "too large" }, 413);
    // The readable copy, page by page, as delivery 1 served it (`setup cloud --restore`).
    if (pathname === "/v1/export") {
      try {
        return await exportPage(request, env.DB, new URL(request.url));
      } catch (e) {
        if (e instanceof HttpError) return json(e.body, e.status);
        return json({ error: String(e?.message ?? e) }, 500);
      }
    }
    const out = await env.MEMORY.get(env.MEMORY.idFromName("memoria")).fetch(request);
    // The hive's state says its Worker's version too, as delivery 1's does: `setup` deploys it
    // again when it is older than the binary's (device keys came in version 2).
    if (pathname === "/v1/state" && out.ok) return json({ ...(await out.json()), worker_version: WORKER_VERSION });
    return out;
  },
};
