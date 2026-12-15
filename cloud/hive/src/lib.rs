//! The clio-memory hive: the engine and its tools inside a Durable Object, over its own SQLite
//! (docs/superpowers/plans/2026-12-15-colmena-2.md). Each machine calls a tool as it would on the
//! file and gets the same answer; it computes the vectors (no model runs here) and sends them.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use clio_memory::{
    Clock, Embedder, Engine, Error, MemoryId, Result, SqlCache, SqlHost, SqlValue, Vectors, agent,
    tools,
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

/// The model every machine of the hive computes vectors with.
const MODEL: &str = clio_memory::GRANITE_Q8_ID;
const DIM: usize = 384;

/// The model of the machine that called, which runs here only as the vector it sent: the query's
/// for a search, none otherwise. With it, the engine also knows which stored vectors to compare.
struct Preset(Option<Vec<f32>>);

impl Embedder for Preset {
    fn model_id(&self) -> &str {
        MODEL
    }
    fn dim(&self) -> usize {
        DIM
    }
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        match (&self.0, texts) {
            (Some(v), [_]) => Ok(vec![v.clone()]),
            _ => Err(Error::Embedding(
                "the machine sent no vector for this".into(),
            )),
        }
    }
}

fn fail(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

fn floats(v: &Value) -> Option<Vec<f32>> {
    v.as_array()?
        .iter()
        .map(|x| x.as_f64().map(|f| f as f32))
        .collect()
}

/// Who calls and from where, as the machine says (anyone with the token may say it, as with the
/// file; the rules are the engine's).
struct Caller {
    project: Option<String>,
    actor: String,
    /// The machine has the hive's model: its vectors count, and so do the notes that need one.
    model: bool,
    /// The machine that calls, as it names itself; every operation it makes keeps it.
    device: Option<String>,
}

impl Caller {
    fn of(req: &Value) -> std::result::Result<Self, JsError> {
        let actor = req["actor"]
            .as_str()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| fail("actor is required"))?;
        let model = match req["model"].as_str() {
            None => false,
            Some(m) if m == MODEL => true,
            Some(m) => return Err(fail(format!("this hive keeps vectors of {MODEL}, not {m}"))),
        };
        Ok(Self {
            project: req["project"].as_str().map(str::to_owned),
            actor: actor.to_owned(),
            model,
            device: req["device"]
                .as_str()
                .map(|d| {
                    agent::memory::clean_text(d)
                        .chars()
                        .take(40)
                        .collect::<String>()
                })
                .filter(|d| !d.is_empty()),
        })
    }

    /// The tools over a fresh engine on the Durable Object's SQLite.
    fn session(
        &self,
        cache: &SqlCache,
        vector: Option<Vec<f32>>,
    ) -> std::result::Result<tools::Session, JsError> {
        let clock: Arc<dyn Clock> = Arc::new(JsClock);
        let mut engine =
            Engine::over_sql_for(Box::new(DoHost), clock.clone(), cache, self.device.clone())
                .map_err(fail)?;
        if self.model {
            engine = engine.with_embedder(Arc::new(Preset(vector)));
        }
        let memory = agent::Memory::over_engine(engine, self.project.as_deref(), &self.actor)
            .map_err(fail)?;
        Ok(tools::Session::over(
            memory,
            self.project.clone(),
            self.actor.clone(),
            clock,
        ))
    }
}

/// What the machine should compute next: memories with no vector, at most 8.
fn waiting(session: &tools::Session, caller: &Caller) -> Value {
    let list = caller
        .model
        .then(|| session.memory())
        .flatten()
        .and_then(|m| m.engine().waiting_for_vectors(MODEL, 8).ok())
        .unwrap_or_default();
    Value::from(
        list.into_iter()
            .map(|(id, text)| json!([id.0, text]))
            .collect::<Vec<_>>(),
    )
}

/// What one request cost the Durable Object's SQLite (the free plan counts rows a day).
struct Cost {
    read: u64,
    written: u64,
    statements: u64,
}

impl Cost {
    fn start() -> Self {
        let (read, written) = DoHost.rows();
        Self {
            read,
            written,
            statements: STATEMENTS.with(Cell::get),
        }
    }

    fn add_to(&self, out: &mut Value) {
        let (read, written) = DoHost.rows();
        out["rows_read"] = json!(read - self.read);
        out["rows_written"] = json!(written - self.written);
        out["statements"] = json!(STATEMENTS.with(Cell::get) - self.statements);
    }
}

fn seq(session: &tools::Session) -> i64 {
    session
        .memory()
        .and_then(|m| m.engine().last_op().ok())
        .unwrap_or(0)
}

