//! Questions and state, as `temis/schema.py` and the request models of `temis/api.py` read them.
//! Messages are in English, like the Python ones they mirror.

use serde_json::{Map, Value};

const MAX_STATE_CHARS: usize = 40_000;
const MAX_CONTEXT_CHARS: usize = 8_000;
const MAX_INSTRUCTIONS: usize = 2_000;
const MAX_OPTIONS: usize = 12;
const NOUL_DEFAULT: [&str; 2] = ["No, the statement is false.", "Yes, the statement is true."];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Choice,
    Score,
    Noul,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Choice => "choice",
            Kind::Score => "score",
            Kind::Noul => "noul",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Question {
    pub(crate) qid: String,
    pub(crate) kind: Kind,
    pub(crate) instructions: String,
    pub(crate) options: Vec<String>,
    pub(crate) descriptions: Vec<String>,
}

/// Python's `str.strip()`: `char::is_whitespace` plus the four separators Python's `isspace` adds.
pub(crate) fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
}

fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Python's `repr(float)`: shortest digits, positional for 1e-4 <= |x| < 1e16, else `1e+16`.
pub(crate) fn py_float(x: f64) -> String {
    if !x.is_finite() {
        return if x.is_nan() {
            "nan"
        } else if x < 0.0 {
            "-inf"
        } else {
            "inf"
        }
        .into();
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    let sci = format!("{:e}", x.abs());
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let p = exp.parse::<i32>().unwrap_or(0) + 1;
    let n = digits.len() as i32;
    if -4 < p && p <= 16 {
        return if p <= 0 {
            format!("{sign}0.{}{digits}", "0".repeat((-p) as usize))
        } else if p >= n {
            format!("{sign}{digits}{}.0", "0".repeat((p - n) as usize))
        } else {
            format!("{sign}{}.{}", &digits[..p as usize], &digits[p as usize..])
        };
    }
    let frac = if n > 1 {
        format!(".{}", &digits[1..])
    } else {
        String::new()
    };
    let e = p - 1;
    format!(
        "{sign}{}{frac}e{}{:02}",
        &digits[..1],
        if e < 0 { '-' } else { '+' },
        e.abs()
    )
}

fn py_repr_str(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if c < ' ' || ('\x7f'..='\u{a0}').contains(&c) => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

fn py_number(n: &serde_json::Number) -> String {
    // shortcut: serde_json reads the JSON literal `-0` as the float -0.0, same as `-0.0`, so it prints
    // `-0.0` where Python prints `0` (an int). Upgrade if a caller ever sends a bare `-0`.
    if n.is_i64() || n.is_u64() {
        n.to_string()
    } else {
        py_float(n.as_f64().unwrap_or(f64::NAN))
    }
}

/// Python's `repr` of a value (what `str` gives to a list or dict).
fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => py_repr_str(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => {
            let items: Vec<String> = o
                .iter()
                .map(|(k, x)| format!("{}: {}", py_repr_str(k), py_repr(x)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        _ => py_str(v),
    }
}

/// Python's `str` of a value.
fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => py_number(n),
        Value::String(s) => s.clone(),
        _ => py_repr(v),
    }
}

fn walk(prefix: &str, v: &Value, lines: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix} · {k}")
                };
                walk(&path, x, lines);
            }
        }
        Value::Array(a) if !a.is_empty() && a.iter().all(Value::is_object) => {
            for (i, x) in a.iter().enumerate() {
                walk(&format!("{prefix} [{}]", i + 1), x, lines);
            }
        }
        Value::Array(a) => {
            let items: Vec<String> = a.iter().map(py_str).collect();
            lines.push(format!(
                "{}: {}",
                prefix.replace('_', " "),
                items.join("; ")
            ));
        }
        _ => lines.push(format!("{}: {}", prefix.replace('_', " "), py_str(v))),
    }
}

/// `schema.render_state`: JSON states become `key: value` lines; strings pass through.
pub(crate) fn render_state(state: &Value) -> String {
    let parsed;
    let state = match state {
        Value::String(s) => {
            let s = py_strip(s);
            if !s.starts_with(['{', '[']) {
                return cut(s, MAX_STATE_CHARS);
            }
            // shortcut: without serde_json's `preserve_order` (Clio) keys come out sorted, where Python
            // keeps them; Clio never sends a string state. Upgrade if it ever does.
            match serde_json::from_str::<Value>(s) {
                Ok(v) => {
                    parsed = v;
                    &parsed
                }
                Err(_) => return cut(s, MAX_STATE_CHARS),
            }
        }
        other => other,
    };
    let mut lines = Vec::new();
    walk("", state, &mut lines);
    cut(&lines.join("\n"), MAX_STATE_CHARS)
}

