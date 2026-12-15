// The hive prototype: one Durable Object, "memoria", holds the engine. Not deployed (delivery 1
// only measures it); there is no token here, so it must never be.
import { DurableObject } from "cloudflare:workers";
import wasm from "../pkg/clio_memory_hive_bg.wasm";
import { initSync, Hive } from "../pkg/clio_memory_hive.js";

initSync({ module: wasm });

export class Memory extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.hive = new Hive(ctx.storage);
  }

  async fetch(request) {
    const body = await request.text();
    const started = performance.now();
    try {
      const out = JSON.parse(this.hive.call(body));
      out.ms = performance.now() - started;
      return Response.json(out);
    } catch (e) {
      return new Response(String(e && e.message || e), { status: 500 });
    }
  }
}

export default {
  async fetch(request, env) {
    if (request.method !== "POST" || new URL(request.url).pathname !== "/call") {
      return new Response("not found", { status: 404 });
    }
    return env.MEMORY.get(env.MEMORY.idFromName("memoria")).fetch(request);
  },
};
