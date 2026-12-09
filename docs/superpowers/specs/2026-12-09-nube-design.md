# clio-memory en la nube: una memoria para todos los equipos

Fecha: 2026-12-09 · Estado: aprobado por Iván el 2026-12-09 · Entregas: 1 (subir) y 2 (varios equipos escriben)

Este documento es el diseño. La entrega 1 está diseñada entera; la entrega 2 está esbozada y tendrá su propio diseño cuando llegue. Si un plan y este documento chocan, manda este documento.

## Intención

Iván lo pidió el 2026-12-09, con sus palabras:

- **Una sola memoria.** «Si yo voy a tener Clio en el servidor y voy a tener Clio en el computador, lo que yo espero es que los dos tengan la misma base de memoria […] como si estuviese hablando con el mismo.» Lo mismo para los demás agentes de sus máquinas.
- **Local primero.** «En el caso en el que no tenga datos o no tenga internet debe ser posible que funcione de forma local»; con conexión, se sincroniza.
- **Natural, sin comandos.** Al actualizar, clio-memory ve que la nube no está configurada y pregunta «¿quieres hacer un respaldo al Cloudflare Worker?»; comprueba Wrangler, guía la sesión si no la hay, crea la base y sube todas las memorias que ya existen.
- **Legible en D1.** Eligió que Cloudflare guarde las memorias en claro, en D1 (no cifradas, no Postgres).
- **Se sabe de dónde vino cada memoria:** qué agente y desde qué equipo, «en el caso de que haya una memoria colocada mal».
- **Una aplicación futura** suya se conectará a esa base.
- **El proyecto es público.** «No queda en mi base de datos, queda en la base de datos del usuario.» Cada persona que instala clio-memory crea el Worker y el D1 **en su propia cuenta de Cloudflare**; no hay ningún servicio central, ni de Iván ni del proyecto.

## Metas, no-metas y anti-metas

**Metas de la entrega 1**
1. Tras un «sí» en `setup`/`update`, la memoria local entera queda en un D1 de la cuenta de Cloudflare de quien lo instala, y cada cambio posterior sube solo.
2. Sin internet todo funciona como hoy; lo pendiente sube cuando vuelve la conexión.
3. La copia de D1 basta para **restaurar** la memoria en una máquina vacía.
4. En D1 cada memoria se lee con SQL corriente y dice agente, sesión y equipo.
5. La búsqueda, el modelo de vectores y el motor no cambian: siguen locales.

**No-metas de la entrega 1** (van en la 2 o después): que dos equipos escriban la misma memoria; bajar cambios de otros equipos; una API HTTP para la aplicación; búsqueda por significado en la nube; cifrado; copia de la bóveda de Clio (esa va por restic → R2, aparte).

**Anti-metas** (sería un fracaso aunque funcione)
- Subir algo sin el «sí» explícito de la persona, o que un agente conecte la nube por su cuenta (ver «Seguridad» para el límite real de esto).
- Que una escritura o una búsqueda espere a la red, o falle porque no hay red.
- Que una memoria purgada siga legible en D1.
- Que la nube permita saltarse las reglas del motor (cuota, detector de secretos, cuarentena).
- Tener que rehacer el formato o la base de D1 para la entrega 2.
- Que el binario, el Worker o la documentación lleven algo de una cuenta concreta (un id de cuenta, una URL, un subdominio): todo sale de la sesión de Wrangler de cada persona.

## Restricciones (lo que hay hoy)

