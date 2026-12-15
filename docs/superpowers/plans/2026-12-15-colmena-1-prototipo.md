# La colmena, entrega 1 (prototipo medido): plan de implementación

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Saber, con números y sin cuenta de Cloudflare, si el motor de clio-memory compilado a WebAssembly cabe en el plan gratis de Workers: 3 MB comprimido, 10 ms de CPU por llamada, y filas de SQLite por día.

**Architecture:** El núcleo del crate (motor, reglas, recall) compila también para `wasm32-unknown-unknown`. Lo que necesita archivos, procesos o `rusqlite` se apaga **por plataforma, no por feature**: Clio usa `default-features = false` y no debe notar nada. El motor gana un segundo `Store`, `SqlHostStore`, que habla SQL a través de un rasgo pequeño (`SqlHost`). En la nube, `SqlHost` es el SQLite del Durable Object. En las pruebas, es `rusqlite` en memoria. Un crate aparte, `cloud/engine/` (workers-rs), envuelve el motor en un Durable Object. Nada se despliega y nada sale a una versión.

**Tech Stack:** Rust 1.95 (edición 2024), target `wasm32-unknown-unknown`, `worker` (workers-rs) y `worker-build` solo en `cloud/engine/`, Wrangler 4 (`deploy --dry-run`, `dev`), Node ≥ 22.

**Spec:** `docs/superpowers/specs/2026-12-14-colmena-design.md` (manda sobre este plan).

**Orden acordado (2026-12-15):** colmena entrega 1 → entrega 2 → compatibilidad con Windows → entregas 3 a 6. Windows va después de la 2 para no adaptar dos veces la parte local.

## Cómo salió (2026-12-15)

Resultado en [`2026-12-15-colmena-medida.md`](../specs/2026-12-15-colmena-medida.md). En qué se apartó la ejecución de este plan:

- **Task 4:** sin `worker` ni `worker-build`, porque workers-rs no expone `transactionSync`. Se usan `wasm-bindgen` y `js-sys` directo, con `cloud/engine/js/host.js` y `cloud/engine/js/worker.js`, y se compila con `cloud/engine/build.sh`.
- **Task 5:** un solo script, `bench/measure.mjs`, siembra y mide.
- **El SQL compartido** (columnas, visibilidad, esquema) pasó a `src/sql.rs`, para que los dos almacenes no puedan divergir.
- **La prueba de enteros fuera de ±2⁵³** quedó en el crate del Durable Object, que es donde se hace esa conversión.

## Global Constraints

- **Ninguna dependencia nueva en el crate `clio-memory`.** `worker`, `wasm-bindgen` y compañía viven solo en `cloud/engine/`, con su propio `Cargo.lock`. `cargo deny` y `cargo audit` del crate principal no cambian.
- `rusqlite` pasa a `[target.'cfg(not(target_family = "wasm"))'.dependencies]`. En nativo, todo compila y se comporta como hoy: el build de Clio (`default-features = false`) y el del binario no cambian.
- `unsafe_code = "forbid"`, `unwrap_used = "deny"`; `cargo fmt`, `cargo clippy --all-targets --all-features -- -D warnings`. El crate de `cloud/engine/` sigue las mismas reglas.
- La API pública nueva del crate es solo `SqlHost`, `SqlValue` y `Engine::over_sql`. `Store` sigue privado.
- Nada de una cuenta concreta (ni id, ni URL, ni subdominio). El prototipo se llama `clio-memory-prototipo` y nunca se despliega en esta entrega.
- Las memorias para medir son sintéticas. Nada de la memoria real de Iván entra al repositorio. De ella solo se toman, en solo lectura, cuántas hay y el largo de sus textos (media y p95).
- Sin versión nueva, sin release, sin cambios en `cloud/worker.js` ni en `cloud.json`.
- Textos para la persona en español; código y comentarios en inglés.
- Antes de fusionar, avisar a la sesión de Clio (clio-cb) que el motor gana `Engine::over_sql`. Es un cambio aditivo, pero así quedó acordado (m258).

## Review Focus

