//! Temis' Python Decider, ported to run on this machine (feature `granite`): questions parsing and
//! state rendering come from `temis/schema.py` and the request models of `temis/api.py`.
//!
//! [`LocalTemis`] answers `POST /decide` as the remote API does, from `decisor.int8.onnx` on the
//! ONNX Runtime Granite uses. The model is read on the first request and leaves memory after
//! [`TEMIS_IDLE`] without one; each question is its own run, batch 1, so an answer never depends on
//! the questions or threads beside it.

mod answer;
mod encode;
mod schema;
#[cfg(all(test, feature = "cli"))]
mod tests;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ort::session::Session;
use ort::value::Tensor;
use schema::{Question, context_text, parse_questions, render_state};
use serde_json::{Map, Value, json};

use crate::error::Error;
use crate::idle::IdleCache;
use crate::onnx::{env, looks_like_onnx, runtime_of};
use crate::setup::{TEMIS, TEMIS_LABEL, sha256_hex};
use answer::{format_answer, probabilities, temperature};
use encode::{Encoded, Encoder};

/// How long the model stays in memory after its last request.
pub const TEMIS_IDLE: Duration = Duration::from_secs(300);
const MODEL: &str = "decisor.int8.onnx";
/// `runtime.py`: the sequence grows to this when there is a context.
const CONTEXT_MAX_LEN: usize = 2048;

// Clio reads these errors as "no answer"; no person sees them, so they are in English.
fn judge(e: impl std::fmt::Display) -> Error {
    Error::Judge(e.to_string())
}

/// Temis' Decider on this machine.
pub struct LocalTemis {
    id: String,
    long_max_len: usize,
    temps: Value,
    encoder: Encoder,
    session: IdleCache<Session>,
}

impl LocalTemis {
    /// From `dir` (`config.json`, `tokenizer.json`, `decisor.int8.onnx`), idling with [`TEMIS_IDLE`].
    pub fn load(dir: &Path) -> crate::Result<LocalTemis> {
        Self::load_idle(dir, Some(TEMIS_IDLE))
    }

    /// Checks the files, reads the config and the tokenizer (each checked against its sha256 in
    /// `setup::TEMIS`, then parsed from the same bytes) and loads the runtime. The model is read,
    /// checked the same way and handed to ONNX Runtime on the first request, and again after it
    /// left memory, `idle` without one (`None`: never): what runs is always what was checked.
    pub fn load_idle(dir: &Path, idle: Option<Duration>) -> crate::Result<LocalTemis> {
        for f in ["config.json", "tokenizer.json", MODEL] {
            if !dir.join(f).is_file() {
                return Err(judge(format!("no {f} in {}", dir.display())));
            }
        }
        if !looks_like_onnx(&dir.join(MODEL)) {
            return Err(judge(format!(
                "{MODEL} in {} is not an ONNX model",
                dir.display()
            )));
        }
        let config: Value = serde_json::from_slice(&verified(dir, "config.json")?)
            .map_err(|e| judge(format!("config.json: {e}")))?;
        let text = |k: &str| {
            config[k]
                .as_str()
                .ok_or_else(|| judge(format!("config.json has no {k}")))
        };
        let id = format!("{}-{}", text("name")?.to_lowercase(), text("semver")?);
        let long_max_len = config["long_max_len"].as_u64().unwrap_or(1024) as usize;
        let temps = config
            .get("temperatures_accuracy")
            .or_else(|| config.get("temperatures"))
            .cloned()
            .unwrap_or(Value::Null);
        // A runtime that is missing is said now, before the slower tokenizer.
        env(&runtime_of(dir)).map_err(judge)?;
        let encoder = Encoder::from_bytes(&verified(dir, "tokenizer.json")?).map_err(judge)?;
        let dir = dir.to_path_buf();
        // The bytes are dropped once ONNX Runtime has made its session from them.
        let session = IdleCache::empty(idle, move || {
            let model = verified(&dir, MODEL)?;
            Session::builder(env(&runtime_of(&dir)).map_err(judge)?)
                .map_err(judge)?
                .with_intra_threads(4)
                .map_err(judge)?
                .commit_from_memory(&model)
                .map_err(judge)
        });
        Ok(LocalTemis {
            id,
            long_max_len,
            temps,
            encoder,
            session,
        })
    }

    /// `temis-0.2.0`: `name` lowercased, a dash and `semver`, from `config.json`.
    pub fn model_id(&self) -> &str {
        &self.id
    }

    /// `POST /decide`: the request's body in, the API's answer out.
    pub fn decide(&self, body: &Value) -> crate::Result<Value> {
        let r = request(body, &self.id).map_err(judge)?;
        let (encoded, logits) = self.logits(&r)?;
        let mut answers = Map::new();
        for (q, l) in r.questions.iter().zip(&logits) {
            let p = probabilities(l, temperature(&self.temps, q.kind, q.options.len()));
            answers.insert(q.qid.clone(), format_answer(q, &p));
        }
        let tokens: usize = encoded.iter().map(|e| e.ids.len()).sum();
        Ok(json!({"model": self.id, "answers": answers,
            "usage": {"input_tokens": tokens, "output_tokens": 0}}))
    }