- **El log es la verdad.** `operations` es solo-agregar; cada operación lleva las memorias completas de antes y después (`changes`). Las tablas y el índice de texto se reconstruyen desde él (`rebuild_projection`).
- **Un archivo, un escritor**, y el demonio no deja la base abierta entre llamadas. Escriben cinco: el demonio (`m` y MCP); `m` y `mcp` en su propio proceso cuando no hay demonio (`agent_cli.rs`); las órdenes de la persona (`purge`, `promote`, `archive`, `revert`, `remember`, `feedback`, `import`), que abren el motor directo (`write.rs`); Clio por la librería; y el sueño.
- **Hay dos sueños**: `clio-memory sleep` y el de Clio (`clio memory sleep`), que llama a `sleep::run_judged` de la librería con su propio timer. En el portátil de Iván el timer hoy es el de clio-memory.
- **`purge` reescribe el pasado**: vacía los textos de la memoria en cada operación que la tocó (`redact_operations`, `scrub`), **borra su fila de `memories`** (`fold::forget`) y borra sus pines, revisiones, relaciones, uso y feedback. El sueño además repasa snapshots viejos sin operación nueva (`rescrub_purged`). (`docs/motor.md` dice otra cosa sobre la fila; se corrige en esta entrega.)
- **`update` corre `setup --yes`**, y `--yes` hoy no pregunta nada, ni en una terminal.
- **`import` rechaza el archivo entero** si una operación lleva algo que parece un secreto (S-18).
- **El export ya existe** (`ExportRecord`, formato 1.1): cabecera, `scope`, `actor`, `operation`, `decision`, `block`, `block_memory`, `usage`, `feedback`, `pin`, `review`, `relation`. `Engine::import` restaura un export en un archivo vacío conservando cada id.
- **HTTP se hace con `curl`**, con la configuración por su entrada estándar (así llama a Temis, `src/temis.rs`); no hay cliente HTTP en las dependencias y no se agrega uno.
- **`setup` ya pregunta** en una terminal por la interfaz `Screen` (`setup_flow.rs`), que los tests reemplazan; sin terminal no pregunta.
- **Órdenes de la persona**: se niegan desde un agente salvo `CLIO_MEMORY_AS_PERSON=1` (`write.rs`).
- Clio enlaza la librería fijada por commit. La entrega 1 **no cambia el esquema local** (sigue en 2); a Clio solo le toca subir ese commit, para que su sueño también suba.
- Tamaño real hoy: 370 operaciones, 364 memorias, 4 MB.

## Enfoques considerados

| | Qué es | Por qué sí / por qué no |
|---|---|---|
| **A. Worker + D1 propio** (elegido por Iván) | El motor sigue igual; un Worker recibe el log y mantiene en D1 una copia legible | Todo en Cloudflare, sin tocar la base del motor, comprobable con «export local = export de la nube». El protocolo es nuestro |
| B. Turso Sync | Cambiar el motor a Turso Database y sincronizar con Turso Cloud | Sin FTS5 (nuestra búsqueda de texto), sin la API de copia que usa el sueño, API solo asíncrona, versión `0.9.0-pre`, y solo Turso Cloud. Reescribe la base del motor para ahorrar la parte pequeña |
| C. `sqlite-sync` (CRDT) + Postgres | Extensión que mezcla tablas por columnas | Exige ids de texto (se pierden los `m363`), una extensión nativa por plataforma y un servicio más que alojar |

Ninguno resuelve solo lo difícil de varios escritores (ids que chocan, log frente a tablas, dos sueños): eso es de la entrega 2 con cualquiera.

## Entrega 1: subir

### Piezas

1. **El Worker** (`cloud/worker.js`, `cloud/schema.sql`, `cloud/wrangler.jsonc`): JavaScript sin paso de compilación ni dependencias, empotrado en el binario con `include_str!`.
2. **`src/cloud.rs`** (librería): la configuración, la pasada de subida, el estado.
3. **`clio-memory setup cloud`** y la pregunta dentro de `setup`/`update`.
4. **Quién dispara la subida**: el demonio y el sueño.

### El Worker y su D1

Un Worker `clio-memory` con un D1 `clio-memory` enlazado como `DB` y un secreto `CLIO_TOKEN`. Toda ruta exige `Authorization: Bearer <token>` (comparación en tiempo constante); sin el secreto configurado, el Worker lo niega todo.

Tablas de D1: las mismas del motor y con sus mismas columnas —`scopes`, `actors`, `operations`, `memories`, `decisions`, `blocks`, `block_memories`, `feedback`, `pins`, `reviews`, `relations`— más:

- `operations.device` y `memories.device`: el nombre del equipo que la subió (la procedencia «desde dónde»; el «quién» ya está en `actor` y `session`).
- `operations.seq INTEGER`: el orden global que da el Worker al recibir (en la entrega 1 coincide con el id; existe para la 2).
- `devices(name, number, joined_at, writer)`: los equipos; el primero es el número 0 y el escritor.
- `meta(key, value)`: versión del protocolo y del Worker.

`memories` es la copia legible: el Worker la mantiene aplicando el `after` de cada cambio de cada operación, igual que `fold` en el motor; solo una `Purge` borra una fila.

Rutas (`/v1/…`), todas JSON:

