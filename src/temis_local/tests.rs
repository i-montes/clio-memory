//! The Rust side against `tests/fixtures/temis_goldens.json`, made by Temis' own Python
//! (`bench/temis/goldens.py`).

use super::answer::{format_answer, probabilities, round2, temperature};
use super::encode::Encoder;
use super::request;
use super::schema::{Kind, render_state};
use serde_json::Value;

fn fixture() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/temis_goldens.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json")
}

#[test]
fn rendering_matches_python() {
    let f = fixture();
    let mut n = 0;
    for c in f["cases"].as_array().unwrap() {
        let Some(want) = c.get("state_text") else {
            continue;
        };
        assert_eq!(
            Value::String(render_state(&c["body"]["state"])),
            *want,
            "{}",
            c["name"]
        );
        n += 1;
    }
    assert!(n >= 40, "only {n} cases with a state text");
}

#[test]
fn refusals_match_python() {
    let f = fixture();
    let model = f["model"].as_str().unwrap();
    let (mut refused, mut answered, mut contexts) = (0, 0, 0);
    for c in f["cases"].as_array().unwrap() {
        let r = request(&c["body"], model);
        if c.get("error").is_some() {
            if c["name"] == "cut_markers" {
                // the request is valid; the encoder's positions are there for the encoder's test
                assert!(r.is_ok());
                let q = &c["questions"][0];
                let last = q["opt_pos"].as_array().unwrap().last().unwrap().as_u64();
                assert!(last >= Some(q["ids"].as_array().unwrap().len() as u64));
            } else {
                assert!(r.is_err(), "{}", c["name"]);
                refused += 1;
            }
        } else if c.get("response").is_some() {
            let r = r.unwrap_or_else(|e| panic!("{}: {e}", c["name"]));
            assert_eq!(
                Value::String(r.state_text),
                c["state_text"],
                "{}",
                c["name"]
            );
            assert_eq!(r.questions.len(), c["questions"].as_array().unwrap().len());
            if let Some(want) = c.get("context_text") {
                let got = r.context.map_or(Value::Null, Value::String);
                assert_eq!(got, *want, "{}", c["name"]);
                contexts += 1;
            }
            answered += 1;
        }
    }
    assert_eq!((refused, answered, contexts), (7, 36, 4));
}

#[test]
fn the_model_names_and_the_state_type_are_checked() {
    let body = |m: &str| {
        serde_json::json!({"model": m, "state": "x",
        "questions": {"q": {"type": "noul", "instructions": "x"}}})
    };
    for ok in ["temis-0.2.0", "temis-latest", "temis"] {
        assert!(request(&body(ok), "temis-0.2.0").is_ok(), "{ok}");
    }
    assert!(request(&body("temis-0.1.0"), "temis-0.2.0").is_err());
    let mut b = body("temis");
    b.as_object_mut().unwrap().remove("model");
    assert!(request(&b, "temis-0.2.0").is_ok());
    b["state"] = Value::Null;
    assert!(request(&b, "temis-0.2.0").is_err());
    b["state"] = "x".into();
    b["context"] = serde_json::json!([1]);
    assert!(request(&b, "temis-0.2.0").is_err());
}

#[test]
fn rounding_is_pythons() {
    for (x, want) in [
        (0.125, 0.12),
        (0.375, 0.38),
        (2.675, 2.67),
        (0.8951, 0.9),
        (0.005, 0.01),
    ] {
        assert_eq!(round2(x), want, "{x}");
    }
}

#[test]
fn temperatures_as_temis() {
    let t = serde_json::json!({"choice": 0.8});
    assert_eq!(temperature(&t, Kind::Choice, 3), 0.8);
    assert_eq!(temperature(&t, Kind::Score, 3), 1.0);
    let t = serde_json::json!({"choice": {"3": 0.9, "*": 0.8}});
    assert_eq!(temperature(&t, Kind::Choice, 3), 0.9);
    assert_eq!(temperature(&t, Kind::Choice, 5), 0.8);
}

