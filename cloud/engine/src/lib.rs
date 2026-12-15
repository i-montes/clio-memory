//! The clio-memory engine inside a Durable Object: the hive prototype
//! (docs/superpowers/plans/2026-12-15-colmena-1-prototipo.md). It answers the three calls that are
//! measured, `memory_save`, `memory_search` and `memory_context`, over the Durable Object's own
//! SQLite. The device sends the vector with the call: no model runs here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use clio_memory::{
    ActorId, ActorKind, Clock, Embedder, Engine, Error, MemoryRow, MemoryType, Origin, Proposal,
    Quota, RecallOpts, Result, ScopeId, SearchOpts, SqlHost, SqlValue,
};
use js_sys::{Array, Uint8Array};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/js/host.js")]
extern "C" {
    #[wasm_bindgen(catch)]
    fn exec(storage: &JsValue, sql: &str, params: Array) -> std::result::Result<Array, JsValue>;
    #[wasm_bindgen(catch, js_name = txSync)]
    fn tx_sync(storage: &JsValue, f: &mut dyn FnMut() -> bool) -> std::result::Result<(), JsValue>;
}

// The Durable Object's storage. wasm32 is single-threaded and a Durable Object serves one request
// at a time, so one slot per instance is enough, and the host itself stays Send + Sync.
thread_local! {
    static STORAGE: RefCell<Option<JsValue>> = const { RefCell::new(None) };
    static READ: Cell<u64> = const { Cell::new(0) };
    static WRITTEN: Cell<u64> = const { Cell::new(0) };
    static STATEMENTS: Cell<u64> = const { Cell::new(0) };
}

/// JavaScript numbers hold integers exactly only up to 2^53.
const MAX_SAFE: i64 = (1 << 53) - 1;

fn js_param(v: &SqlValue) -> Result<JsValue> {
    Ok(match v {
        SqlValue::Null => JsValue::NULL,
        SqlValue::Int(i) if i.abs() <= MAX_SAFE => JsValue::from_f64(*i as f64),
        SqlValue::Int(i) => {
            return Err(Error::SqlHost(format!(
                "{i} does not fit in a JavaScript number"
            )));
        }
        SqlValue::Real(f) => JsValue::from_f64(*f),
        SqlValue::Text(s) => JsValue::from_str(s),
        SqlValue::Blob(b) => Uint8Array::from(b.as_slice()).buffer().into(),
    })
}

fn sql_value(v: JsValue) -> Result<SqlValue> {
    if v.is_null() || v.is_undefined() {
        return Ok(SqlValue::Null);
    }
    if let Some(f) = v.as_f64() {
        // SQLite hands an INTEGER as a whole number; a REAL that happens to be whole reads back
        // as an integer too, which the store accepts where it wants a REAL.
        return Ok(if f.fract() == 0.0 && f.abs() <= MAX_SAFE as f64 {
            SqlValue::Int(f as i64)
        } else {
            SqlValue::Real(f)
        });
    }
    if let Some(s) = v.as_string() {
        return Ok(SqlValue::Text(s));
    }
    if v.is_instance_of::<js_sys::ArrayBuffer>() {
        return Ok(SqlValue::Blob(Uint8Array::new(&v).to_vec()));
    }
    Err(Error::SqlHost(format!(
        "unexpected value from SQLite: {v:?}"
    )))
}

fn js_err(e: JsValue) -> Error {
    Error::SqlHost(
        e.as_string()
            .or_else(|| js_sys::Error::from(e).message().as_string())
            .unwrap_or_else(|| "the Durable Object's SQLite failed".into()),
    )
}

/// The Durable Object's SQLite, through `js/host.js`.
struct DoHost;

