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

pub struct Remote {
    cfg: Config,
    call: Box<Call>,
}

/// Who calls, as the hive signs it.
pub struct Caller<'a> {
    pub project: Option<&'a str>,
    pub actor: &'a str,
}

impl Remote {
    /// The real hive, through `curl`.
    pub fn new(cfg: Config) -> Self {
        Self::with_call(cfg, curl_call(PathBuf::from("curl"), MAX_TIME))
    }

    pub fn with_call(cfg: Config, call: Box<Call>) -> Self {
        Self { cfg, call }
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

    fn vectors(
        &self,
        who: &Caller,
        e: &dyn Embedder,
        waiting: &[(i64, &str)],
        twin: Option<&Value>,
    ) -> Result<Value, String> {
        let texts: Vec<&str> = waiting.iter().map(|(_, t)| *t).collect();
        let vectors = e.embed(&texts).map_err(|e| e.to_string())?;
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
        req
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        let (status, text) = (self.call)(&self.cfg, "POST", path, Some(&body.to_string()))
            .map_err(|_| OFFLINE.to_owned())?;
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