#[test]
fn answers_match_python_from_its_logits() {
    let f = fixture();
    let temps = &f["config"]["temperatures_accuracy"];
    let model = f["model"].as_str().unwrap();
    let mut n = 0;
    for c in f["cases"].as_array().unwrap() {
        let Some(resp) = c.get("response") else {
            continue;
        };
        let r = request(&c["body"], model).unwrap();
        for (q, g) in r.questions.iter().zip(c["questions"].as_array().unwrap()) {
            let f32s = |v: &Value| -> Vec<f32> {
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap() as f32)
                    .collect()
            };
            let (logits, want) = (f32s(&g["logits"]), f32s(&g["probs"]));
            let p = probabilities(&logits, temperature(temps, q.kind, q.options.len()));
            for (a, b) in p.iter().zip(&want) {
                assert!((a - b).abs() < 1e-6, "{} {}", c["name"], q.qid);
            }
            assert_eq!(
                format_answer(q, &p),
                resp["answers"][&q.qid],
                "{} {}",
                c["name"],
                q.qid
            );
            n += 1;
        }
    }
    assert_eq!(n, 112);
}

/// The encoder over `$CLIO_MEMORY_TEMIS_DIR/tokenizer.json`, or `None` (and "skipped") without it.
fn encoder() -> Option<Encoder> {
    let dir = std::env::var_os("CLIO_MEMORY_TEMIS_DIR").map(std::path::PathBuf::from);
    let Some(path) = dir
        .map(|d| d.join("tokenizer.json"))
        .filter(|p| p.is_file())
    else {
        eprintln!("skipped: CLIO_MEMORY_TEMIS_DIR has no tokenizer.json");
        return None;
    };
    Some(Encoder::from_file(&path).expect("tokenizer"))
}

#[test]
fn ids_match_python() {
    let Some(enc) = encoder() else { return };
    let as_i64s = |v: &Value| -> Vec<i64> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap())
            .collect()
    };
    let f = fixture();
    let model = f["model"].as_str().unwrap();
    let long = f["config"]["long_max_len"].as_u64().unwrap() as usize;
    let mut n = 0;
    for c in f["cases"].as_array().unwrap() {
        if c.get("response").is_none() {
            continue;
        }
        let r = request(&c["body"], model).unwrap();
        let state = enc.ids(&r.state_text).unwrap();
        let ctx = r
            .context
            .as_ref()
            .map(|t| enc.ids(&format!(" context: {t}")).unwrap());
        let max_len = if ctx.is_some() { 2048 } else { long };
        for (q, g) in r.questions.iter().zip(c["questions"].as_array().unwrap()) {
            let e = enc.encode(q, &state, ctx.as_deref(), max_len).unwrap();
            assert_eq!(e.ids, as_i64s(&g["ids"]), "{} {}", c["name"], q.qid);
            assert_eq!(e.opt_pos, as_i64s(&g["opt_pos"]), "{} {}", c["name"], q.qid);
            n += 1;
        }
    }
    assert_eq!(n, 112);
}

#[test]
fn markers_that_would_be_cut_are_refused() {
    let Some(enc) = encoder() else { return };
    let f = fixture();
    let c = f["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "cut_markers")
        .unwrap();
    let r = request(&c["body"], f["model"].as_str().unwrap()).unwrap();
    let state = enc.ids(&r.state_text).unwrap();
    let max_len = f["config"]["long_max_len"].as_u64().unwrap() as usize;
    assert!(enc.encode(&r.questions[0], &state, None, max_len).is_err());
}

#[test]
fn special_ids_are_mrberts() {
    let Some(enc) = encoder() else { return };
    assert_eq!(
        (enc.bos, enc.eos, enc.opt, enc.ctx, enc.prefix_space),
        (0, 2, 4, 5, true)
    );
}