1. **Atomicidad en el Durable Object.** El SQLite del Durable Object confirma solo las escrituras síncronas al terminar la petición, *aunque el código Rust haya devuelto un error a mitad*. Cada «una transacción» de `Store` tiene que ir dentro de `ctx.storage.transactionSync`, y un `Err` de Rust tiene que lanzarse ahí dentro para que haya rollback. → Tasks 3 y 4.
2. **Enteros por números de JavaScript.** Los ids y los milisegundos viajan como `number` (f64). Hay que rechazar, no truncar, cualquier entero fuera de ±2⁵³. → Task 3.
3. **Vectores como BLOB.** Son 384 f32 en little-endian, por `ArrayBuffer`. Al volver deben salir idénticos byte a byte. → Tasks 3 y 4.
4. **FTS5 con `unicode61 remove_diacritics 2`.** Si el Durable Object no lo acepta, la búsqueda por texto cambia. Hay que comprobarlo en `wrangler dev`, no suponerlo. → Task 5.
5. **Nativo sin cambios.** La suite entera pasa igual, y `cargo build --no-default-features` (el build de Clio) también. → Task 1.

---

## Estructura de archivos

| Archivo | Responsabilidad |
|---|---|
| `Cargo.toml`, `src/lib.rs`, `src/engine.rs`, `src/error.rs` | Apagar por plataforma lo que no compila en WASM |
| `src/sqlhost/mod.rs` | `SqlHost`, `SqlValue` y `SqlHostStore` (el `Store` sobre `SqlHost`) |
| `src/sqlhost/tests.rs` | El motor sobre `SqlHost` con `rusqlite` en memoria |
| `cloud/engine/Cargo.toml`, `cloud/engine/src/lib.rs` | El Durable Object `Memory`, que envuelve el motor |
| `cloud/engine/wrangler.jsonc` | Durable Object con SQLite (`new_sqlite_classes`), sin cuenta |
| `cloud/engine/bench/seed.mjs`, `cloud/engine/bench/measure.mjs` | Memoria sintética y medición contra `wrangler dev` |
| `docs/superpowers/specs/2026-12-15-colmena-medida.md` | Los números y el veredicto |
| `.github/workflows/ci.yml` | `cargo check` del núcleo para WASM |

---

### Task 1: El núcleo compila para WASM

**Files:**
- Modify: `Cargo.toml`, `src/lib.rs`, `src/engine.rs` (`open`, línea 220; `export_to_file`, línea 995; el trabajo `Backup`, línea 1055), `src/error.rs` (`Sqlite`, línea 71), `src/clock.rs`

**Hoy no compila en WASM:**
- `rusqlite` (con SQLite en C);
- `platform`, que tiene un `compile_error!` fuera de Linux y macOS;
- `privacy` e `idle` (procesos e hilos);
- `SystemTime::now` e `Instant::now`, que en `wasm32-unknown-unknown` entran en pánico;
- los módulos públicos que viven de archivos: `agent`, `cloud`, `daemon`, `mcp`, `setup`, `sleep`, `temis` y `tools`.

- [ ] **Step 1:** Mover `rusqlite` a `[target.'cfg(not(target_family = "wasm"))'.dependencies]`.
- [ ] **Step 2:** En `src/lib.rs`, poner `#[cfg(not(target_family = "wasm"))]` en `sqlite`, `platform`, `privacy`, `idle` y en los módulos públicos de arriba, junto con sus reexportes.
- [ ] **Step 3:** En `src/engine.rs`, el mismo `cfg` en `Engine::open`, `export_to_file` y la rama `JobKind::Backup` (en WASM esa rama devuelve `Error::Unsupported`). En `src/error.rs`, el mismo `cfg` en la variante `Sqlite`. En `src/clock.rs`, el mismo `cfg` en `SystemClock`: en WASM el reloj lo pone quien construye el motor.
- [ ] **Step 4:** Comprobar:

```sh
rustup target add wasm32-unknown-unknown
cargo check --lib --no-default-features --target wasm32-unknown-unknown
cargo build --no-default-features          # el build de Clio
cargo test --all-features                  # la suite de siempre, sin cambios
```

Si el chequeo para WASM cae en un archivo que no está en la lista, se apaga con el mismo `cfg` y se anota en el commit. Nunca se cambia su comportamiento nativo.

- [ ] **Step 5:** Agregar `wasm32-unknown-unknown` a `targets` en `rust-toolchain.toml`, y el `cargo check` del Step 4 al job de Ubuntu en `.github/workflows/ci.yml`.
- [ ] **Step 6:** Commit `build: the engine core compiles for wasm32`.

