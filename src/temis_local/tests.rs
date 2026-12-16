//! The Rust side against `tests/fixtures/temis_goldens.json`, made by Temis' own Python
//! (`bench/temis/goldens.py`).

use super::answer::{format_answer, probabilities, round2, temperature};
use super::encode::Encoder;
use super::schema::{Kind, render_state};
use super::{LocalTemis, TEMIS_IDLE, request, share, shared};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    Some(Encoder::from_bytes(&std::fs::read(&path).expect("tokenizer.json")).expect("tokenizer"))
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

fn load_err(dir: &Path) -> String {
    match LocalTemis::load(dir) {
        Ok(_) => panic!("{} loaded", dir.display()),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_cut_model_file_is_refused_at_load() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<LocalTemis>();
    assert_eq!(TEMIS_IDLE, Duration::from_secs(300));
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("config.json"), "{}").unwrap();
    std::fs::write(d.path().join("tokenizer.json"), "\"x\"").unwrap();
    assert!(load_err(d.path()).contains("decisor.int8.onnx"));
    std::fs::write(d.path().join("decisor.int8.onnx"), [8u8; 10]).unwrap();
    let why = load_err(d.path());
    assert!(why.contains("decisor.int8.onnx"), "{why}");
}

#[test]
fn shared_refuses_a_bad_folder_each_time() {
    let d = tempfile::tempdir().unwrap();
    let slot = Mutex::new(None);
    let first = share(&slot, d.path()).err().unwrap();
    let second = share(&slot, d.path()).err().unwrap();
    assert_eq!(first, second);
    assert!(slot.lock().unwrap().is_none(), "a failure is not kept");
}

/// `$CLIO_MEMORY_TEMIS_DIR` when it holds the three files, or `None` (and "skipped").
fn model_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("CLIO_MEMORY_TEMIS_DIR").map(PathBuf::from);
    let dir = dir.filter(|d| {
        ["config.json", "tokenizer.json", "decisor.int8.onnx"]
            .iter()
            .all(|f| d.join(f).is_file())
    });
    if dir.is_none() {
        eprintln!("skipped: CLIO_MEMORY_TEMIS_DIR does not hold the model");
    }
    dir
}

// A file that is not the one `setup` verified (corrupt, swapped) is refused at load: one byte of
// `config.json` is enough. Unix only: Windows lets few users make symlinks.
#[cfg(unix)]
#[test]
fn a_changed_file_is_refused_at_load() {
    let Some(m) = model_dir() else { return };
    let d = tempfile::tempdir().unwrap();
    for f in ["tokenizer.json", "decisor.int8.onnx"] {
        std::os::unix::fs::symlink(m.join(f), d.path().join(f)).unwrap();
    }
    let mut config = std::fs::read(m.join("config.json")).unwrap();
    std::fs::write(d.path().join("config.json"), &config).unwrap();
    LocalTemis::load(d.path()).expect("the verified files load");
    config[0] ^= 1;
    std::fs::write(d.path().join("config.json"), &config).unwrap();
    let why = load_err(d.path());
    assert!(why.starts_with("judge failed: config.json"), "{why}");
    assert!(why.contains("sha256"), "{why}");
}

// The model is checked each time it is read, the first request's and after it left memory: one
// swapped in between is refused at the next request, never run. Unix only, like the one above.
#[cfg(unix)]
#[test]
fn a_model_changed_after_load_is_refused_when_read() {
    let Some(m) = model_dir() else { return };
    let d = tempfile::tempdir().unwrap();
    for f in ["config.json", "tokenizer.json", "decisor.int8.onnx"] {
        std::os::unix::fs::symlink(m.join(f), d.path().join(f)).unwrap();
    }
    let f = fixture();
    let c = &f["cases"][0];
    let t = LocalTemis::load_idle(d.path(), Some(Duration::from_millis(50))).unwrap();
    assert_eq!(t.decide(&c["body"]).unwrap(), c["response"]);
    std::thread::sleep(Duration::from_millis(400));
    assert!(!t.session.loaded(), "the session left memory");
    let mut model = std::fs::read(m.join("decisor.int8.onnx")).unwrap();
    *model.last_mut().unwrap() ^= 1;
    let swapped = d.path().join("decisor.int8.onnx");
    std::fs::remove_file(&swapped).unwrap();
    std::fs::write(&swapped, model).unwrap();
    let why = t.decide(&c["body"]).unwrap_err().to_string();
    assert!(why.starts_with("judge failed: decisor.int8.onnx"), "{why}");
    assert!(why.contains("sha256"), "{why}");
}

#[test]
fn decide_matches_python() {
    let Some(m) = model_dir() else { return };
    let t = LocalTemis::load_idle(&m, None).unwrap();
    let f = fixture();
    assert_eq!(t.model_id(), f["model"]);
    let (mut worst, mut answered, mut refused) = (0f32, 0, 0);
    for c in f["cases"].as_array().unwrap() {
        let name = &c["name"];
        let Some(resp) = c.get("response") else {
            assert!(t.decide(&c["body"]).is_err(), "{name}");
            refused += 1;
            continue;
        };
        let r = request(&c["body"], t.model_id()).unwrap();
        let (_, logits) = t.logits(&r).unwrap();
        for (got, g) in logits.iter().zip(c["questions"].as_array().unwrap()) {
            let want = g["logits"].as_array().unwrap();
            assert_eq!(got.len(), want.len(), "{name}");
            for (a, b) in got.iter().zip(want) {
                let d = (a - b.as_f64().unwrap() as f32).abs();
                worst = worst.max(d);
                assert!(d < 1e-4, "{name}: {a} against {b}");
            }
        }
        assert_eq!(t.decide(&c["body"]).unwrap(), *resp, "{name}");
        answered += 1;
    }
    eprintln!("logits: max abs diff {worst:e} over {answered} answered cases");
    assert_eq!((answered, refused), (36, 8));
}

#[test]
fn two_threads_get_what_each_gets_alone() {
    let Some(m) = model_dir() else { return };
    let f = fixture();
    let cases: Vec<&Value> = f["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c.get("response").is_some())
        .take(2)
        .collect();
    std::thread::scope(|s| {
        for c in &cases {
            let m = &m;
            s.spawn(move || {
                let t = shared(m).unwrap();
                assert_eq!(t.decide(&c["body"]).unwrap(), c["response"]);
            });
        }
    });
    assert!(Arc::ptr_eq(&shared(&m).unwrap(), &shared(&m).unwrap()));
}

#[test]
fn the_session_leaves_after_its_idle_time() {
    let Some(m) = model_dir() else { return };
    let f = fixture();
    let c = &f["cases"][0];
    let t = LocalTemis::load_idle(&m, Some(Duration::from_millis(50))).unwrap();
    assert_eq!(t.decide(&c["body"]).unwrap(), c["response"]);
    std::thread::sleep(Duration::from_millis(400));
    assert!(!t.session.loaded(), "the session left memory");
    assert_eq!(t.decide(&c["body"]).unwrap(), c["response"]);
}