impl DoHost {
    fn run(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>> {
        let args = Array::new();
        for p in params {
            args.push(&js_param(p)?);
        }
        let out = STORAGE.with(|s| {
            let s = s.borrow();
            let storage = s
                .as_ref()
                .ok_or_else(|| Error::SqlHost("no storage".into()))?;
            exec(storage, sql, args).map_err(js_err)
        })?;
        STATEMENTS.with(|n| n.set(n.get() + 1));
        let count = |i| out.get(i).as_f64().unwrap_or(0.0) as u64;
        READ.with(|r| r.set(r.get() + count(1)));
        WRITTEN.with(|w| w.set(w.get() + count(2)));
        Array::from(&out.get(0))
            .iter()
            .map(|row| Array::from(&row).iter().map(sql_value).collect())
            .collect()
    }
}

impl SqlHost for DoHost {
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>> {
        self.run(sql, params)
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64> {
        let before = WRITTEN.with(Cell::get);
        self.run(sql, params)?;
        Ok(WRITTEN.with(Cell::get) - before)
    }

    fn batch(&self, sql: &str) -> Result<()> {
        self.run(sql, &[]).map(|_| ())
    }

    fn transaction(&self, f: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        let mut failed = None;
        let ran = STORAGE.with(|s| {
            let s = s.borrow();
            let storage = s
                .as_ref()
                .ok_or_else(|| Error::SqlHost("no storage".into()))?;
            tx_sync(storage, &mut || match f() {
                Ok(()) => true,
                Err(e) => {
                    failed = Some(e);
                    false
                }
            })
            .map_err(js_err)
        });
        match failed {
            Some(e) => Err(e),
            None => ran,
        }
    }

    fn rows(&self) -> (u64, u64) {
        (READ.with(Cell::get), WRITTEN.with(Cell::get))
    }
}

/// `Date.now()`, which in a Worker stands still during a request: enough for the engine.
struct JsClock;

impl Clock for JsClock {
    fn now(&self) -> i64 {
        (js_sys::Date::now() / 1000.0) as i64
    }
}

/// Hands the engine the vector the device computed for this exact text; any other text fails.
struct Preset(Mutex<HashMap<String, Vec<f32>>>);

impl Embedder for Preset {
    fn model_id(&self) -> &str {
        clio_memory::GRANITE_Q8_ID
    }
    fn dim(&self) -> usize {
        384
    }
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let known = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        texts
            .iter()
            .map(|t| {
                known
                    .get(*t)
                    .cloned()
                    .ok_or_else(|| Error::Embedding("no vector came with this text".into()))
            })
            .collect()
    }
}

#[wasm_bindgen]
pub struct Hive {
    engine: Engine,
    vectors: Arc<Preset>,
    /// Project, personal, lessons: where an agent reads.
    scopes: [ScopeId; 3],
    agent: ActorId,
}

fn fail(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

fn names(rows: &[MemoryRow]) -> Vec<i64> {
    rows.iter().map(|r| r.id.0).collect()
}

#[wasm_bindgen]
impl Hive {
    #[wasm_bindgen(constructor)]
    pub fn new(storage: JsValue) -> std::result::Result<Hive, JsError> {
        STORAGE.with(|s| *s.borrow_mut() = Some(storage));
        let vectors = Arc::new(Preset(Mutex::new(HashMap::new())));
        let engine = Engine::over_sql(Box::new(DoHost), Arc::new(JsClock))
            .map_err(fail)?
            .with_embedder(vectors.clone());
        let found = engine.scopes().map_err(fail)?;
        let (scopes, agent) = if found.len() >= 3 {
            let actors = engine.actors().map_err(fail)?;
            let agent = actors
                .iter()
                .find(|a| a.kind == ActorKind::Agent)
                .ok_or_else(|| fail("no agent"))?
                .id;
            ([found[0].id, found[1].id, found[2].id], agent)
        } else {
            let mut ids = [ScopeId(0); 3];
            for (i, name) in ["proyecto", "personal", "lecciones"].iter().enumerate() {
                ids[i] = engine.create_scope(name, "es").map_err(fail)?;
            }
            let person = engine
                .register_actor("persona", ActorKind::Person, Quota::default())
                .map_err(fail)?;
            for block in ["identidad", "reglas", "preferencias"] {
                engine
                    .create_block(ids[1], block, 800, person)
                    .map_err(fail)?;
            }
            let agent = engine
                .register_actor(
                    "agente",
                    ActorKind::Agent,
                    Quota {
                        max: u32::MAX,
                        window_secs: 3600,
                    },
                )
                .map_err(fail)?;
            (ids, agent)
        };
        Ok(Hive {
            engine,
            vectors,
            scopes,
            agent,
        })
    }

    /// `{tool, args, vector?}` → `{result, rows_read, rows_written}`.
    pub fn call(&self, request: &str) -> std::result::Result<String, JsError> {
        let req: Value = serde_json::from_str(request).map_err(fail)?;
        let (read, written) = DoHost.rows();
        let statements = STATEMENTS.with(Cell::get);
        let text = |k: &str| req["args"][k].as_str().unwrap_or_default().to_owned();
        if let Some(v) = req["vector"].as_array() {
            let key = if req["tool"] == "memory_save" {
                text("content")
            } else {
                text("query")
            };
            let v = v
                .iter()
                .filter_map(Value::as_f64)
                .map(|f| f as f32)
                .collect();
            let mut known = self
                .vectors
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            known.clear();
            known.insert(key, v);
        }
        let result = match req["tool"].as_str() {
            Some("memory_save") => self.save(&text("content"), &text("title"), &text("topic"))?,
            Some("memory_search") => self.search(&text("query"))?,
            Some("memory_context") => self.context()?,
            other => return Err(fail(format!("unknown tool {other:?}"))),
        };
        let (r, w) = DoHost.rows();
        Ok(json!({
            "result": result,
            "rows_read": r - read,
            "rows_written": w - written,
            "statements": STATEMENTS.with(Cell::get) - statements,
        })
        .to_string())
    }

    fn save(&self, content: &str, title: &str, topic: &str) -> std::result::Result<Value, JsError> {
        let out = self
            .engine
            .propose(Proposal {
                scope: self.scopes[0],
                actor: self.agent,
                kind: MemoryType::Semantic,
                content: content.into(),
                topic_key: (!topic.is_empty()).then(|| topic.to_owned()),
                origin: Origin::Agent,
                session: Some("bench".into()),
                episode: None,
                source: None,
                valid_from: None,
                valid_to: None,
                title: (!title.is_empty()).then(|| title.to_owned()),
                category: None,
            })
            .map_err(fail)?;
        // The memory is already saved: a missing vector leaves it to text search, as on a device
        // without a model, instead of failing a write that happened.
        // Only the newest: the memory just saved, whose vector came with the call. Older ones
        // without a vector would fail the batch (their device sent none).
        // shortcut: prototype; delivery 2 gives the engine a way to take a given memory's vector.
        let embedded = match self.engine.embed_pending(1) {
            Ok(n) => json!(n),
            Err(e) => json!(e.to_string()),
        };
        Ok(
            json!({"memory": out.memory.0, "state": format!("{:?}", out.state), "embedded": embedded}),
        )
    }

    fn search(&self, query: &str) -> std::result::Result<Value, JsError> {
        let opts = RecallOpts {
            search: SearchOpts {
                limit: 10,
                ..SearchOpts::default()
            },
            ..RecallOpts::default()
        };
        let r = self
            .engine
            .recall_many(&self.scopes, query, &opts)
            .map_err(fail)?;
        Ok(json!({
            "hits": r.hits.iter().map(|h| h.memory.id.0).collect::<Vec<_>>(),
            "vector": r.hits.iter().filter(|h| h.vector.is_some()).count(),
        }))
    }

    /// What `memory_context` reads (`agent::memory::context`): blocks, recent, pinned, due.
    fn context(&self) -> std::result::Result<Value, JsError> {
        let e = &self.engine;
        let recent = e.recent(self.scopes[0], 30).map_err(fail)?;
        let mut blocks = Vec::new();
        for b in e.blocks(self.scopes[1]).map_err(fail)? {
            blocks.extend(names(&e.block_current(b.id).map_err(fail)?));
        }
        let mut pinned = Vec::new();
        let mut due = Vec::new();
        for s in self.scopes {
            pinned.extend(names(&e.pinned(s).map_err(fail)?));
            due.extend(names(&e.review_due(s).map_err(fail)?));
        }
        Ok(json!({"blocks": blocks, "recent": names(&recent), "pinned": pinned, "due": due}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_integer_beyond_2_pow_53_is_refused_not_rounded() {
        assert!(js_param(&SqlValue::Int(MAX_SAFE + 1)).is_err());
        assert!(js_param(&SqlValue::Int(-(MAX_SAFE + 1))).is_err());
    }
}