### Task 2: `SqlHost` y el motor sobre él

**Files:**
- Create: `src/sqlhost/mod.rs`
- Modify: `src/lib.rs`, `src/engine.rs`

**Interfaces:**

```rust
pub enum SqlValue { Null, Int(i64), Real(f64), Text(String), Blob(Vec<u8>) }

/// Synchronous SQL over SQLite owned by someone else (a Durable Object, or rusqlite in tests).
pub trait SqlHost {
    /// Rows as columns in SELECT order.
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>>;
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64>;
    /// Runs `f` atomically: an `Err` from `f` rolls back everything `f` wrote.
    fn transaction(&self, f: &mut dyn FnMut() -> Result<()>) -> Result<()>;
    /// Rows read and written so far (the free plan counts both).
    fn rows(&self) -> (u64, u64);
}

impl Engine {
    /// The engine over `host`'s SQLite. Creates the schema if the database is empty.
    pub fn over_sql(host: Box<dyn SqlHost>, clock: Arc<dyn Clock>) -> Result<Self>;
}
```

- `SqlHostStore` implementa `Store`. El esquema es el de `src/sqlite/schema.rs`: hay que compartir esa constante, no copiarla. `src/sqlite/schema.rs` no depende de `rusqlite`, así que se puede sacar del `cfg`.
- **Alcance del prototipo:** solo se implementan los métodos de `Store` que tocan las tres llamadas a medir (Task 4). Los demás devuelven `Error::Unsupported("sqlhost: <método>")`, sin `panic`, con un comentario `shortcut: prototipo, la entrega 2 los completa`. El tamaño del WASM casi no cambia por eso: el motor entero ya se enlaza por la vtable de `Store`.
- `Engine::over_sql` arma el motor con `mode: ReadWrite` y sin el candado de archivo. El Durable Object ya es el único escritor.
- Commit `feat(engine): an engine over any synchronous SQL host`.

### Task 3: `SqlHost` con `rusqlite`, en las pruebas

**Files:**
- Create: `src/sqlhost/tests.rs`

- [ ] **Step 1:** Escribir `struct MemHost(rusqlite::Connection)` en memoria, que implementa `SqlHost`. Su `transaction` hace `BEGIN`/`COMMIT`, y `ROLLBACK` si `f` falla. Va solo en tests, así que no es una dependencia nueva.
- [ ] **Step 2:** Escribir los tests que fallan y luego pasan:
  - `a_memory_saved_over_sql_is_found_by_text_and_by_vector`: guardar con un vector, buscar por texto y por vector, y que salga la misma.
  - `a_failed_write_leaves_nothing`: una escritura que falla dentro de una transacción no deja ni la operación ni la proyección.
  - `vectors_come_back_byte_for_byte`: los vectores salen idénticos byte a byte.
  - `an_integer_beyond_2_pow_53_is_refused`: a nivel de la conversión `SqlValue` ↔ JSON que usará el Durable Object.
  - `context_over_sql_equals_context_over_sqlite`: la misma secuencia de llamadas contra `SqliteStore` y contra `SqlHostStore` da el mismo `context` y los mismos hits.
- [ ] **Step 3:** Commit `test(engine): the engine over SQL behaves like over the file`.

### Task 4: El Durable Object

**Files:**
- Create: `cloud/engine/Cargo.toml` (con un `[workspace]` vacío, para que no entre al del crate principal), `cloud/engine/src/lib.rs`, `cloud/engine/wrangler.jsonc`, `cloud/engine/.gitignore` (`target/`, `build/`, `node_modules/`)

- Dependencias: `worker` (workers-rs, la versión estable más reciente con al menos dos semanas, fijada exacta), `serde_json` y `clio-memory = { path = "../..", default-features = false }`.
- Durable Object `Memory`:
  - guarda el `Engine` en su estado entre peticiones;
  - lo arma la primera vez con un `DoHost` sobre `state.storage().sql()`;
  - usa un reloj que lee `Date.now()`, que en Workers queda fijo dentro de una petición, y eso basta;
  - usa un embedder `Preset`, que devuelve el vector que trae la llamada para ese texto exacto y falla con cualquier otro texto. Así el motor nunca calcula vectores en la nube.