/// `encoding.option_text`.
pub(crate) fn option_text(q: &Question, i: usize) -> String {
    let (k, d) = (&q.options[i], &q.descriptions[i]);
    match q.kind {
        Kind::Noul => format!("{}: {d}", if k == "false" { "no" } else { "yes" }),
        Kind::Score => format!("level {k} of {}: {d}", q.options.len() - 1),
        Kind::Choice if k == d => k.clone(),
        Kind::Choice => format!("{k}: {d}"),
    }
}

/// `api._context`: `None` when empty; a list is numbered `[1] a\n[2] b`; cut at 8,000 chars.
pub(crate) fn context_text(context: &Value) -> Result<Option<String>, String> {
    let text = match context {
        Value::Null => return Ok(None),
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let mut parts = Vec::with_capacity(a.len());
            for (i, p) in a.iter().enumerate() {
                let Value::String(p) = p else {
                    return Err("context must be a string or a list of strings".into());
                };
                parts.push(format!("[{}] {p}", i + 1));
            }
            parts.join("\n")
        }
        _ => return Err("context must be a string or a list of strings".into()),
    };
    Ok((!text.is_empty()).then(|| cut(&text, MAX_CONTEXT_CHARS)))
}

fn strings(o: &Map<String, Value>, qid: &str, what: &str) -> Result<Vec<(String, String)>, String> {
    o.iter()
        .map(|(k, v)| match v {
            Value::String(s) => Ok((k.clone(), s.clone())),
            _ => Err(format!("question {qid:?}: {what} values must be text")),
        })
        .collect()
}

/// Orders integer keys (`-?[0-9]+`) by value, without a size limit.
fn int_key(k: &str) -> Option<(bool, usize, &str)> {
    let (neg, d) = k.strip_prefix('-').map_or((false, k), |d| (true, d));
    if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let d = d.trim_start_matches('0');
    Some((neg && !d.is_empty(), d.len(), d))
}

fn int_cmp(a: (bool, usize, &str), b: (bool, usize, &str)) -> std::cmp::Ordering {
    match (a.0, b.0) {
        (false, true) => std::cmp::Ordering::Greater,
        (true, false) => std::cmp::Ordering::Less,
        (neg, _) => {
            let o = (a.1, a.2).cmp(&(b.1, b.2));
            if neg { o.reverse() } else { o }
        }
    }
}

fn parse_question(qid: &str, q: &Value) -> Result<Question, String> {
    let bad = |why: &str| Err(format!("question {qid:?}: {why}"));
    let Some(q) = q.as_object() else {
        return bad("must be an object");
    };
    let kind = match q.get("type").and_then(Value::as_str) {
        Some("choice") => Kind::Choice,
        Some("score") => Kind::Score,
        Some("noul") => Kind::Noul,
        _ => return bad("unknown type (expected choice, score or noul)"),
    };
    let Some(Value::String(instructions)) = q.get("instructions") else {
        return bad("instructions must be text");
    };
    let n = instructions.chars().count();
    if n == 0 || n > MAX_INSTRUCTIONS {
        return bad("instructions must be 1 to 2000 characters");
    }
    let instructions = py_strip(instructions);
    if instructions.is_empty() {
        return bad("missing instructions");
    }
    let crit = q.get("criteria").unwrap_or(&Value::Null);
    let (options, descriptions): (Vec<String>, Vec<String>) = match (kind, crit) {
        (Kind::Noul, Value::Null) => (
            vec!["false".into(), "true".into()],
            NOUL_DEFAULT.map(String::from).into(),
        ),
        (Kind::Noul, Value::Object(o)) => {
            let mut c: [Option<String>; 2] = [None, None];
            for (k, v) in strings(o, qid, "criteria")? {
                match k.to_lowercase().as_str() {
                    "false" => c[0] = Some(v),
                    "true" => c[1] = Some(v),
                    _ => {}
                }
            }
            let d = [0, 1].map(|i| {
                c[i].take()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| NOUL_DEFAULT[i].into())
            });
            (vec!["false".into(), "true".into()], d.into())
        }
        (Kind::Noul, _) => return bad("noul criteria must be an object"),
        (Kind::Score, Value::Array(a)) => {
            let d: Vec<String> = a
                .iter()
                .map(|v| v.as_str().map(String::from))
                .collect::<Option<_>>()
                .ok_or_else(|| format!("question {qid:?}: score levels must be text"))?;
            if d.len() < 2 {
                return bad("score criteria must be a list of >= 2 levels");
            }
            ((0..d.len()).map(|i| i.to_string()).collect(), d)
        }
        (Kind::Score, Value::Object(o)) => {
            let mut kv = strings(o, qid, "criteria")?;
            let keys: Option<Vec<_>> = kv.iter().map(|(k, _)| int_key(k)).collect();
            let (true, Some(keys)) = (kv.len() >= 2, keys) else {
                return bad("score criteria must be a list of >= 2 levels");
            };
            let mut idx: Vec<usize> = (0..kv.len()).collect();
            idx.sort_by(|&a, &b| int_cmp(keys[a], keys[b])); // stable, like Python's sorted
            let d: Vec<String> = idx
                .into_iter()
                .map(|i| std::mem::take(&mut kv[i].1))
                .collect();
            ((0..d.len()).map(|i| i.to_string()).collect(), d)
        }
        (Kind::Score, _) => return bad("score criteria must be a list of >= 2 levels"),
        (Kind::Choice, Value::Object(o)) if (2..=MAX_OPTIONS).contains(&o.len()) => {
            strings(o, qid, "criteria")?.into_iter().unzip()
        }
        (Kind::Choice, _) => return bad("choice criteria must be an object with 2 to 12 options"),
    };
    if options.len() > MAX_OPTIONS {
        return bad("at most 12 options");
    }
    Ok(Question {
        qid: qid.into(),
        kind,
        instructions: instructions.into(),
        options,
        descriptions,
    })
}

