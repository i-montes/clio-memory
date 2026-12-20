//! The tools over the hive (delivery 2): every call goes to `POST /v1/call`, and the vectors of
//! what it wrote are computed on this machine and sent with `POST /v1/vectors`. The cloud never
//! runs a model.

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::Config;
use super::http::{Call, curl_call};
use crate::Embedder;

/// How long a call waits for the hive (delivery 3 answers from the local copy instead).
const MAX_TIME: u32 = 3;
pub const OFFLINE: &str = "sin conexión con la colmena";
/// Rounds of vectors sent after one call (8 memories each): the rest waits for the next write.
const MAX_ROUNDS: usize = 4;
/// Joining waits longer than a tool call: a whole export, or every vector, goes up.
const JOIN_TIME: u32 = 60;
/// An export goes to `/v1/import` in pieces of at most this much text (the hive takes 1 MB a
/// request, and JSON escaping grows it).
const IMPORT_PIECE: usize = 400 * 1024;

pub struct Remote {
    cfg: Config,
    call: Box<Call>,
    /// The hive's last operation, as its last answer said (0 before one).
    seq: std::sync::atomic::AtomicI64,
}

/// Who calls, as the hive signs it.
pub struct Caller<'a> {
    pub project: Option<&'a str>,
    pub actor: &'a str,
    /// The caller's channel: what it saves says so (schema 3).
    pub channel: Option<&'a str>,
}

impl Remote {
    /// The real hive, through `curl`.
    /// The config this hive was made from.
    pub fn cfg(&self) -> &Config {
        &self.cfg
    }

    pub fn new(cfg: Config) -> Self {
        Self::with_call(cfg, curl_call(PathBuf::from("curl"), MAX_TIME))
    }

    /// The real hive, for joining: each request may take `JOIN_TIME`.
    pub fn joining(cfg: Config, curl: PathBuf) -> Self {
        Self::with_call(cfg, curl_call(curl, JOIN_TIME))
    }

    pub fn with_call(cfg: Config, call: Box<Call>) -> Self {
        Self {
            cfg,
            call,
            seq: std::sync::atomic::AtomicI64::new(0),
        }
    }

    /// `GET /v1/state`: `{protocol, seq, model}`.
    pub fn state(&self) -> Result<Value, String> {
        self.send("GET", "/v1/state", None)
    }

    /// A whole export into the empty hive (`POST /v1/import`), in pieces cut at line ends: how
    /// many operations it restored. A hive that holds anything refuses.
    pub fn import(&self, export: &str) -> Result<u64, String> {
        let mut pieces = vec![String::new()];
        for line in export.split_inclusive('\n') {
            if let Some(last) = pieces.last_mut()
                && !last.is_empty()
                && last.len() + line.len() > IMPORT_PIECE
            {
                pieces.push(String::new());
            }
            if let Some(last) = pieces.last_mut() {
                last.push_str(line);
            }
        }
        let mut out = Value::Null;
        for (i, text) in pieces.iter().enumerate() {
            out = self.post(
                "/v1/import",
                &json!({ "piece": i, "text": text, "last": i + 1 == pieces.len() }),
            )?;
        }
        out["operations"]
            .as_u64()
            .ok_or_else(|| "la colmena contestó algo que no se entiende".to_owned())
    }