| Ruta | Qué hace |
|---|---|
| `GET state` | `{protocol, worker_version, writer, last_op, last_op_hash, last_decision, tables: {nombre: hash}}` |
| `PUT tables` | Reemplaza enteras, en un lote atómico, las tablas pequeñas que se manden: `scopes`, `actors`, `blocks`, `block_memories`, `feedback`, `pins`, `reviews`, `relations` |
| `POST ops` | `{device, prev_hash, records: [operation o decision…]}` en orden de id. Niega (409) si `device` no es el escritor, si el primer id no es `last_op + 1`, o si `prev_hash` no es `last_op_hash` (historias que se separaron). Un solo `db.batch()`: guarda las filas y actualiza `memories` |
| `GET export?after=N` | El export del motor (mismas líneas JSON), por páginas |
| `POST writer` | Cambia el equipo escritor (para restaurar) |

Los registros que viajan son **los del export, tal cual los serializa el motor** (`ExportRecord`): no hay un segundo formato.

`last_op_hash` es el sha256 de la última operación tal como llegó (id, tipo, memoria, actor, momento); el equipo calcula el mismo sobre su fila local antes de subir. No cambia con una purga, porque esos campos no se vacían.

**Purga.** Al recibir una operación `Purge` de la memoria M, el Worker, en el mismo lote: **borra la fila de M en `memories`**, vacía todos los campos de texto de M (los de `scrub`, enteros: así el repaso del sueño no necesita viajar) en el `before`/`after` de cada operación que la tocó, pone en nulo `decisions.reason` de esas operaciones y borra sus filas en `pins`, `reviews`, `relations`, `feedback` y `block_memories`. Es la misma regla que `purge_one`, escrita una vez en JS. Límite conocido: el *Time Travel* de D1 guarda 30 días (7 en el plan gratis); el texto purgado es recuperable desde la cuenta de Cloudflare durante ese plazo. La pregunta del `setup` lo dice.

### La configuración local

`<datos>/cloud.json`, 0600, como `temis.json`: `{url, token, device, answer}`. `answer` es `"yes"`, `"no"` (no volver a preguntar) o ausente. La URL debe ser `https://` (`--allow-http` solo para tests, como Temis). El token (32 bytes al azar, en hex) se genera en el `setup`, nunca se imprime ni va a un log, y llega a `curl` y a `wrangler` por la entrada estándar.

`<datos>/cloud-state.json`: última subida buena, último error, último id subido. Lo leen `doctor` y `cloud status`.

### La pasada de subida (`cloud::sync`)

1. Sin `cloud.json` con `answer: "yes"` → no hace nada.
2. Si el mayor id local de `operations` es el último subido y ninguna tabla pequeña cambió → no hace nada **y no toca la red**.
3. Toma `<datos>/cloud.lock` (flock, sin esperar: si otra pasada corre, sale).
4. Abre la base **solo para leer** (nunca toma el candado de escritura) y saca un export consistente de lo que falta.
5. `GET state`. Sin red, o con error → lo anota en `cloud-state.json` y termina en silencio.
6. `PUT tables` con las tablas cuyo hash difiere; luego `POST ops` en trozos de hasta 100 registros o 500 KB.
7. Un 409 «otro equipo escribe» o un protocolo más nuevo → se anota y no se reintenta hasta que la persona actúe; `doctor` lo explica.

No se sube: `vectors` (se recalculan), `jobs`, `quota_counter`, ni `usage` (cambia en cada búsqueda; en la restauración empieza en cero).

### Quién la dispara

- **El demonio**, después de contestar una llamada: agenda una pasada a los 5 s en un hilo aparte (las llamadas siguientes dentro de ese plazo no agendan otra). Nunca retrasa una respuesta.
- **Quien escribe en su propio proceso** (las órdenes de la persona, y `m`/`mcp` sin demonio): una pasada antes de salir, con 10 s de tope; si falla, queda anotado y la orden termina bien igual.
- **`purge`** espera su pasada y dice el resultado: «purgada también en la nube», o «sin conexión: se purgará en la nube al volver» (y sigue pendiente).
- **El sueño, en la librería** (`sleep::run` y `run_judged`): una pasada al empezar, siempre —también cuando el sueño mismo se salta—, y otra al terminar, para que sus propias purgas no esperen media hora. Al estar en la librería, el sueño de Clio la hereda cuando Clio suba su commit fijado. Así sube lo que escribió Clio y lo que quedó pendiente sin red, a más tardar en 30 minutos.
- **`clio-memory cloud sync`**, a mano (lo usan los tests y quien quiera).

Sin timer del sueño (ningún agente conectado, o un sistema sin servicios de usuario) solo se sube al usar la memoria; `doctor` lo dice.

### El `setup` guiado

`clio-memory setup` y `update`, en una terminal y sin `answer` anotado, preguntan una vez (por defecto «no»). Es la **única** pregunta que también se hace con `--yes` (que es como `update` corre `setup`), siempre que haya terminal; sin terminal nunca se pregunta. Tras un «no» no vuelve a salir:

> ¿Guardar tu memoria también en Cloudflare? Se crea un Worker y una base D1 en tu cuenta. Todo lo que hay en la memoria (también lo que espera revisión) queda allí **legible**, y lo que purgues sigue recuperable desde tu cuenta hasta 30 días.

Con «sí», o con `clio-memory setup cloud` (orden de la persona), cada paso se muestra como los demás del `setup` (✔/✖ con el motivo) y volver a correrlo retoma donde quedó:

1. **Wrangler**: `wrangler` en el `PATH`; si no, `npx --yes wrangler@4`; si no hay ninguno, dice cómo instalar Node y termina sin tumbar el resto del `setup`.
2. **Sesión**: `wrangler whoami`. Sin sesión, corre `wrangler login` con la terminal de la persona (abre el navegador). En una máquina sin navegador se respeta `CLOUDFLARE_API_TOKEN`, y el paso lo dice.
3. **Nombre del equipo**: pregunta, con el nombre de la máquina por defecto (se limpia como las firmas: `a-z`, `0-9`, `-`).
4. **Base**: `wrangler d1 create clio-memory`, o la reutiliza si existe; aplica `schema.sql` (`CREATE … IF NOT EXISTS`).
5. **Worker**: escribe los archivos empotrados en una carpeta temporal 0700, `wrangler deploy`, y luego `wrangler secret put CLIO_TOKEN` por la entrada estándar.
6. Escribe `cloud.json` y comprueba `GET state`.
7. **Primera subida**, con progreso, y al final compara cuentas: operaciones y memorias locales contra las de la nube. Antes de subir, si alguna memoria lleva algo que hoy parece un secreto (`find_secret`), dice cuántas y cuáles y pregunta si seguir.

Si la nube ya tiene memoria de otro equipo: con la memoria local vacía ofrece restaurar (abajo); con memoria local propia se niega y dice que unir equipos llega con la entrega 2.

Otras órdenes, todas de la persona: `setup cloud --check` (estado y versión del Worker), `setup cloud --remove` (desconecta este equipo y **muestra**, sin correrlas, las órdenes de `wrangler` que borran el Worker y la base), `cloud link` (muestra el código de enlace: URL y token en una sola cadena), `cloud status`.

**Actualizar el Worker.** El binario sabe qué versión del Worker lleva. Si la desplegada es más vieja, `update` en una terminal la vuelve a desplegar (pasos 1, 2 y 5); sin terminal, `doctor` lo dice. Una versión mayor del protocolo distinta detiene la subida hasta entonces.

### Restaurar en una máquina vacía

`clio-memory setup cloud --restore`: pide el código de enlace (por la entrada estándar), baja `GET export` y lo pasa a `Engine::import` (que ya exige archivo vacío, es todo-o-nada y recalcula los vectores). Después pregunta si este equipo pasa a ser el que escribe: con «sí», `POST writer`. No necesita Wrangler.

**Lo que parece un secreto.** `import` rechaza el archivo entero si una operación lleva algo así (S-18), y esa regla no se afloja. La restauración mira antes: si hay memorias así, las nombra y pregunta si restaurar **sin ellas** (les vacía los textos y agrega su `Purge`, que luego sube y las purga también en la nube) o cancelar.

**El equipo que quedó atrás.** Si sigue vivo, su siguiente pasada recibe 409 y deja de intentar. Sus escrituras locales siguen funcionando (lo local nunca falla), pero ya no suben: cada respuesta de escritura de `m` lleva una línea de aviso («la nube no recibe lo de este equipo: ahora escribe `X`»), y `doctor` lo explica. En la entrega 1 la única vuelta es exportar lo que solo está ahí, vaciar y restaurar; mezclar es la entrega 2.

### Seguridad

- El token son 256 bits; solo viaja por HTTPS y por la entrada estándar de `curl` y `wrangler`.
- **Límite real:** `cloud.json` tiene la misma protección que `memory.db` y que `temis.json` (0600, del usuario). Un agente con una shell libre como ese usuario ya puede leer y reescribir la memoria local; con el token puede además leer y escribir la copia de la nube, y el Worker no puede repetir las reglas del motor (cuota, detector, cuarentena): solo comprueba forma, orden y `prev_hash`. Los agentes en jaula (Clio) o en sandbox no alcanzan esa carpeta. El seguro de «orden de la persona» evita el accidente, no el ataque.
- El token **no va en la bóveda de Clio** (decidido con Iván): la persona tiene que poder verlo para llevarlo a otro equipo, y `cloud link` se lo muestra a ella en su terminal.
- **Es público**: el código del Worker lo lee cualquiera, así que su única defensa es el token; nada en él confía en que el cliente sea el nuestro.

