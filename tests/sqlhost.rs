#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
//! The engine over a SQL host (what the hive's Durable Object gives it) behaves like over the file.

mod common;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use clio_memory::*;
use common::*;
use rusqlite::types::{Value, ValueRef};

/// A SQL host over rusqlite in memory, binding by position as a Durable Object does.
struct MemHost {
    conn: Mutex<rusqlite::Connection>,
    read: AtomicU64,
    written: AtomicU64,
    /// Fails the statement after this many more that contain `fail_on` (`usize::MAX`: never).
    fail_after: AtomicUsize,
    fail_on: &'static str,
}

impl MemHost {
    fn new() -> Self {
        Self::failing("", usize::MAX)
    }

    fn failing(on: &'static str, after: usize) -> Self {
        Self {
            conn: Mutex::new(rusqlite::Connection::open_in_memory().unwrap()),
            read: AtomicU64::new(0),
            written: AtomicU64::new(0),
            fail_after: AtomicUsize::new(after),
            fail_on: on,
        }
    }

    fn check(&self, sql: &str) -> Result<()> {
        if !self.fail_on.is_empty() && sql.contains(self.fail_on) {
            let left = self.fail_after.load(Ordering::SeqCst);
            if left == 0 {
                return Err(Error::SqlHost("injected failure".into()));
            }
            if left != usize::MAX {
                self.fail_after.store(left - 1, Ordering::SeqCst);
            }
        }
        Ok(())
    }

    fn bind(stmt: &mut rusqlite::Statement<'_>, params: &[SqlValue]) -> Result<()> {
        for (i, p) in params.iter().enumerate() {
            let v = match p {
                SqlValue::Null => Value::Null,
                SqlValue::Int(v) => Value::Integer(*v),
                SqlValue::Real(v) => Value::Real(*v),
                SqlValue::Text(v) => Value::Text(v.clone()),
                SqlValue::Blob(v) => Value::Blob(v.clone()),
            };
            stmt.raw_bind_parameter(i + 1, v).map_err(Error::from)?;
        }
        Ok(())
    }
}

impl SqlHost for MemHost {
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>> {
        self.check(sql)?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(sql)?;
        Self::bind(&mut stmt, params)?;
        let n = stmt.column_count();
        let mut rows = stmt.raw_query();
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(
                (0..n)
                    .map(|i| match r.get_ref(i).unwrap() {
                        ValueRef::Null => SqlValue::Null,
                        ValueRef::Integer(v) => SqlValue::Int(v),
                        ValueRef::Real(v) => SqlValue::Real(v),
                        ValueRef::Text(v) => SqlValue::Text(String::from_utf8_lossy(v).into()),
                        ValueRef::Blob(v) => SqlValue::Blob(v.to_vec()),
                    })
                    .collect(),
            );
        }
        self.read.fetch_add(out.len() as u64, Ordering::SeqCst);
        Ok(out)
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64> {
        self.check(sql)?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(sql)?;
        Self::bind(&mut stmt, params)?;
        let n = stmt.raw_execute()? as u64;
        self.written.fetch_add(n, Ordering::SeqCst);
        Ok(n)
    }

    fn batch(&self, sql: &str) -> Result<()> {
        Ok(self.conn.lock().unwrap().execute_batch(sql)?)
    }

    fn transaction(&self, f: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        self.batch("SAVEPOINT host")?;
        match f() {
            Ok(()) => self.batch("RELEASE host"),
            Err(e) => {
                self.batch("ROLLBACK TO host; RELEASE host")?;
                Err(e)
            }
        }
    }

    fn rows(&self) -> (u64, u64) {
        (
            self.read.load(Ordering::SeqCst),
            self.written.load(Ordering::SeqCst),
        )
    }
}

struct Over {
    engine: Engine,
    scope: ScopeId,
    person: ActorId,
}

fn over(host: MemHost, embedder: Option<Arc<dyn Embedder>>) -> Over {
    let mut engine = Engine::over_sql(Box::new(host), Arc::new(FixedClock::new(1000))).unwrap();
    if let Some(e) = embedder {
        engine = engine.with_embedder(e);
    }
    let scope = engine.create_scope("main", "es").unwrap();
    let person = engine
        .register_actor("ana", ActorKind::Person, Quota::default())
        .unwrap();
    engine
        .register_actor("bot", ActorKind::Agent, Quota::default())
        .unwrap();
    Over {
        engine,
        scope,
        person,
    }
}

