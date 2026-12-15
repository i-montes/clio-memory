# La colmena, entrega 1: el prototipo medido

Fecha: 2026-12-15 · Plan: [2026-12-15-colmena-1-prototipo.md](../plans/2026-12-15-colmena-1-prototipo.md) · Diseño: [2026-12-14-colmena-design.md](2026-12-14-colmena-design.md)

## En Cloudflare de verdad (2026-12-15)

Desplegada con un nombre aparte (`clio-memory-medida`) en la cuenta de Iván, que es de pago. Se midió el CPU que Cloudflare dice de cada petición (`wrangler tail`, `cpuTime`), con `bench/measure.mjs` contra 200 y luego 400 memorias activas. El Worker y la base de prueba se borraron al final.

| Llamada | Antes (90 sentencias) | Después de esta entrega | Más de 10 ms |
|---|---|---|---|
| `memory_search` | p50 9 ms · p95 14 ms | p50 5–6 ms · p95 10–11 ms | 52 de 219 → 9–13 de ~220 |
| `memory_context` | p50 3 ms · p95 6 ms | p50 4 ms · p95 7–8 ms | 0–1 |
| `memory_save` | p50 2 ms · p95 6 ms | p50 2 ms · p95 7 ms | 1 (máximo 29–33 ms, la primera) |
| `/v1/vectors` | p50 3 ms · p95 7 ms | p50 3–4 ms · p95 9–10 ms | 2–4 |
| alarma que copia a D1 | — | p50 3 ms · p95 10 ms · máximo 10 ms | 0 (470 operaciones copiadas, todas con su equipo) |
| Worker de entrada | 0 ms | 0 ms | 0 |

Lo que bajó la búsqueda:
- **la cobertura se cuenta en SQL** (`Store::search_covering`), sobre el texto ya raizado del índice: solo cruzan a wasm los candidatos que cubren la consulta, en vez de 50 filas completas por lugar que el motor volvía a raizar;
- **un lugar sin nada visible no corre `MATCH`**, que lee el índice de todos los lugares antes de que el join descarte los ajenos;
- **la colmena se compila para velocidad** (`opt-level = 3`, SIMD de wasm): 2,0 MB, 700 KB comprimido, lejos de los 3 MB del plan gratis;
- agrupar las sentencias (de 90 a 44) casi no movió el CPU: lo caro era el cálculo, no las idas a SQLite.

**Lo que queda:** una de cada 20 búsquedas pasa de 10 ms por 1–5 ms a 400 memorias. Desde una cuenta de pago no se puede ver si Cloudflare las corta en el plan gratis. Si las corta, el siguiente paso es achicar el pozo de candidatos en la nube, midiendo la calidad con las evaluaciones.

**Unirse:** restaurar 400 memorias (250 KB de export) tarda 37 ms en nativo (`restore_time`), y en el Durable Object es una sola petición. Pasa de 10 ms. Ocurre una vez por cuenta; si el plan gratis la corta, hay que partir la restauración en pasos.

## Entrega 2: medida otra vez, a través de las herramientas (2026-12-15)

**Corrección.** El generador de números de `bench/measure.mjs` era un LCG en números de coma flotante: pasado 2⁵³ pierde precisión y cae en ciclos cortos. Por eso los textos sintéticos de abajo eran menos variados de lo que parecían. Ahora usa mulberry32, con enteros de 32 bits. **Con textos variados de verdad, la búsqueda cuesta más de lo que dice la entrega 1.**

Ahora en el Durable Object corre la capa de herramientas entera (`tools::Session`), como contestará la colmena. Medido con `wrangler dev` en el mismo servidor, tiempo dentro del Durable Object:

| Llamada | 200 activas (p50/p95) | 400 activas (p50/p95) | Filas leídas (400) |
|---|---|---|---|
| `memory_search`, cuatro palabras seguidas de una memoria | 16/16 ms | 17/18 ms | 3308 |
| `memory_search`, dos palabras raras y una común | 14/15 ms | 16/17 ms | 2438 |
| `memory_context` | 4/5 ms | 5/6 ms | 2333 |
| `memory_save` (más 8 ms de `/v1/vectors`) | 4/4 ms | | 822 |

En nativo, sobre los mismos datos (`tests/sqlhost.rs`, `tools_search_time`):
- el motor solo (`recall_many`) tarda 6,8 ms;
- `memory_search` entero, 8,3 ms: la capa de herramientas agrega un 20 %;
- `memory_context`, 2,2 ms.

Dentro del Durable Object, el SQL cuesta unas 3 veces lo nativo: cada búsqueda pasa por JavaScript unas 150 filas completas de 800 caracteres. El resto cuesta unas 1,6 veces.