- `DoHost::transaction` usa `transactionSync`. Un `Err` de Rust se convierte en excepción ahí dentro, para que haya rollback (Review Focus 1). `rows()` suma `rowsRead` y `rowsWritten` de cada cursor.
- Rutas (solo para medir):
  - `POST /call {tool, args, vector?}`, con `tool` entre `memory_save`, `memory_search` y `memory_context`. Llama a los mismos métodos del motor que llama hoy `src/tools.rs` para esas herramientas (`propose`, `recall`, `context`).
  - La respuesta es `{result, rows_read, rows_written}`.
- `wrangler.jsonc`: `name: "clio-memory-prototipo"`, `main: "build/worker/shim.mjs"`, `build.command: "worker-build --release"`, binding `MEMORY` y `migrations: [{tag: "v1", new_sqlite_classes: ["Memory"]}]`. Sin `account_id`.
- Comprobar:

```sh
cargo install worker-build --locked     # herramienta, no dependencia
cd cloud/engine && npx wrangler@4 deploy --dry-run --outdir build/dry
```

- Commit `feat(cloud): the engine in a Durable Object (prototype, not deployed)`.

### Task 5: Medir

**Files:**
- Create: `cloud/engine/bench/seed.mjs`, `cloud/engine/bench/measure.mjs`, `docs/superpowers/specs/2026-12-15-colmena-medida.md`

- [ ] **Step 1, el tamaño de la memoria real:** contar en la base del servidor, en solo lectura, las memorias activas y reemplazadas, y el largo de sus textos (media y p95). Solo esos números van al documento.
- [ ] **Step 2, `seed.mjs`:**
  - genera N memorias sintéticas (las activas de hoy redondeadas hacia arriba, y otra vez el doble) con largos de texto de esa distribución y vectores unitarios al azar de 384 dimensiones;
  - las guarda con `memory_save` contra `wrangler dev`;
  - reemplaza unas cuantas con un `memory_save` que las corrige, tantas como las reemplazadas de verdad.
- [ ] **Step 3, `measure.mjs`:** 200 llamadas de cada tipo (`memory_search` con vector, `memory_save` nueva, `memory_context`) contra `wrangler dev`. Reporta la latencia p50/p95/máx de cada petición y las filas leídas y escritas por llamada.
  - En local la latencia incluye todo, sin red de por medio, así que es una **cota superior de la CPU**: si cabe en 10 ms, la CPU también cabe.
  - El dato fino de CPU solo lo da Cloudflare de verdad, y queda para la entrega 2 (la métrica «CPU time» de Workers después del `update` de Iván).
- [ ] **Step 4, comparar con nativo:** las mismas llamadas por `MemHost` en nativo (un `#[test] #[ignore]` que imprime los tiempos), para saber cuánto cuesta WASM frente al motor de hoy.
- [ ] **Step 5, FTS:** que una búsqueda con tildes («canción» encuentra «cancion») dé lo mismo en `wrangler dev` que en nativo (Review Focus 4).
- [ ] **Step 6, el veredicto:** escribirlo en `2026-12-15-colmena-medida.md`.

| Medida | Meta (plan gratis) |
|---|---|
| Tamaño comprimido (`--dry-run`, «gzip») | < 3 MB |
| p95 de `memory_search`, `memory_save`, `memory_context` en `wrangler dev` | < 10 ms |
| Filas por día con 10 agentes × 300 llamadas | < 5 M leídas, < 100 000 escritas |

Si todo cabe, sigue la entrega 2. Si algo no cabe, el documento dice qué se pasa y por cuánto, y se vuelve al diseño antes de seguir. Las salidas posibles: quitar trabajo del motor en la nube, o el plan de 5 USD al mes.

- [ ] **Step 7:** Commit `docs(spec): the hive prototype, measured`.

### Task 6: Cierre

- [ ] `cargo fmt`, `cargo clippy --all-targets --all-features -- -D warnings` y `cargo test --all-features` en el crate principal; `cargo clippy --target wasm32-unknown-unknown` en `cloud/engine/`.
- [ ] Avisar a clio-cb del `Engine::over_sql` (aditivo; nada de lo que usa Clio cambia).
- [ ] PR en español con los números de la medida arriba. Sin versión ni etiqueta.