const TEXTS: [&str; 6] = [
    "vive en Medellín desde hace años",
    "tiene un coche rojo en el garaje",
    "le gusta la canción de la mañana",
    "trabaja en una empresa de logística",
    "el perro se llama Toby",
    "usa la bicicleta para ir al trabajo",
];

fn embedder() -> Arc<dyn Embedder> {
    Arc::new(HashEmbedder::new("m", 256))
}

fn hits(e: &Engine, scope: ScopeId, q: &str) -> Vec<(MemoryId, String)> {
    e.recall(scope, q, &RecallOpts::default())
        .unwrap()
        .hits
        .into_iter()
        .map(|h| (h.memory.id, format!("{:?}/{:?}", h.text, h.vector)))
        .collect()
}

#[test]
fn a_memory_saved_over_sql_is_found_by_text_and_by_vector() {
    let o = over(MemHost::new(), Some(embedder()));
    let made = o.engine.propose(prop(o.scope, o.person, TEXTS[1])).unwrap();
    assert_eq!(o.engine.embed_pending(10).unwrap(), 1);
    let r = o
        .engine
        .recall(o.scope, "coche rojo", &RecallOpts::default())
        .unwrap();
    assert_eq!(r.hits[0].memory.id, made.memory);
    assert!(r.hits[0].text.is_some());
    assert!(r.hits[0].vector.is_some());
}

#[test]
fn accents_do_not_matter_to_the_text_search() {
    let o = over(MemHost::new(), None);
    let made = o.engine.propose(prop(o.scope, o.person, TEXTS[2])).unwrap();
    let r = o
        .engine
        .recall(o.scope, "cancion", &RecallOpts::default())
        .unwrap();
    assert_eq!(r.hits[0].memory.id, made.memory);
}

#[test]
fn a_failed_write_leaves_nothing() {
    // The text index is written last in an append: failing there must undo the operation too.
    let o = over(MemHost::failing("INSERT INTO memories_fts", 0), None);
    assert!(o.engine.propose(prop(o.scope, o.person, TEXTS[0])).is_err());
    assert_eq!(o.engine.last_op().unwrap(), 0);
    assert!(o.engine.list(o.scope, None, None).unwrap().is_empty());
}

#[test]
fn the_engine_over_sql_answers_like_over_the_file() {
    let file = fixture_with(embedder());
    let sql = over(MemHost::new(), Some(embedder()));
    for t in TEXTS {
        let a = file
            .engine
            .propose(prop(file.scope, file.person, t))
            .unwrap();
        let b = sql.engine.propose(prop(sql.scope, sql.person, t)).unwrap();
        assert_eq!(a.memory, b.memory);
    }
    file.engine.embed_pending(100).unwrap();
    sql.engine.embed_pending(100).unwrap();
    let pin = MemoryId(3);
    file.engine.pin(pin, file.person).unwrap();
    sql.engine.pin(pin, sql.person).unwrap();
    for q in ["trabajo", "auto rojo", "Toby", "canción"] {
        assert_eq!(
            hits(&file.engine, file.scope, q),
            hits(&sql.engine, sql.scope, q),
            "{q}"
        );
    }
    let ids = |rows: Vec<MemoryRow>| rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(
        ids(file.engine.recent(file.scope, 30).unwrap()),
        ids(sql.engine.recent(sql.scope, 30).unwrap())
    );
    assert_eq!(
        ids(file.engine.pinned(file.scope).unwrap()),
        ids(sql.engine.pinned(sql.scope).unwrap())
    );
    // what memory_context reads besides: the fixed blocks and what is due for review
    let fb = file
        .engine
        .create_block(file.scope, "reglas", 500, file.person)
        .unwrap();
    let sb = sql
        .engine
        .create_block(sql.scope, "reglas", 500, sql.person)
        .unwrap();
    let block = [MemoryId(2), MemoryId(5)];
    file.engine.block_set(fb, &block, file.person).unwrap();
    sql.engine.block_set(sb, &block, sql.person).unwrap();
    assert_eq!(
        ids(file.engine.block_current(fb).unwrap()),
        ids(sql.engine.block_current(sb).unwrap())
    );
    assert_eq!(
        ids(file.engine.review_due(file.scope).unwrap()),
        ids(sql.engine.review_due(sql.scope).unwrap())
    );
}