**Ya arreglado en esta medida:**
- cada petición abre un motor nuevo, pero la copia de los vectores y los ids visibles viven en un `SqlCache` del Durable Object, que se vacía en cada escritura y cuando una transacción falla;
- la lista de memorias que esperan vector solo se busca después de una escritura (costaba 2–3,5 ms en cada lectura);
- la cuota del agente solo se escribe si cambió;
- el uso se anota al buscar en vez de encolarse como `Touch`, porque nadie corre la cola en la nube.

**Lo que todavía no se sabe:** si el límite de 10 ms de CPU del plan gratis vale dentro de un Durable Object.
- La [página de límites de los Durable Objects](https://developers.cloudflare.com/durable-objects/platform/limits/) dice 30 s por petición, sin distinguir planes, y que tienen el mismo límite que cualquier Worker.
- La [página de límites de Workers](https://developers.cloudflare.com/workers/platform/limits/) dice 10 ms en el plan gratis.

Con 10 ms, la búsqueda no cabe hoy.

## Después: la búsqueda, más barata (2026-12-15, PR #28, con el generador defectuoso)

En nativo, la búsqueda se iba así (ms por búsqueda, sobre SQLite en memoria):

| Fase | Antes | Después |
|---|---|---|
| Cobertura: cuántas palabras de la consulta tiene cada candidato | 3,5 | 1,6 |
| Búsqueda por texto en SQL | 2,0 | 2,0 |
| Vectores | 0,5 | 0,5 |
| Usos y señales | 0,2 | 0,2 |
| **Total** | **6,2** | **4,3** |

La cobertura ahora raiza cada palabra distinta una sola vez por búsqueda, solo busca las palabras de la consulta y deja de leer un candidato apenas alcanza la cobertura pedida. El resultado es el mismo: lo prueba `coverage_answers_as_counting_the_query_in_the_text_tokens`. Dentro del Durable Object, la búsqueda pasó de 9–10 ms a **7 ms** con 200 memorias, y de 11–12 a **8 ms** con 400. Cabe bajo los 10 ms con un 20 % de margen. Lo siguiente que más pesa es la búsqueda por texto en SQL, que trae 50 candidatos completos por lugar.

## Veredicto (entrega 1, con el generador defectuoso)

| Medida | Meta (plan gratis) | Resultado | ¿Cabe? |
|---|---|---|---|
| Tamaño comprimido | < 3 MB | **548 KB** (18 %) | Sí, de sobra |
| `memory_save` | < 10 ms | 1–2 ms | Sí |
| `memory_context` | < 10 ms | 2–3 ms | Sí |
| `memory_search` | < 10 ms | **9–10 ms con 200 memorias, 11–12 ms con 400** | **Justo en el límite, o pasado** |
| Filas leídas por día | < 5 M | unos 2,6 M en la mezcla de abajo (4,2 M si todo fueran búsquedas) | Sí |
| Filas escritas por día | < 100 000 | unas 14 000 | Sí |
| Peticiones por día | 100 000 (Worker y Durable Object) | 3000 de cada uno | Sí |
| Duración del Durable Object | 13 000 GB-s por día | 10 800 como máximo, aunque esté activo las 24 horas (128 MB) | Sí |

Todo cabe salvo la CPU de la búsqueda, que queda en el borde. Dos cosas no se pueden saber sin Cloudflare de verdad:

1. **Si el límite de 10 ms aplica dentro de un Durable Object en el plan gratis.** La documentación no lo aclara: la página de límites de los Durable Objects da 30 s de CPU por petición, sin cifra aparte para el plan gratis, y la de Workers da 10 ms en el plan gratis. Este documento asume lo más estricto, 10 ms.
2. **Cuánto más rápida es la CPU de Cloudflare que la de este servidor.** Las medidas se tomaron en un servidor con 4 núcleos ARM Neoverse-N1.

## Cómo se midió

- **El prototipo** está en `cloud/engine/`. El motor de clio-memory, compilado a `wasm32-unknown-unknown`, corre dentro de un Durable Object con SQLite (`Engine::over_sql` sobre `ctx.storage.sql`). Nunca se desplegó.
- **El tamaño** sale de `wrangler deploy --dry-run` (wrangler 4.169.1): 1496 KB sin comprimir, 548 KB con gzip.
- **La CPU** se midió con `wrangler dev`, que corre workerd, el motor de Cloudflare, en este servidor, con `node cloud/engine/bench/measure.mjs`:
  1. siembra 200 memorias sintéticas y reemplaza 70;
  2. hace 200 búsquedas y 200 contextos;
  3. hace 200 guardados más, hasta llegar a 400 activas;
  4. repite las búsquedas y los contextos.
- **Las cifras de CPU** son el tiempo dentro del Durable Object (`performance.now()` alrededor de la llamada al motor, con resolución de 1 ms en local). Las medidas desde afuera suman 12–14 ms del proxy local de `wrangler dev` a cada llamada, así que no sirven para esto.
- **La memoria real**, leída en solo lectura, solo aportó su tamaño: 189 activas, 70 reemplazadas, textos de unos 800 caracteres (p95: 1218) y vectores de 384 dimensiones. Nada de su contenido entró al repositorio.
- **Las memorias sintéticas** usan 60 palabras comunes y 3000 raras (30 % de las palabras). Cada búsqueda lleva cuatro palabras de una memoria y el vector de esa memoria con ruido. Unas 170 de cada 200 búsquedas traen resultados por vector.
- **La mezcla del día** son 10 agentes × 300 llamadas: la mitad búsquedas, 20 % contextos y 30 % guardados.

| Llamada | p50 | p95 | Filas leídas | Filas escritas | Sentencias SQL |
|---|---|---|---|---|---|
| `memory_search`, 200 activas | 9 ms | 10 ms | 518 | 3 | 19 |
| `memory_context`, 200 activas | 2 ms | 2 ms | 250 | 0 | 14 |
| `memory_save`, de 200 a 400 | 1 ms | 2 ms | 23 | 10 | 16 |
| `memory_search`, 400 activas | 11 ms | 12 ms | 1411 | 3 | 19 |
| `memory_context`, 400 activas | 2 ms | 3 ms | 810 | 0 | 14 |

## Dónde se va el tiempo de la búsqueda

- **No es WASM.** La misma búsqueda en nativo, sobre SQLite en memoria (`tests/sqlhost.rs`, `native_search_time`), tarda 6,3 ms (p50) en este servidor. WASM y el puente a JavaScript la multiplican por 1,7, aproximadamente.
- **Unos 2,6 ms de esos 6,3 son SQL**, y casi todos son la búsqueda por texto: un OR de las palabras de la consulta, ordenado por bm25 y con un pozo de 50 candidatos completos por lugar (proyecto, personal, lecciones).
- **El resto es el motor:** por cada candidato vuelve a raizar el texto para medir cuántas palabras de la consulta cubre, junta los resultados por texto y por vector, y recorta al presupuesto. Memorizar las raíces durante una consulta solo ahorró 0,5 ms, así que se descartó.
- **Las palabras comunes encarecen la búsqueda:** una consulta solo con palabras raras tarda 2–3 ms.
- **Ya está corregido en el prototipo:**
  - los usos y las señales de cada candidato se piden en una sentencia por lote, no en una por memoria (de 113 sentencias a 19);
  - los vectores se leen una vez y quedan en la memoria del Durable Object, que vive entre peticiones;
  - la copia se vacía en cada escritura de vectores (lo prueba `a_vector_stored_after_a_search_is_seen_by_the_next`).

## Lo que encontró el prototipo y la entrega 2 debe resolver

- **La búsqueda tiene que bajar de unos 6 ms en este servidor** para tener margen bajo 10 ms en el plan gratis. Se puede probar a pedirle a la búsqueda por texto solo ids y puntaje, y traer completos únicamente los que sobreviven; o achicar el pozo. Ambas cosas aceleran también el motor local.
- **El motor necesita recibir el vector de una memoria dada.** El prototipo usa `embed_pending(1)` (la memoria recién guardada), porque `embed_pending` falla el lote entero si una memoria vieja no tiene vector.
- **Los trabajos en cola no corren en la nube.** Cada búsqueda encola un `Touch` (3 filas escritas) que nadie aplica. Hay que correrlos al final de la petición o con una alarma del Durable Object.
- **`SqlHostStore` cubre solo lo que tocan guardar, buscar y el contexto.** El resto contesta `Unsupported`. Falta decidir si se completa o si el almacén de archivo pasa a escribirse sobre `SqlHost`, para tener un solo SQL.
- **Comprobado en workerd:**
  - el FTS5 con `unicode61 remove_diacritics 2` funciona: «cancion» encuentra «canción»;
  - `transactionSync` deshace lo escrito cuando el motor devuelve un error;
  - los parámetros `:nombre` se ligan por posición.
- **workers-rs no expone `transactionSync`**, por eso el prototipo usa `wasm-bindgen` directo con un JS de 15 líneas (`cloud/engine/js/host.js`), en vez de `worker` y `worker-build`. Así hay menos dependencias y el rollback queda garantizado.

## Lo que hay que decidir

La búsqueda pasa los 10 ms por poco en este servidor. Hay dos caminos, que no se excluyen:

1. **Medir en Cloudflare de verdad** desplegando este prototipo una vez en la cuenta de Iván. Esto lo hace la persona, con su sesión de Wrangler: `cd cloud/engine && npx wrangler@4.169.1 deploy`, luego `node bench/measure.mjs https://…`, mirar «CPU time» en el panel de Cloudflare y borrar el Worker. El prototipo no tiene token, así que debe borrarse al terminar.
2. **Empezar la entrega 2 por la búsqueda:** bajarla a menos de 6 ms en este servidor antes de construir el resto de la colmena.

Recomendación: la 2 primero. El arreglo sirve igual con o sin colmena, y el despliegue de prueba se puede hacer después, con un número más holgado.
