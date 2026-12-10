//! Temis' Python Decider, ported to run on this machine (feature `granite`): questions parsing and
//! state rendering come from `temis/schema.py` and the request models of `temis/api.py`.
// Task 5 wires these in and removes this.
#![allow(dead_code)]

mod answer;
mod encode;
mod schema;
#[cfg(all(test, feature = "cli"))]
mod tests;

use schema::{Question, context_text, parse_questions, render_state};
use serde_json::Value;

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