#[test]
fn a_vector_stored_after_a_search_is_seen_by_the_next() {
    let o = over(MemHost::new(), Some(embedder()));
    o.engine.propose(prop(o.scope, o.person, TEXTS[0])).unwrap();
    o.engine.embed_pending(10).unwrap();
    let vector_hits = |q: &str| {
        o.engine
            .recall(o.scope, q, &RecallOpts::default())
            .unwrap()
            .hits
            .into_iter()
            .filter(|h| h.vector.is_some())
            .map(|h| h.memory.id)
            .collect::<Vec<_>>()
    };
    let _ = vector_hits(TEXTS[4]); // loads the copy of the vectors
    let later = o.engine.propose(prop(o.scope, o.person, TEXTS[4])).unwrap();
    o.engine.embed_pending(10).unwrap();
    assert!(vector_hits(TEXTS[4]).contains(&later.memory));
}

/// The measured search of the hive prototype, natively (cloud/engine/bench/measure.mjs does it in
/// a Durable Object): how much of its time is the engine and how much is WASM and the host.
#[test]
#[ignore = "a measurement: cargo test --release --test sqlhost native_search_time -- --ignored --nocapture"]
fn native_search_time() {
    let words: Vec<String> = (0..60)
        .map(|i| format!("comun{i}"))
        .chain((0..3000).map(|i| format!("raro{i}x")))
        .collect();
    let mut seed = 42u64;
    let mut rand = move |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 33) as usize % n
    };
    let mut text = |len: usize| {
        let mut s = String::new();
        while s.len() < len {
            let w = if rand(10) < 3 {
                60 + rand(3000)
            } else {
                rand(60)
            };
            s.push_str(&words[w]);
            s.push(' ');
        }
        s
    };
    let embedder: Arc<dyn Embedder> = Arc::new(HashEmbedder::new("m", 384));
    for (name, engine) in [
        ("file", fixture_with(embedder.clone()).engine),
        (
            "sqlhost",
            over(MemHost::new(), Some(embedder.clone())).engine,
        ),
    ] {
        let scopes: Vec<ScopeId> = (0..3)
            .map(|i| engine.create_scope(&format!("s{i}"), "es").unwrap())
            .collect();
        let agent = engine
            .register_actor(
                "a",
                ActorKind::Agent,
                Quota {
                    max: u32::MAX,
                    window_secs: 3600,
                },
            )
            .unwrap();
        let mut queries = Vec::new();
        for _ in 0..400 {
            let t = text(800);
            queries.push(t.split(' ').skip(10).take(4).collect::<Vec<_>>().join(" "));
            engine.propose(prop(scopes[0], agent, &t)).unwrap();
        }
        engine.embed_pending(1000).unwrap();
        let mut ms: Vec<f64> = queries
            .iter()
            .take(200)
            .map(|q| {
                let t = std::time::Instant::now();
                engine
                    .recall_many(&scopes, q, &RecallOpts::default())
                    .unwrap();
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        ms.sort_by(f64::total_cmp);
        println!(
            "{name}: search p50 {:.2} ms, p95 {:.2} ms",
            ms[100], ms[190]
        );
    }
}

/// The tools' answers over the file and over a SQL host, for the same calls. In the hive the
/// machine that calls adds the vector notes, so they are left out of the file's answers.
fn same_script(project: Option<&str>) {
    let dir = tempfile::tempdir().unwrap();
    let mut file = tools::Session::new(
        dir.path().join("data"),
        project.map(str::to_owned),
        "mcp:claude-code".into(),
    );
    // In the hive the memory is always set up; the file is too once anyone wrote.
    drop(
        agent::Memory::open_write(
            &dir.path().join("data"),
            &agent::EmbedModel::none(),
            project,
            "mcp:claude-code",
        )
        .unwrap(),
    );
    let engine = Engine::over_sql(Box::new(MemHost::new()), Arc::new(SystemClock)).unwrap();
    let memory = agent::Memory::over_engine(engine, project, "mcp:claude-code").unwrap();
    let mut hive = tools::Session::over(
        memory,
        project.map(str::to_owned),
        "mcp:claude-code".into(),
        Arc::new(SystemClock),
    );
    let calls: Vec<(&str, serde_json::Value)> = vec![
        ("memory_context", serde_json::json!({})),
        ("memory_search", serde_json::json!({"query": "postgres"})),
        (
            "memory_save",
            serde_json::json!({"text": "Elegimos Postgres 16 para pedidos porque ya lo operamos", "title": "Postgres 16 para pedidos", "category": "decision", "kind": "semantic"}),
        ),
        (
            "memory_save",
            serde_json::json!({"text": "Los tests de integración necesitan Docker encendido", "category": "config", "kind": "procedural"}),
        ),
        (
            "memory_save",
            serde_json::json!({"text": "El servidor de pruebas está en Medellín", "category": "discovery", "kind": "semantic"}),
        ),
        (
            "memory_save",
            serde_json::json!({"text": "Medellín aloja el servidor de pruebas, en un rack propio", "category": "discovery", "kind": "semantic"}),
        ),
        (
            "memory_save",
            serde_json::json!({"text": "la clave es ghp_0123456789abcdefghijklmnopqrstuvwxyzAB", "kind": "semantic"}),
        ),
        (
            "memory_save",
            serde_json::json!({"text": "", "kind": "semantic"}),
        ),
        (
            "memory_search",
            serde_json::json!({"query": "postgres pedidos"}),
        ),
        (
            "memory_search",
            serde_json::json!({"query": "servidor Medellín", "limit": 1}),
        ),
        ("memory_get", serde_json::json!({"id": 1})),
        ("memory_get", serde_json::json!({"id": 999})),
        (
            "memory_timeline",
            serde_json::json!({"id": 2, "before": 1, "after": 1}),
        ),
        (
            "memory_update",
            serde_json::json!({"id": 1, "text": "Elegimos Postgres 16 para pedidos: ya lo operamos y tiene particiones"}),
        ),
        (
            "memory_update",
            serde_json::json!({"id": 1, "text": "otra vez la vieja"}),
        ),
        ("memory_pin", serde_json::json!({"id": 2})),
        (
            "memory_consolidate",
            serde_json::json!({"ids": "3, 4", "text": "El servidor de pruebas está en Medellín, en un rack propio"}),
        ),
        (
            "memory_consolidate",
            serde_json::json!({"ids": "3", "text": "x"}),
        ),
        ("memory_forget", serde_json::json!({"id": 2})),
        ("memory_revert", serde_json::json!({"change": 9})),
        ("memory_revert", serde_json::json!({"change": 999})),
        ("memory_get", serde_json::json!({"id": 2})),
        (
            "memory_session_summary",
            serde_json::json!({"goal": "probar la colmena", "accomplished": "el guion corre igual"}),
        ),
        ("memory_context", serde_json::json!({})),
        ("memory_current_project", serde_json::json!({})),
        ("memory_nope", serde_json::json!({})),
    ];
    let note =
        " · sin modelo de vectores: la búsqueda es solo por texto (`clio-memory setup model`)";
    // Which calls must work: two equal refusals («no existe o no se puede leer» hides why) would
    // pass the comparison and test nothing.
    let refused = [6, 7, 11, 14, 17, 20, 25];
    for (i, (name, args)) in calls.iter().enumerate() {
        let a = file.call(name, args).map(|t| t.replace(note, ""));
        let b = hive.call(name, args);
        assert_eq!(a, b, "call {i}: {name} {args}");
        assert_eq!(
            b.is_err(),
            refused.contains(&i),
            "call {i}: {name} {args}: {b:?}"
        );
    }
}

#[test]
fn the_tools_answer_over_sql_as_over_the_file() {
    same_script(None);
}

#[test]
fn the_tools_answer_over_sql_as_over_the_file_in_a_project() {
    same_script(Some("pedidos"));
}