/// `schema.parse_questions` behind the request validation of `api.py`.
pub(crate) fn parse_questions(questions: &Value) -> Result<Vec<Question>, String> {
    match questions.as_object() {
        Some(o) if !o.is_empty() => o.iter().map(|(qid, q)| parse_question(qid, q)).collect(),
        _ => Err("questions must be a non-empty object".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[cfg_attr(
        not(feature = "cli"),
        ignore = "the order is kept with serde_json's preserve_order, which `cli` turns on"
    )]
    fn render_is_temis_lines() {
        let state = json!({"tainted_session": false, "ratio": 0.5, "uno": 1.0, "n": 7, "nada": null,
            "big": 1e20, "small": 1e-5,
            "lista": [1, "dos", true, null, 2.5, {"a": "b'c"}, [1, 2]], "vacia": [],
            "objs": [{"x_y": 1}, {"x_y": 2}], "sub_a": {"hoja_b": "v"}, "empty": {}});
        let want = "tainted session: False\nratio: 0.5\nuno: 1.0\nn: 7\nnada: None\nbig: 1e+20\n\
            small: 1e-05\nlista: 1; dos; True; None; 2.5; {'a': \"b'c\"}; [1, 2]\nvacia: \n\
            objs [1] · x y: 1\nobjs [2] · x y: 2\nsub a · hoja b: v";
        assert_eq!(render_state(&state), want);
    }

    #[test]
    fn a_string_state_is_stripped_and_json_in_it_is_read() {
        assert_eq!(render_state(&json!("  hola  ")), "hola");
        assert_eq!(render_state(&json!(" {\"a_b\": true} ")), "a b: True");
        assert_eq!(render_state(&json!("{no json")), "{no json");
        assert_eq!(render_state(&json!("")), "");
        assert_eq!(render_state(&json!([{"k": 1}])), " [1] · k: 1");
    }

    #[test]
    fn full_precision_floats_read_as_python() {
        assert_eq!(
            render_state(&json!("[0.9452706955539223]")),
            ": 0.9452706955539223"
        );
    }

    #[test]
    fn the_state_is_cut_at_40000_code_points() {
        assert_eq!(
            render_state(&json!("ñ".repeat(45_000))).chars().count(),
            40_000
        );
        assert_eq!(
            render_state(&json!({"k": "ñ".repeat(45_000)}))
                .chars()
                .count(),
            40_000
        );
    }

    #[test]
    fn floats_are_spelled_as_python() {
        let cases = [
            (0.5, "0.5"),
            (1.0, "1.0"),
            (100.0, "100.0"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1e22, "1e+22"),
            (0.0001, "0.0001"),
            (1e-5, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (-2.5, "-2.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (-0.0, "-0.0"),
        ];
        for (x, want) in cases {
            assert_eq!(py_float(x), want, "{x:e}");
        }
    }

    fn one(q: Value) -> Result<Question, String> {
        parse_questions(&json!({ "q": q })).map(|mut v| v.remove(0))
    }

    #[test]
    #[cfg_attr(
        not(feature = "cli"),
        ignore = "the order is kept with serde_json's preserve_order, which `cli` turns on"
    )]
    fn options_are_parsed_as_temis_does() {
        let q = one(json!({"type": "noul", "instructions": "x"})).unwrap();
        assert_eq!(q.options, ["false", "true"]);
        assert_eq!(
            q.descriptions,
            ["No, the statement is false.", "Yes, the statement is true."]
        );
        let q = one(
            json!({"type": "noul", "instructions": "x", "criteria": {"FALSE": "n", "True": ""}}),
        )
        .unwrap();
        assert_eq!(q.descriptions, ["n", "Yes, the statement is true."]);
        let q = one(json!({"type": "choice", "instructions": "x", "criteria": {"z": "1", "a": "2", "m": "3"}})).unwrap();
        assert_eq!(q.options, ["z", "a", "m"]);
        assert_eq!(q.descriptions, ["1", "2", "3"]);
        let q = one(json!({"type": "score", "instructions": "x", "criteria": ["a", "b", "c"]}))
            .unwrap();
        assert_eq!(q.options, ["0", "1", "2"]);
        let q = one(json!({"type": "score", "instructions": " x ", "criteria": {"2": "alto", "0": "bajo", "1": "medio"}})).unwrap();
        assert_eq!(q.options, ["0", "1", "2"]);
        assert_eq!(q.descriptions, ["bajo", "medio", "alto"]);
        assert_eq!(q.instructions, "x");
        let q = one(json!({"type": "score", "instructions": "x", "criteria": {"10": "c", "-3": "a", "9": "b"}})).unwrap();
        assert_eq!(q.descriptions, ["a", "b", "c"]);
    }

    #[test]
    fn option_text_as_temis() {
        let q = |kind, options: &[&str], descriptions: &[&str]| Question {
            qid: "q".into(),
            kind,
            instructions: "x".into(),
            options: options.iter().map(|s| s.to_string()).collect(),
            descriptions: descriptions.iter().map(|s| s.to_string()).collect(),
        };
        let n = q(Kind::Noul, &["false", "true"], &["d", "d"]);
        assert_eq!(
            (option_text(&n, 0), option_text(&n, 1)),
            ("no: d".into(), "yes: d".into())
        );
        let s = q(Kind::Score, &["0", "1", "2"], &["bajo", "medio", "alto"]);
        assert_eq!(option_text(&s, 1), "level 1 of 2: medio");
        let c = q(Kind::Choice, &["k", "j"], &["k", "d"]);
        assert_eq!(
            (option_text(&c, 0), option_text(&c, 1)),
            ("k".into(), "j: d".into())
        );
        assert_eq!(Kind::Choice.as_str(), "choice");
    }

    #[test]
    fn refusals_as_api_py() {
        assert!(parse_questions(&json!({})).is_err());
        assert!(parse_questions(&json!([])).is_err());
        let many = |n: usize| -> Value {
            (0..n)
                .map(|i| (format!("o{i}"), json!("d")))
                .collect::<Map<_, _>>()
                .into()
        };
        let bad = [
            json!({"type": "other", "instructions": "x"}),
            json!({"type": "noul", "instructions": "   "}),
            json!({"type": "noul", "instructions": "a".repeat(2001)}),
            json!({"type": "noul", "instructions": 5}),
            json!({"type": "choice", "instructions": "x", "criteria": many(1)}),
            json!({"type": "choice", "instructions": "x", "criteria": many(13)}),
            json!({"type": "choice", "instructions": "x", "criteria": {"a": 1, "b": 2}}),
            json!({"type": "score", "instructions": "x", "criteria": ["a"]}),
            json!({"type": "score", "instructions": "x", "criteria": {"x": "a", "1": "b"}}),
            json!({"type": "score", "instructions": "x", "criteria": ["a", 1]}),
            json!({"type": "noul", "instructions": "x", "criteria": ["a"]}),
        ];
        for q in bad {
            assert!(one(q.clone()).is_err(), "{q}");
        }
        assert!(one(json!({"type": "choice", "instructions": "x", "criteria": many(12)})).is_ok());
        assert!(
            one(json!({"type": "score", "instructions": "x", "criteria": vec!["a"; 13]})).is_err()
        );
    }

    #[test]
    fn there_is_no_question_cap() {
        let qs: Map<String, Value> = (0..25)
            .map(|i| {
                (
                    format!("q{i}"),
                    json!({"type": "noul", "instructions": "x"}),
                )
            })
            .collect();
        assert_eq!(parse_questions(&Value::Object(qs)).unwrap().len(), 25);
    }

    #[test]
    fn context_as_api_py() {
        assert_eq!(context_text(&json!("x")), Ok(Some("x".into())));
        assert_eq!(
            context_text(&json!(["a", "b"])),
            Ok(Some("[1] a\n[2] b".into()))
        );
        for empty in [json!(null), json!(""), json!([])] {
            assert_eq!(context_text(&empty), Ok(None));
        }
        assert!(context_text(&json!([1])).is_err());
        assert!(context_text(&json!(5)).is_err());
        assert_eq!(
            context_text(&json!("ñ".repeat(9000)))
                .unwrap()
                .unwrap()
                .chars()
                .count(),
            8_000
        );
    }
}
