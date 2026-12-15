// The clio-memory hive: one Durable Object, "memoria", holds the engine and answers every tool
// call of every machine. The token is the Worker's secret CLIO_TOKEN, as in ../../worker.js.
import { DurableObject } from "cloudflare:workers";
import wasm from "../pkg/clio_memory_hive_bg.wasm";
import { initSync, Hive } from "../pkg/clio_memory_hive.js";
import { authorized } from "../../worker.js";

initSync({ module: wasm });

const PROTOCOL = 2;
// A call is a tool's arguments and one vector; vectors come 8 at a time. Far under this.
const MAX_BODY = 1024 * 1024;

const json = (body, status = 200) => Response.json(body, { status });

export class Memory extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.hive = new Hive(ctx.storage);
  }

  async fetch(request) {
    const { pathname } = new URL(request.url);
    try {
      if (pathname === "/v1/state") return json(JSON.parse(this.hive.state()));
      const body = await request.text();
      const started = performance.now();
      const out = JSON.parse(pathname === "/v1/vectors" ? this.hive.vectors(body) : this.hive.call(body));
      out.ms = performance.now() - started;
      return json(out);
    } catch (e) {
      // A refused request (bad shape, another model): the engine's words, nothing written.
      return json({ error: String(e?.message ?? e) }, 400);
    }
  }
}

const ROUTES = new Set(["GET /v1/state", "POST /v1/call", "POST /v1/vectors"]);

export default {
  async fetch(request, env) {
    if (!authorized(request, env)) return json({ error: "unauthorized" }, 401);
    const { pathname } = new URL(request.url);
    const protocol = request.headers.get("x-clio-protocol");
    // A machine of delivery 1 speaks protocol 1: it is told to update, and nothing is written.
    if (protocol !== null && protocol !== String(PROTOCOL)) return json({ error: "protocol", protocol: PROTOCOL }, 426);
    if (!ROUTES.has(`${request.method} ${pathname}`)) return json({ error: "not found" }, 404);
    if (Number(request.headers.get("content-length") ?? 0) > MAX_BODY) return json({ error: "too large" }, 413);
    return env.MEMORY.get(env.MEMORY.idFromName("memoria")).fetch(request);
  },
};
