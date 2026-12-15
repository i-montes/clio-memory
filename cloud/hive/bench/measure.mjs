// Seeds the hive with synthetic memories the size of a real one and measures each call, through
// the same tools a machine calls (`POST /v1/call`, then `POST /v1/vectors` after a write).
//   CLIO_TOKEN=… node bench/measure.mjs [url]     (default http://127.0.0.1:8799, a `wrangler dev`)
// Nothing here comes from a real memory: texts are random words, vectors random unit vectors.
// Vocabulary: 60 common words and 3000 rare ones (30% of the words), so a query matches some
// memories, not all. Lengths follow what a real memory showed on 2026-12-15: 189 active (texts of ~800 characters,
// p95 1218) and 70 replaced, with 384-dimension vectors.

const BASE = process.argv[2] ?? "http://127.0.0.1:8799";
const MODEL = "granite-embedding-311m-multilingual-r2-q8@384";
const WHO = { actor: "mcp:bench", project: "bench", model: MODEL };
const DIM = 384;
const WORDS = (
  "memoria equipo nube servidor agente sesión prueba error causa arreglo decisión porque " +
  "versión rama cambio archivo carpeta orden usuario persona proyecto lección regla bloque " +
  "sueño juez vector texto búsqueda contexto cuota cuarentena secreto token cuenta despliegue " +
  "worker objeto durable consulta índice tabla fila columna esquema migración prueba lento " +
  "rápido simple medida límite plan gratis pago tiempo minuto hora día semana mes año"
).split(" ");

// mulberry32: 32-bit integer math, so it does not fall into the short cycles a float LCG does.
let seed = 42;
const rand = () => {
  let t = (seed = (seed + 0x6d2b79f5) | 0);
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
};
const pick = (a) => a[Math.floor(rand() * a.length)];

// Rare words too, as a real memory has (names of tools, files, versions): ~30% of the words.
const SYL = "ba be bi bo bu ca ce ci co cu da de di do du fa fe fi fo ga ge gi go la le li lo lu ma me mi mo mu na ne ni no nu pa pe pi po pu ra re ri ro ru sa se si so su ta te ti to tu va ve vi vo za ze zi zo".split(" ");
const RARE = Array.from({ length: 3000 }, () => pick(SYL) + pick(SYL) + pick(SYL) + pick(SYL));

function text(len) {
  let s = "";
  while (s.length < len) s += (s ? " " : "") + (rand() < 0.3 ? pick(RARE) : pick(WORDS)) + (rand() < 0.1 ? "." : "");
  return s.slice(0, len);
}

// Mean ~800, p95 ~1150, within 200..1200 (an agent's memory holds at most 1200 characters).
const length = () => Math.max(200, Math.min(1200, Math.round(800 + (rand() + rand() + rand() - 1.5) * 520)));

function vector() {
  const v = Array.from({ length: DIM }, () => rand() * 2 - 1);
  const n = Math.hypot(...v);
  return v.map((x) => x / n);
}

async function post(path, body) {
  const t0 = performance.now();
  const r = await fetch(BASE + path, {
    method: "POST",
    // x-bench-call names the tool, so `wrangler tail` on a real account can split CPU by call
    headers: { authorization: `Bearer ${process.env.CLIO_TOKEN}`, "x-clio-protocol": "2", "x-bench-call": body.tool ?? "vectors" },
    body: JSON.stringify({ ...WHO, ...body }),
  });
  const text = await r.text();
  if (!r.ok) throw new Error(`${path}: ${r.status} ${text}`);
  const out = JSON.parse(text);
  if (out.error) throw new Error(`${path}: ${out.error}`);
  return { ...out, wall: performance.now() - t0 };
}

const call = (tool, args, vector) => post("/v1/call", { tool, args, vector });

const saved = [];
// A write and then the vector it asks for: what a machine does.
async function write(tool, args, content) {
  const out = await call(tool, args);
  const v = vector();
  const pairs = out.embed.map(([id]) => [id, v]);
  const vec = pairs.length ? await post("/v1/vectors", { vectors: pairs, twin: out.twin }) : { ms: 0 };
  const m = /\(m(\d+)/.exec(out.answer);
  if (!m) throw new Error(`unexpected answer: ${out.answer}`);
  const id = Number(m[1]);
  saved.push({ id, content, v });
  return { ...out, vectors_ms: vec.ms };
}

const save = () => {
  const content = text(length());
  return write("memory_save", { text: content, title: text(40), kind: "semantic" }, content);
};

const replace = (old) => {
  const content = text(length());
  return write("memory_update", { id: old.id, text: content }, content);
};

function stats(name, runs) {
  const q = (xs, p) => xs.slice().sort((a, b) => a - b)[Math.min(xs.length - 1, Math.floor(xs.length * p))];
  const wall = runs.map((r) => r.wall);
  const inner = runs.map((r) => r.ms);
  const avg = (xs) => xs.reduce((a, b) => a + b, 0) / xs.length;
  return {
    call: name,
    n: runs.length,
    wall_p50: +q(wall, 0.5).toFixed(2),
    wall_p95: +q(wall, 0.95).toFixed(2),
    wall_max: +Math.max(...wall).toFixed(2),
    do_p50: +q(inner, 0.5).toFixed(2),
    do_p95: +q(inner, 0.95).toFixed(2),
    rows_read: Math.round(avg(runs.map((r) => r.rows_read))),
    rows_written: Math.round(avg(runs.map((r) => r.rows_written))),
    statements: Math.round(avg(runs.map((r) => r.statements))),
    vectors_ms_p95: runs[0].vectors_ms === undefined ? undefined : +q(runs.map((r) => r.vectors_ms), 0.95).toFixed(2),
  };
}

async function measureReads(label, n) {
  const search = [];
  const rare = [];
  const context = [];
  for (let i = 0; i < n; i++) {
    // a query near a saved memory: some of its words, its vector with noise
    const m = pick(saved);
    const words = m.content.split(" ");
    const at = Math.floor(rand() * Math.max(1, words.length - 4));
    const query = words.slice(at, at + 4).join(" ");
    const v = m.v.map((x) => x + (rand() - 0.5) * 0.05);
    search.push(await call("memory_search", { query }, v));
    // closer to an agent's query: the memory's own rare words (names, files), and one common
    const own = words.filter((w) => !WORDS.includes(w.replace(".", "")));
    const pointed = [pick(own), pick(own), pick(WORDS)].join(" ");
    rare.push(await call("memory_search", { query: pointed }, v));
    context.push(await call("memory_context", {}, null));
  }
  return [
    stats(`memory_search @${label}`, search),
    stats(`search, rare words @${label}`, rare),
    stats(`memory_context @${label}`, context),
  ];
}

const N = Number(process.env.N ?? 200);
const REPLACED = Number(process.env.REPLACED ?? 70);
const results = [];

for (let i = 0; i < N; i++) await save();
for (let i = 0; i < REPLACED; i++) await replace(saved[i]);
results.push(...(await measureReads(`${N} activas`, 200)));

const saves = [];
for (let i = 0; i < N; i++) saves.push(await save());
results.push(stats(`memory_save ${N}→${2 * N}`, saves));
results.push(...(await measureReads(`${2 * N} activas`, 200)));

console.table(results);
console.log(JSON.stringify(results));
