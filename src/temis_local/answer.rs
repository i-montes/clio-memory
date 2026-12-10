//! Calibration and the answer's shape: `temis/calibration.py` (`pick_temperature`, `softmax`),
//! `runtime.make_answer` and `api.format_answer`.

use super::schema::{Kind, Question};
use serde_json::{Map, Value, json};

/// `pick_temperature`: an object maps `n` to its entry, else `*`, else 1.0; a number is itself.
pub(crate) fn temperature(temps: &Value, kind: Kind, n: usize) -> f32 {
    match temps.get(kind.as_str()) {
        Some(Value::Object(m)) => m
            .get(&n.to_string())
            .or_else(|| m.get("*"))
            .and_then(Value::as_f64)
            .unwrap_or(1.0) as f32,
        Some(Value::Number(x)) => x.as_f64().unwrap_or(1.0) as f32,
        _ => 1.0,
    }
}

/// Softmax of `logits / t`, all in f32 like Python's.
// shortcut: numpy sums pairwise and has its own `exp`, so a last bit may differ; it matters only on
// an exact rounding boundary, and the goldens would show it.
pub(crate) fn probabilities(logits: &[f32], t: f32) -> Vec<f32> {
    let z: Vec<f32> = logits.iter().map(|l| l / t).collect();
    let max = z.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let e: Vec<f32> = z.iter().map(|x| (x - max).exp()).collect();
    let sum: f32 = e.iter().sum();
    e.iter().map(|x| x / sum).collect()
}

/// Python's `round(x, 2)`: Rust formats the exact binary value and breaks ties to even, as Python does.
pub(crate) fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

/// `make_answer` then `format_answer`, with `p` widened to f64.
pub(crate) fn format_answer(q: &Question, p: &[f32]) -> Value {
    let p: Vec<f64> = p.iter().map(|&x| f64::from(x)).collect();
    let mut j = 0;
    for (i, x) in p.iter().enumerate() {
        if *x > p[j] {
            j = i;
        }
    }
    let probs: Map<String, Value> = q
        .options
        .iter()
        .zip(&p)
        .map(|(o, x)| (o.clone(), json!(round2(*x))))
        .collect();
    match q.kind {
        Kind::Noul => {
            let yes = q
                .options
                .iter()
                .position(|o| o == "true")
                .map_or(0.0, |i| p[i]);
            json!({"type": "noul", "noul": round2(yes)})
        }
        Kind::Choice => json!({"type": "choice", "choice": q.options[j],
            "confidence": round2(p[j]), "probabilities": probs}),
        Kind::Score => {
            let expected = q.options.iter().zip(&p).fold(0.0, |s, (o, x)| {
                s + o.parse::<i64>().unwrap_or(0) as f64 * x
            });
            let legend: Map<String, Value> = q
                .options
                .iter()
                .zip(&q.descriptions)
                .map(|(o, d)| (o.clone(), json!(d)))
                .collect();
            json!({"type": "score", "score": round2(expected), "confidence": round2(p[j]),
                "legend": legend, "probabilities": probs})
        }
    }
}