/// Operations handed to the copy in D1 at a time: the rest goes in the next round.
const MAX_COPY: usize = 500;

/// The engine of one memory, inside its Durable Object.
#[wasm_bindgen]
pub struct Hive {
    /// What the engines decode, kept between requests (the Durable Object is the only writer).
    cache: SqlCache,
}

#[wasm_bindgen]
impl Hive {
    #[wasm_bindgen(constructor)]
    pub fn new(storage: JsValue) -> std::result::Result<Hive, JsError> {
        STORAGE.with(|s| *s.borrow_mut() = Some(storage));
        let cache = SqlCache::default();
        // The schema, the first time.
        Engine::over_sql_cached(Box::new(DoHost), Arc::new(JsClock), &cache).map_err(fail)?;
        Ok(Hive { cache })
    }

    /// `POST /v1/call`: `{tool, args, actor, project?, device?, model?, vector?}` →
    /// `{answer | error, embed, twin?, seq}`. `vector` is the query's, for a search.
    pub fn call(&self, request: &str) -> std::result::Result<String, JsError> {
        let cost = Cost::start();
        let req: Value = serde_json::from_str(request).map_err(fail)?;
        let caller = Caller::of(&req)?;
        let tool = req["tool"]
            .as_str()
            .ok_or_else(|| fail("tool is required"))?;
        let vector = match &req["vector"] {
            Value::Null => None,
            v => Some(floats(v).ok_or_else(|| fail("vector must be numbers"))?),
        };
        let mut session = caller.session(&self.cache, vector)?;
        let before = seq(&session);
        let mut out = match session.call(tool, &req["args"]) {
            Ok(answer) => json!({ "answer": answer }),
            Err(error) => json!({ "error": error }),
        };
        let after = seq(&session);
        // Only a write can leave a memory waiting for its vector (looking costs a scan).
        out["embed"] = if after == before {
            json!([])
        } else {
            waiting(&session, &caller)
        };
        if caller.model
            && let Some(id) = session.twin_due()
        {
            out["twin"] = json!(id.0);
        }
        out["seq"] = json!(after);
        // what the copy in D1 lacks now: a new operation, or a pin (pins are not in the log)
        out["copy"] =
            json!(after != before || (tool == "memory_pin" && out.get("answer").is_some()));
        cost.add_to(&mut out);
        Ok(out.to_string())
    }