    /// Each question's sequence and its options' logits, in the questions' order.
    pub(crate) fn logits(&self, r: &Request) -> crate::Result<(Vec<Encoded>, Vec<Vec<f32>>)> {
        crate::embed::panic_message(|| {
            let enc = &self.encoder;
            let state = enc.ids(&r.state_text).map_err(judge)?;
            let ctx = r.context.as_ref();
            let ctx = ctx
                .map(|t| enc.ids(&format!(" context: {t}")))
                .transpose()
                .map_err(judge)?;
            let max_len = if ctx.is_some() {
                CONTEXT_MAX_LEN
            } else {
                self.long_max_len
            };
            let encoded = r
                .questions
                .iter()
                .map(|q| enc.encode(q, &state, ctx.as_deref(), max_len))
                .collect::<Result<Vec<_>, _>>()
                .map_err(judge)?;
            let logits = self.session.with(|s| {
                encoded
                    .iter()
                    .map(|e| run(s, e))
                    .collect::<crate::Result<_>>()
            })??;
            Ok((encoded, logits))
        })
        .map_err(|m| judge(format!("Temis panicked: {m}")))?
    }
}

/// The bytes of `dir/name`, only when their sha256 is `setup::TEMIS`'s: a corrupt or swapped file
/// is refused.
fn verified(dir: &Path, name: &str) -> crate::Result<Vec<u8>> {
    let bytes = std::fs::read(dir.join(name)).map_err(|e| judge(format!("{name}: {e}")))?;
    let want = TEMIS
        .files
        .iter()
        .find(|f| f.local == name)
        .map(|f| f.sha256);
    if want != Some(sha256_hex(&bytes).as_str()) {
        return Err(judge(format!(
            "{name} in {} is not {TEMIS_LABEL}'s (its sha256 differs)",
            dir.display()
        )));
    }
    Ok(bytes)
}

/// One question, batch 1, no padding: its options' logits, all finite.
fn run(s: &mut Session, e: &Encoded) -> crate::Result<Vec<f32>> {
    let (t, k) = (e.ids.len(), e.opt_pos.len());
    let tensor = |len: usize, v: Vec<i64>| Tensor::from_array(([1, len], v)).map_err(judge);
    let out = s
        .run(ort::inputs![
            "input_ids" => tensor(t, e.ids.clone())?,
            "attention_mask" => tensor(t, vec![1; t])?,
            "opt_pos" => tensor(k, e.opt_pos.clone())?,
            "opt_mask" => tensor(k, vec![1; k])?,
        ])
        .map_err(judge)?;
    let (_, logits) = out["logits"].try_extract_tensor::<f32>().map_err(judge)?;
    let logits = logits
        .get(..k)
        .ok_or_else(|| judge("fewer logits than options"))?;
    if logits.iter().any(|x| !x.is_finite()) {
        return Err(judge("a logit is not finite"));
    }
    Ok(logits.to_vec())
}

/// The process' one `LocalTemis`, from the first folder that loads. A failure is not kept: the
/// next call tries again (the folder may be complete by then).
pub fn shared(dir: &Path) -> Result<Arc<LocalTemis>, String> {
    static SHARED: Mutex<Option<Arc<LocalTemis>>> = Mutex::new(None);
    share(&SHARED, dir)
}

fn share(slot: &Mutex<Option<Arc<LocalTemis>>>, dir: &Path) -> Result<Arc<LocalTemis>, String> {
    let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(t) = slot.as_ref() {
        return Ok(Arc::clone(t));
    }
    let t = Arc::new(LocalTemis::load(dir).map_err(|e| e.to_string())?);
    *slot = Some(Arc::clone(&t));
    Ok(t)
}

/// A checked request: what the Decider needs, as `api.decide` hands it over.
pub(crate) struct Request {
    pub(crate) questions: Vec<Question>,
    pub(crate) state_text: String,
    pub(crate) context: Option<String>,
}

/// `api.DecideRequest` (without the 20-question cap) plus the `api.decide` model check.
/// `model_id` is the loaded model's id (`temis-0.2.0`); `temis-latest` and `temis` are aliases.
pub(crate) fn request(body: &Value, model_id: &str) -> Result<Request, String> {
    let Some(body) = body.as_object() else {
        return Err("the request must be an object".into());
    };
    match body.get("model") {
        None => {}
        Some(Value::String(m)) if [model_id, "temis-latest", "temis"].contains(&m.as_str()) => {}
        Some(m) => {
            return Err(format!(
                "Model {m} is not available; use temis-latest or {model_id}."
            ));
        }
    }
    let state = match body.get("state") {
        Some(s @ (Value::String(_) | Value::Object(_) | Value::Array(_))) => s,
        _ => return Err("state must be text, an object or a list".into()),
    };
    Ok(Request {
        questions: parse_questions(body.get("questions").unwrap_or(&Value::Null))?,
        state_text: render_state(state),
        context: context_text(body.get("context").unwrap_or(&Value::Null))?,
    })
}
