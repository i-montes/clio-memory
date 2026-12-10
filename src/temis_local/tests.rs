//! The Rust side against `tests/fixtures/temis_goldens.json`, made by Temis' own Python
//! (`bench/temis/goldens.py`).

use super::request;
use super::schema::render_state;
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