    /// `POST /v1/vectors`: `{model, vectors: [[id, [f32…]]…], actor, project?, twin?}` →
    /// `{stored, note, embed, seq}`. `note` names a near twin of memory `twin` once its vector
    /// is in, as a save on the file would have said.
    pub fn vectors(&self, request: &str) -> std::result::Result<String, JsError> {
        let cost = Cost::start();
        let req: Value = serde_json::from_str(request).map_err(fail)?;
        let caller = Caller::of(&req)?;
        if !caller.model {
            return Err(fail(format!("vectors must be of {MODEL}")));
        }
        let given = req["vectors"]
            .as_array()
            .ok_or_else(|| fail("vectors is required"))?
            .iter()
            .map(|pair| {
                let id = pair[0].as_i64().filter(|i| *i > 0)?;
                Some((MemoryId(id), floats(&pair[1])?))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| fail("each vector is [memory id, [numbers]]"))?;
        let session = caller.session(&self.cache, None)?;
        let memory = session.memory().ok_or_else(|| fail("no memory"))?;
        let given = Vectors::given(MODEL, DIM, given).map_err(fail)?;
        let stored = memory.engine().store_vectors(given).map_err(fail)?;
        let note = req["twin"]
            .as_i64()
            .map(|id| session.twin_note(MemoryId(id)))
            .unwrap_or_default();
        let mut out = json!({
            "stored": stored,
            "note": note,
            "embed": waiting(&session, &caller),
            "seq": seq(&session),
        });
        cost.add_to(&mut out);
        Ok(out.to_string())
    }

    /// What the readable copy in D1 lacks: the operations after `after_op` (at most
    /// `MAX_COPY`, oldest first, each the export's record plus the `device` that made it) and the
    /// small tables whole, by D1's table name. `{last_op, ops, tables}`; `last_op` is the last of
    /// `ops`, or `after_op`.
    pub fn changes(&self, after_op: f64) -> std::result::Result<String, JsError> {
        let after = after_op as i64;
        let engine = Engine::over_sql_cached(Box::new(DoHost), Arc::new(JsClock), &self.cache)
            .map_err(fail)?;
        let devices: std::collections::HashMap<i64, Value> = DoHost
            .query(
                "SELECT id, device FROM operations WHERE id > ?1 AND device IS NOT NULL",
                &[SqlValue::Int(after)],
            )
            .map_err(fail)?
            .into_iter()
            .filter_map(|r| match (r.first(), r.get(1)) {
                (Some(SqlValue::Int(id)), Some(SqlValue::Text(d))) => Some((*id, json!(d))),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        engine
            .export_since(after, i64::MAX, &mut out)
            .map_err(fail)?;
        let (mut ops, mut tables) = (Vec::new(), serde_json::Map::new());
        let mut last = after;
        for line in String::from_utf8_lossy(&out).lines() {
            let mut record: Value = serde_json::from_str(line).map_err(fail)?;
            let table = match record["type"].as_str().unwrap_or_default() {
                "operation" => {
                    if ops.len() == MAX_COPY {
                        continue;
                    }
                    let id = record["id"].as_i64().unwrap_or_default();
                    if let Some(d) = devices.get(&id) {
                        record["device"] = d.clone();
                    }
                    last = id;
                    ops.push(record.to_string());
                    continue;
                }
                "scope" => "scopes",
                "actor" => "actors",
                "block" => "blocks",
                "block_memory" => "block_memories",
                "feedback" => "feedback",
                "pin" => "pins",
                "review" => "reviews",
                "relation" => "relations",
                _ => continue, // the header, and the uses D1 does not keep
            };
            if let Value::Array(rows) = tables
                .entry(table)
                .or_insert_with(|| Value::Array(Vec::new()))
            {
                rows.push(json!(line));
            }
        }
        // every table D1 keeps, empty ones too: a table emptied here is emptied there
        for t in [
            "scopes",
            "actors",
            "blocks",
            "block_memories",
            "feedback",
            "pins",
            "reviews",
            "relations",
        ] {
            tables.entry(t).or_insert_with(|| json!([]));
        }
        let more = engine.last_op().map_err(fail)? > last;
        Ok(json!({ "last_op": last, "ops": ops, "tables": tables, "more": more }).to_string())
    }

    /// `POST /v1/import`: `{piece, last, text}`, a machine's whole export in pieces (each under
    /// the 1 MB a request may carry, numbered from 0). The last one restores them all into the
    /// empty hive, ids and all, in one transaction: the first machine to join brings its memory,
    /// and the copy in D1 goes on from where that machine's left it. `{pieces}`, then
    /// `{operations, seq}`; a hive that holds anything refuses.
    pub fn import(&self, request: &str) -> std::result::Result<String, JsError> {
        let req: Value = serde_json::from_str(request).map_err(fail)?;
        let piece = req["piece"]
            .as_i64()
            .filter(|p| *p >= 0)
            .ok_or_else(|| fail("piece is required"))?;
        let text = req["text"]
            .as_str()
            .ok_or_else(|| fail("text is required"))?;
        DoHost
            .batch("CREATE TABLE IF NOT EXISTS import_pieces(piece INTEGER PRIMARY KEY, text TEXT NOT NULL)")
            .map_err(fail)?;
        if piece == 0 {
            DoHost
                .execute("DELETE FROM import_pieces", &[])
                .map_err(fail)?;
        }
        DoHost
            .execute(
                "INSERT OR REPLACE INTO import_pieces(piece, text) VALUES (?1, ?2)",
                &[SqlValue::Int(piece), SqlValue::Text(text.to_owned())],
            )
            .map_err(fail)?;
        if req["last"].as_bool() != Some(true) {
            return Ok(json!({ "pieces": piece + 1 }).to_string());
        }
        let mut whole = String::new();
        for row in DoHost
            .query("SELECT text FROM import_pieces ORDER BY piece", &[])
            .map_err(fail)?
        {
            if let Some(SqlValue::Text(t)) = row.into_iter().next() {
                whole.push_str(&t);
            }
        }
        DoHost
            .execute("DELETE FROM import_pieces", &[])
            .map_err(fail)?;
        let engine = Engine::over_sql_cached(Box::new(DoHost), Arc::new(JsClock), &self.cache)
            .map_err(fail)?;
        let summary = engine.import(&mut whole.as_bytes()).map_err(fail)?;
        Ok(json!({
            "operations": summary.operations,
            "seq": engine.last_op().map_err(fail)?,
        })
        .to_string())
    }

    /// `GET /v1/state`: the protocol, where the log is, and the hive's model.
    pub fn state(&self) -> std::result::Result<String, JsError> {
        let engine = Engine::over_sql_cached(Box::new(DoHost), Arc::new(JsClock), &self.cache)
            .map_err(fail)?;
        Ok(json!({
            "protocol": 2,
            "seq": engine.last_op().map_err(fail)?,
            "model": MODEL,
        })
        .to_string())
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