    /// The vector of every memory the hive lacks one for, computed here 8 at a time: how many
    /// went up. Stops when a round stores none (what is left waits for the next write).
    pub fn fill_vectors(&self, who: &Caller, e: &dyn Embedder) -> Result<usize, String> {
        let mut out = self.vectors(who, e, &[], None)?;
        let mut sent = 0;
        loop {
            let waiting: Vec<(i64, &str)> = out["embed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| Some((p.get(0)?.as_i64()?, p.get(1)?.as_str()?)))
                .collect();
            if waiting.is_empty() {
                return Ok(sent);
            }
            let next = self.vectors(who, e, &waiting, None)?;
            let stored = next["stored"].as_u64().unwrap_or(0);
            if stored == 0 {
                return Ok(sent);
            }
            sent += usize::try_from(stored).unwrap_or(usize::MAX);
            out = next;
        }
    }

    /// `tool` with its checked `args`: the hive's answer, or its refusal. `embedder` is this
    /// machine's model when it is the hive's: then `query` (the search as the hive runs it) goes
    /// with its vector, and the memories the call left without one get theirs.
    pub fn call(
        &self,
        who: &Caller,
        embedder: Option<&dyn Embedder>,
        tool: &str,
        args: &Map<String, Value>,
        query: Option<&str>,
    ) -> Result<String, String> {
        let mut req = self.signed(who, embedder);
        req["tool"] = json!(tool);
        req["args"] = json!(args);
        if let (Some(e), Some(q)) = (embedder, query) {
            let vector = e.embed(&[q]).map_err(|e| e.to_string())?;
            req["vector"] = json!(vector.first());
        }
        let mut out = self.post("/v1/call", &req)?;
        self.saw(&out);
        if let Some(why) = out.get("error").and_then(Value::as_str) {
            return Err(why.to_owned());
        }
        let mut answer = out["answer"]
            .as_str()
            .ok_or("la colmena contestó algo que no se entiende")?
            .to_owned();
        let Some(e) = embedder else {
            return Ok(answer);
        };
        let mut twin = out.get("twin").cloned().filter(|t| !t.is_null());
        for _ in 0..MAX_ROUNDS {
            let waiting: Vec<(i64, &str)> = out["embed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| Some((p.get(0)?.as_i64()?, p.get(1)?.as_str()?)))
                .collect();
            if waiting.is_empty() {
                break;
            }
            // A failure here does not undo the call: what is left waits for the next write.
            match self.vectors(who, e, &waiting, twin.as_ref()) {
                Ok(next) => {
                    if let Some(note) = next["note"].as_str().filter(|n| !n.is_empty()) {
                        answer.push_str(note);
                        twin = None;
                    }
                    out = next;
                }
                Err(why) => {
                    eprintln!("clio-memory: vectores para la colmena: {why}");
                    break;
                }
            }
        }
        Ok(answer)
    }

    /// A write made without a connection (`pending::Pending`), now going up: the hive runs it at
    /// its moment, over the memories as this machine saw them, and only once.
    pub fn call_pending(
        &self,
        who: &Caller,
        p: &super::pending::Pending,
    ) -> Result<String, String> {
        let mut req = self.signed(who, None);
        req["tool"] = json!(p.tool);
        req["args"] = json!(p.args);
        let hashes: Map<String, Value> = p
            .hashes
            .iter()
            .map(|(id, h)| (id.to_string(), json!(h)))
            .collect();
        req["pending"] = json!({"id": p.key(), "at": p.at, "hashes": hashes});
        let out = self.post("/v1/call", &req)?;
        self.saw(&out);
        if let Some(why) = out.get("error").and_then(Value::as_str) {
            return Err(why.to_owned());
        }
        out["answer"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "la colmena contestó algo que no se entiende".to_owned())
    }

    /// The hive's last operation, as its last answer to a call said (0 before one).
    pub fn seq(&self) -> i64 {
        self.seq.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn saw(&self, out: &Value) {
        if let Some(s) = out["seq"].as_i64() {
            self.seq.fetch_max(s, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn vectors(
        &self,
        who: &Caller,
        e: &dyn Embedder,
        waiting: &[(i64, &str)],
        twin: Option<&Value>,
    ) -> Result<Value, String> {
        let texts: Vec<&str> = waiting.iter().map(|(_, t)| *t).collect();
        let vectors = if texts.is_empty() {
            Vec::new()
        } else {
            e.embed(&texts).map_err(|e| e.to_string())?
        };
        let mut req = self.signed(who, Some(e));
        req["vectors"] = json!(
            waiting
                .iter()
                .zip(vectors)
                .map(|((id, _), v)| json!([id, v]))
                .collect::<Vec<_>>()
        );
        if let Some(t) = twin {
            req["twin"] = t.clone();
        }
        self.post("/v1/vectors", &req)
    }

    fn signed(&self, who: &Caller, embedder: Option<&dyn Embedder>) -> Value {
        let mut req = json!({
            "actor": who.actor,
            "project": who.project,
            "device": self.cfg.device,
        });
        if let Some(e) = embedder {
            req["model"] = json!(e.model_id());
        }
        if let Some(c) = who.channel {
            req["channel"] = json!(c);
        }
        req
    }

    /// `GET path`: the hive's JSON answer.
    pub fn get(&self, path: &str) -> Result<Value, String> {
        self.send("GET", path, None)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.send("POST", path, Some(&body.to_string()))
    }

    fn send(&self, method: &str, path: &str, body: Option<&str>) -> Result<Value, String> {
        let (status, text) =
            (self.call)(&self.cfg, method, path, body).map_err(|_| OFFLINE.to_owned())?;
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        match status {
            200 => Ok(v),
            400 => Err(v["error"]
                .as_str()
                .unwrap_or("la colmena rechazó la llamada")
                .to_owned()),
            401 => Err(
                "la colmena no aceptó la clave de este equipo (`clio-memory setup cloud`)".into(),
            ),
            426 => Err("la colmena es de una versión más nueva: actualiza clio-memory".into()),
            s => Err(format!("la colmena contestó {s}")),
        }
    }
}
