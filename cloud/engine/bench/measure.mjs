// Seeds the prototype with synthetic memories the size of a real one and measures each call.
//   node bench/measure.mjs [url]     (default http://127.0.0.1:8799, a `wrangler dev`)
// Nothing here comes from a real memory: texts are random words, vectors random unit vectors.
// Vocabulary: 60 common words and 3000 rare ones (30% of the words), so a query matches some
// memories, not all. Lengths follow what a real memory showed on 2026-12-15: 189 active (texts of ~800 characters,
// p95 1218) and 70 replaced, with 384-dimension vectors.

const URL_ = (process.argv[2] ?? "http://127.0.0.1:8799") + "/call";
const DIM = 384;
const WORDS = (
  "memoria equipo nube servidor agente sesión prueba error causa arreglo decisión porque " +
  "versión rama cambio archivo carpeta orden usuario persona proyecto lección regla bloque " +
  "sueño juez vector texto búsqueda contexto cuota cuarentena secreto token cuenta despliegue " +
  "worker objeto durable consulta índice tabla fila columna esquema migración prueba lento " +
  "rápido simple medida límite plan gratis pago tiempo minuto hora día semana mes año"
).split(" ");

let seed = 42;
const rand = () => ((seed = (seed * 1103515245 + 12345) % 2 ** 31) / 2 ** 31);
const pick = (a) => a[Math.floor(rand() * a.length)];

// Rare words too, as a real memory has (names of tools, files, versions): ~30% of the words.
const SYL = "ba be bi bo bu ca ce ci co cu da de di do du fa fe fi fo ga ge gi go la le li lo lu ma me mi mo mu na ne ni no nu pa pe pi po pu ra re ri ro ru sa se si so su ta te ti to tu va ve vi vo za ze zi zo".split(" ");
const RARE = Array.from({ length: 3000 }, () => pick(SYL) + pick(SYL) + pick(SYL) + pick(SYL));

function text(len) {
  let s = "";
  while (s.length < len) s += (s ? " " : "") + (rand() < 0.3 ? pick(RARE) : pick(WORDS)) + (rand() < 0.1 ? "." : "");
  return s.slice(0, len);
}

// Mean ~800, p95 ~1220, within 200..1300.
const length = () => Math.max(200, Math.min(1300, Math.round(800 + (rand() + rand() + rand() - 1.5) * 520)));

function vector() {
  const v = Array.from({ length: DIM }, () => rand() * 2 - 1);
  const n = Math.hypot(...v);
  return v.map((x) => x / n);
}

async function call(tool, args, vec) {
  const t0 = performance.now();
  const r = await fetch(URL_, { method: "POST", body: JSON.stringify({ tool, args, vector: vec }) });
  const body = await r.text();
  if (!r.ok) throw new Error(`${tool}: ${r.status} ${body}`);
  return { ...JSON.parse(body), wall: performance.now() - t0 };
}

const saved = [];
async function save(topic) {
  const content = text(length());
  const v = vector();
  const out = await call("memory_save", { content, title: text(40), topic }, v);
  saved.push({ content, v });
  return out;
}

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
    by_vector: runs.filter((r) => r.result.vector > 0).length,
  };
}

async function measureReads(label, n) {
  const search = [];
  const context = [];
  for (let i = 0; i < n; i++) {
    // a query near a saved memory: some of its words, its vector with noise
    const m = pick(saved);
    const words = m.content.split(" ");
    const at = Math.floor(rand() * Math.max(1, words.length - 4));
    const query = words.slice(at, at + 4).join(" ");
    const v = m.v.map((x) => x + (rand() - 0.5) * 0.05);
    search.push(await call("memory_search", { query }, v));
    context.push(await call("memory_context", {}, null));
  }
  return [stats(`memory_search @${label}`, search), stats(`memory_context @${label}`, context)];
}

const N = Number(process.env.N ?? 200);
const REPLACED = Number(process.env.REPLACED ?? 70);
const results = [];

for (let i = 0; i < N; i++) await save(`t${i}`);
for (let i = 0; i < REPLACED; i++) await save(`t${i}`); // same topic: replaces the old one
results.push(...(await measureReads(`${N} activas`, 200)));

const saves = [];
for (let i = 0; i < N; i++) saves.push(await save(`u${i}`));
results.push(stats(`memory_save ${N}→${2 * N}`, saves));
results.push(...(await measureReads(`${2 * N} activas`, 200)));

console.table(results);
console.log(JSON.stringify(results));