### La aplicación futura

Si vive en Cloudflare, enlaza el mismo D1 y lee `memories` con `scopes`, `actors` y `device`; D1 tiene FTS5 para buscar por texto. La entrega 1 no hace una API HTTP para ella. Que la aplicación **escriba** es de la entrega 2 en adelante: sus textos entrarán como propuestas que un equipo pasa por `propose`, nunca directo a `memories`.

### Pruebas

- **El invariante**: después de cualquier secuencia de operaciones (agregar, actualizar, revertir, olvidar, fusionar, purgar, pines, bloques) y una pasada, `export local == GET export` registro por registro (sin la cabecera ni `usage`). Y `memories` de D1 == `memories` local.
- **Purga**: tras purgar y subir, el texto purgado no aparece en ninguna fila de ninguna tabla de D1.
- Sin red la pasada no falla ni escribe nada local salvo el estado; una escritura con la nube caída tarda lo mismo.
- Un hueco de ids o un equipo que no es el escritor recibe 409 y no cambia nada.
- El `setup` con una `Screen` falsa y programas falsos de `wrangler` y `curl` (como ya se prueba Temis y los agentes): sin Wrangler, sin sesión, base que ya existe, corte a la mitad y reanudación.
- Las órdenes de la persona se niegan desde un agente.
- Una prueba de punta a punta con el `curl` real contra el mismo `worker.js` servido por Node sobre `node:sqlite` (`cloud/dev-server.mjs`, sin instalar nada), obligatoria solo con `CLIO_MEMORY_REQUIRE_NODE=1` (en CI). La comprobación contra Cloudflare de verdad se hace una vez, a mano, antes de publicar.

## Entrega 2 (esbozo): varios equipos escriben

Se diseña cuando exista el segundo equipo. Lo que la entrega 1 ya le deja listo: `devices.number`, `operations.seq`, `device` en cada fila y el formato del export como protocolo.

- **Ids por bloques**: el equipo número *n* da ids desde *n* × 1 000 000 (portátil `m1…`, servidor `m1000001…`), para operaciones, memorias, decisiones y feedback. Lugares y actores se identifican por nombre.
- **Bajar y mezclar**: cada equipo baja lo que no tiene por `seq`; el orden de la nube manda; si lo bajado toca una memoria con cambios locales sin subir, se reconstruye la proyección.
- **Un solo sueño**: fusiona y purga un equipo; los demás solo hacen lo local (vectores).
- **Unirse** con el código de enlace, sin Wrangler.
- El equipo queda también en la base local y en `history` (esquema 3; Clio sube su versión fijada).

## Lo que queda a quien construya

- Cómo probar el Worker sin Cloudflare (funciones puras con `node:test` y `node:sqlite`, o miniflare).
- Los hashes de las tablas pequeñas y el troceo exacto.
- Los textos de los pasos y de `doctor`.
- La documentación para cualquier persona (README y `docs/instalador.md`): qué se crea en su cuenta, que cabe en el plan gratis de Cloudflare, qué queda legible y cómo borrarlo.
- Cómo sacar el `database_id` y la URL de la salida de Wrangler.
- De dónde sale el azar del token (`/dev/urandom` o una dependencia ya presente).

## Decisiones mías (Iván no las pidió; cámbialas si no te sirven)

1. Se sube **todo** el log, también lo que está en cuarentena: es la copia.
2. `usage` no sube: tras restaurar, el orden por uso empieza de cero.
3. La purga la aplica el Worker con la misma regla; el equipo no puede reescribir el pasado de la nube por otra vía.
4. `--remove` no borra nada en Cloudflare: muestra las órdenes.
5. (Confirmada por Iván.) El token vive en `cloud.json` (0600), como el de Temis; no en la bóveda de Clio. Ver el límite en «Seguridad».
6. La subida tarda hasta 5 s tras una escritura del demonio y hasta 30 min tras una de Clio; `purge` espera la suya.
7. En la entrega 1 un segundo equipo no puede subir: solo restaurar y tomar el relevo. El equipo que queda atrás sigue escribiendo en local con un aviso.
8. La pregunta de la nube se hace también bajo `--yes` cuando hay terminal: es la única excepción.
9. Una restauración no trae memorias que parecen un secreto: las deja fuera (purgadas) o se cancela.
10. La pasada del sueño va en la librería, así que Clio sube su commit fijado en esta entrega.
