//! A machine joined to the hive: the tools go to `POST /v1/call`, and this machine computes the
//! vectors. A fake hive answers and records each request.
#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode

mod common;

use std::sync::{Arc, Mutex};

use clio_memory::agent::EmbedModel;
use clio_memory::cloud::Config;
use clio_memory::cloud::remote::{OFFLINE, Remote};
use clio_memory::tools::Session;
use clio_memory::{Embedder, GRANITE_Q8_ID};
use common::HashEmbedder;
use serde_json::{Value, json};

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

fn cfg() -> Config {
    Config {
        url: "https://colmena.test".into(),
        token: "ab".repeat(32),
        device: "portatil".into(),
        account: None,
        hive: true,
    }
}

/// A session over a fake hive that answers `answer(path, body)`; what it was sent, in order.
fn session(
    model: Option<&str>,
    answer: impl Fn(&str, &Value) -> Result<(u16, Value), String> + Send + Sync + 'static,
) -> (Session, Seen, tempfile::TempDir) {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let remote = Remote::with_call(
        cfg(),
        Box::new(move |_, method, path, body| {
            assert_eq!(method, "POST");
            let body: Value = serde_json::from_str(body.unwrap_or("null")).unwrap();
            log.lock().unwrap().push((path.to_owned(), body.clone()));
            answer(path, &body).map(|(s, v)| (s, v.to_string()))
        }),
    );
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new(
        dir.path().to_path_buf(),
        Some("demo".into()),
        "mcp:claude".into(),
    )
    .with_remote(remote);
    if let Some(id) = model {
        s = s.with_model(EmbedModel::from_embedder(Arc::new(HashEmbedder::new(
            id, 384,
        ))));
    }
    (s, seen, dir)
}

#[test]
fn a_save_goes_to_the_hive_and_its_vector_follows() {
    let (mut s, seen, dir) = session(Some(GRANITE_Q8_ID), |path, _| {
        Ok((
            200,
            match path {
                "/v1/call" => {
                    json!({"answer": "saved m7", "embed": [[7, "uno dos"]], "twin": 7, "seq": 3})
                }
                _ => json!({"stored": 1, "note": " · muy parecida a m2", "embed": [], "seq": 3}),
            },
        ))
    });
    let answer = s
        .call(
            "memory_save",
            &json!({"text": "uno dos", "kind": "semantic"}),
        )
        .unwrap();
    assert_eq!(answer, "saved m7 · muy parecida a m2");
    let seen = seen.lock().unwrap();
    let (path, call) = &seen[0];
    assert_eq!(path, "/v1/call");
    assert_eq!(call["tool"], "memory_save");
    assert_eq!(call["args"], json!({"text": "uno dos", "kind": "semantic"}));
    assert_eq!(
        (&call["actor"], &call["project"], &call["model"]),
        (&json!("mcp:claude"), &json!("demo"), &json!(GRANITE_Q8_ID))
    );
    assert_eq!(call["device"], "portatil");
    let (path, vectors) = &seen[1];
    assert_eq!(path, "/v1/vectors");
    assert_eq!(vectors["twin"], 7);
    let expected = HashEmbedder::new(GRANITE_Q8_ID, 384)
        .embed(&["uno dos"])
        .unwrap();
    assert_eq!(vectors["vectors"], json!([[7, expected[0]]]));
    assert_eq!(seen.len(), 2);
    // Nothing was written here: the hive is the memory.
    assert!(!dir.path().join("memory.db").exists());
}

#[test]
fn a_search_sends_the_vector_of_the_query_the_hive_runs() {
    let (mut s, seen, _dir) = session(Some(GRANITE_Q8_ID), |_, _| {
        Ok((
            200,
            json!({"answer": "nothing relevant in memory", "embed": [], "seq": 1}),
        ))
    });
    s.call("memory_search", &json!({"query": "  dónde   vive "}))
        .unwrap();
    let seen = seen.lock().unwrap();
    let query = clio_memory::agent::memory::clean_text("  dónde   vive ");
    let expected = HashEmbedder::new(GRANITE_Q8_ID, 384)
        .embed(&[&query])
        .unwrap();
    assert_eq!(seen[0].1["vector"], json!(expected[0]));
}

#[test]
fn without_the_hives_model_a_write_says_so_and_sends_no_vectors() {
    for (model, note) in [
        (None, "sin modelo de vectores"),
        (Some("potion@256"), "no tiene el modelo de la colmena"),
    ] {
        let (mut s, seen, _dir) = session(model, |_, _| {
            Ok((
                200,
                json!({"answer": "saved m1", "embed": [[1, "x"]], "twin": 1, "seq": 1}),
            ))
        });
        let answer = s
            .call("memory_save", &json!({"text": "x", "kind": "semantic"}))
            .unwrap();
        assert!(
            answer.starts_with("saved m1 · ") && answer.contains(note),
            "{answer}"
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].1.get("model").is_none());
    }
}

#[test]
fn the_hives_refusal_and_silence_come_back_as_errors() {
    let (mut s, _, _dir) = session(None, |_, _| {
        Ok((200, json!({"error": "no puedo leer m9", "seq": 1})))
    });
    assert_eq!(
        s.call("memory_get", &json!({"id": 9})).unwrap_err(),
        "no puedo leer m9"
    );
    let (mut s, _, _dir) = session(None, |_, _| Err("curl: (28) timeout".into()));
    // with no copy yet, there is nothing to answer from
    assert_eq!(
        s.call("memory_context", &json!({})).unwrap_err(),
        format!("{OFFLINE}, y este equipo todavía no tiene una copia de la memoria")
    );
    let (mut s, _, _dir) = session(None, |_, _| {
        Ok((426, json!({"error": "protocol", "protocol": 3})))
    });
    assert!(
        s.call("memory_context", &json!({}))
            .unwrap_err()
            .contains("actualiza")
    );
}

/// The channel goes with each call, and with a write that waited for the connection.
#[test]
fn the_channel_goes_to_the_hive_also_with_a_write_that_waited() {
    let (s, seen, dir) = session(None, |_, _| {
        Ok((200, json!({"answer": "saved m7", "embed": [], "seq": 3})))
    });
    let mut s = s.with_channel(Some("Contador"));
    s.call(
        "memory_save",
        &json!({"text": "uno dos", "kind": "semantic"}),
    )
    .unwrap();
    assert_eq!(seen.lock().unwrap()[0].1["channel"], "contador");
    let args = json!({"text": "tres", "kind": "semantic"});
    let p = clio_memory::cloud::pending::Pending {
        id: String::new(),
        nonce: String::new(),
        tool: "memory_save".into(),
        args: args.as_object().cloned().unwrap(),
        at: 1,
        project: None,
        actor: "mcp:claude".into(),
        channel: Some("contador".into()),
        hashes: Vec::new(),
    };
    clio_memory::cloud::pending::add(dir.path(), p).unwrap();
    let sent: Seen = Arc::default();
    let log = sent.clone();
    let remote = Remote::with_call(
        cfg(),
        Box::new(move |_, _, path, body| {
            let body: Value = serde_json::from_str(body.unwrap_or("null")).unwrap();
            log.lock().unwrap().push((path.to_owned(), body));
            Ok((
                200,
                json!({"answer": "saved m8", "embed": [], "seq": 4}).to_string(),
            ))
        }),
    );
    clio_memory::cloud::pending::upload(dir.path(), &remote).unwrap();
    let sent = sent.lock().unwrap();
    assert_eq!(sent[0].1["channel"], "contador", "{sent:?}");
}

#[test]
fn the_project_is_answered_here() {
    let (mut s, seen, _dir) = session(None, |_, _| panic!("no call"));
    assert_eq!(
        s.call("memory_current_project", &json!({})).unwrap(),
        "demo"
    );
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_machine_joined_to_the_hive_reads_it_from_cloud_json() {
    let dir = tempfile::tempdir().unwrap();
    clio_memory::cloud::save(dir.path(), &cfg()).unwrap();
    let text = std::fs::read_to_string(dir.path().join("cloud.json")).unwrap();
    assert!(text.contains("\"hive\": true"), "{text}");
    let clio_memory::cloud::Answer::Yes(read) = clio_memory::cloud::load(dir.path()).unwrap()
    else {
        panic!("no config");
    };
    assert!(read.hive);
    // Nothing goes up from the local file: the pass does not touch the network.
    let pass = clio_memory::cloud::sync(dir.path(), &|_, _, _, _| panic!("no call"));
    assert!(matches!(pass, clio_memory::cloud::Pass::Nothing));
}

/// Against a real hive: `wrangler dev` in `cloud/hive` with `--var CLIO_TOKEN:local-dev-token`,
/// then `CLIO_HIVE_URL=http://127.0.0.1:8799 cargo test --test hive_client -- --ignored`.
#[test]
#[ignore = "needs a hive in wrangler dev"]
fn against_a_hive_in_wrangler_dev() {
    let url = std::env::var("CLIO_HIVE_URL").unwrap();
    let remote = Remote::new(Config {
        url,
        token: "local-dev-token".into(),
        ..cfg()
    });
    let dir = tempfile::tempdir().unwrap();
    let model = EmbedModel::from_embedder(Arc::new(HashEmbedder::new(GRANITE_Q8_ID, 384)));
    let mut s = Session::new(
        dir.path().to_path_buf(),
        Some("cliente".into()),
        "mcp:prueba".into(),
    )
    .with_remote(remote)
    .with_model(model);
    let unique = format!("{:?}", std::time::SystemTime::now());
    let text = format!("La colmena guarda el vector que calcula este equipo {unique}");
    let saved = s
        .call("memory_save", &json!({"text": text, "kind": "semantic"}))
        .unwrap();
    assert!(saved.starts_with("saved: it is memory now"), "{saved}");
    let again = s
        .call(
            "memory_save",
            &json!({"text": format!("{text} otra vez"), "kind": "semantic"}),
        )
        .unwrap();
    assert!(
        again.contains("muy parecida a m"),
        "the twin needs the vectors: {again}"
    );
    let found = s.call("memory_search", &json!({"query": text})).unwrap();
    assert!(found.contains(&unique), "{found}");
    assert!(!found.contains("solo por texto"), "{found}");
    assert!(!dir.path().join("memory.db").exists());
}

/// A fake hive at `seq` for joining (`GET` included); what it was sent, in order.
fn joining(
    seq: i64,
    answer: impl Fn(&str, &Value) -> (u16, Value) + Send + Sync + 'static,
) -> (Remote, Seen) {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let remote = Remote::with_call(
        cfg(),
        Box::new(move |_, method, path, body| {
            if method == "GET" {
                return Ok((200, json!({"protocol": 2, "seq": seq}).to_string()));
            }
            let body: Value = serde_json::from_str(body.unwrap_or("null")).unwrap();
            log.lock().unwrap().push((path.to_owned(), body.clone()));
            let (s, v) = answer(path, &body);
            Ok((s, v.to_string()))
        }),
    );
    (remote, seen)
}

/// A memory of this machine with two memories in project `demo`, the first pinned.
fn own_memory() -> tempfile::TempDir {
    use clio_memory::agent::{Draft, Memory, Place};
    let dir = tempfile::tempdir().unwrap();
    let m =
        Memory::open_write(dir.path(), &EmbedModel::none(), Some("demo"), "mcp:claude").unwrap();
    for text in [
        "Elegimos Postgres 16 para pedidos",
        "Docker tiene que estar encendido",
    ] {
        let draft = Draft::plain(text, clio_memory::MemoryType::Semantic);
        m.save(&draft, "mcp:claude", Place::Project, false).unwrap();
    }
    dir
}

#[test]
fn the_first_machine_brings_its_whole_log_and_sets_its_file_aside() {
    use clio_memory::cloud::join::{Brought, SET_ASIDE, bring};
    let dir = own_memory();
    let (remote, seen) = joining(0, |path, body| match path {
        "/v1/import" if body["last"] == true => (200, json!({"operations": 2, "seq": 2})),
        "/v1/import" => (200, json!({"pieces": 1})),
        _ => (200, json!({"stored": 0, "embed": []})),
    });
    let e = HashEmbedder::new(GRANITE_Q8_ID, 384);
    assert_eq!(
        bring(&remote, dir.path(), Some(&e)).unwrap(),
        (Brought::Restored(2), 0)
    );
    let seen = seen.lock().unwrap();
    let (path, import) = &seen[0];
    assert_eq!(path, "/v1/import");
    assert_eq!(
        (&import["piece"], &import["last"]),
        (&json!(0), &json!(true))
    );
    let text = import["text"].as_str().unwrap();
    assert!(text.starts_with(r#"{"type":"header""#), "{text}");
    assert!(text.contains("Postgres 16"));
    assert_eq!(seen[1].0, "/v1/vectors");
    assert!(!dir.path().join("memory.db").exists());
    assert!(dir.path().join(SET_ASIDE).exists());
}

#[test]
fn a_later_machine_saves_each_memory_and_keeps_its_file_if_one_was_refused() {
    use clio_memory::cloud::join::{Brought, SET_ASIDE, bring};
    let dir = own_memory();
    let (remote, seen) = joining(9, |_, body| {
        if body["args"]["text"].as_str().unwrap().contains("Docker") {
            (
                200,
                json!({"error": "cuota agotada", "embed": [], "seq": 9}),
            )
        } else {
            (200, json!({"answer": "saved m10", "embed": [], "seq": 10}))
        }
    });
    let (brought, _) = bring(&remote, dir.path(), None).unwrap();
    assert_eq!(
        brought,
        Brought::Saved {
            saved: 1,
            left: vec!["m2: cuota agotada".into()]
        }
    );
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let (path, call) = &seen[0];
        assert_eq!(path, "/v1/call");
        assert_eq!(call["tool"], "memory_save");
        assert_eq!(
            (&call["actor"], &call["project"]),
            (&json!("mcp:claude"), &json!("demo"))
        );
        assert_eq!(call["args"]["kind"], "semantic");
    }
    assert!(dir.path().join("memory.db").exists(), "kept: m2 is not up");

    // a run again, where only what looks like a secret is refused: the file goes aside
    let (remote, _) = joining(10, |_, body| {
        if body["args"]["text"].as_str().unwrap().contains("Docker") {
            (
                200,
                json!({"error": "rechazado: parece una clave o un secreto", "embed": [], "seq": 10}),
            )
        } else {
            (
                200,
                json!({"answer": "ya la conocía (m10)", "embed": [], "seq": 10}),
            )
        }
    });
    bring(&remote, dir.path(), None).unwrap();
    assert!(dir.path().join(SET_ASIDE).exists());
}

#[test]
fn joining_stops_when_the_hive_is_out_of_reach() {
    use clio_memory::cloud::join::bring;
    let dir = own_memory();
    let remote = Remote::with_call(cfg(), Box::new(|_, _, _, _| Err("curl: timeout".into())));
    assert_eq!(bring(&remote, dir.path(), None).unwrap_err(), OFFLINE);
    assert!(dir.path().join("memory.db").exists());
}

/// The export of a file with one memory, as the hive's `/v1/copy` would serve it; the memory's id.
fn one_memory_export() -> (Vec<String>, i64) {
    use clio_memory::agent::memory::DB_FILE;
    let src = tempfile::tempdir().unwrap();
    let mut s = Session::new(
        src.path().to_path_buf(),
        Some("demo".into()),
        "mcp:claude".into(),
    );
    s.call(
        "memory_save",
        &json!({"text": "El riego de la terraza es a las siete", "kind": "semantic"}),
    )
    .unwrap();
    let engine = clio_memory::Engine::open(
        &src.path().join(DB_FILE),
        clio_memory::OpenMode::ReadOnly,
        Arc::new(clio_memory::SystemClock),
    )
    .unwrap();
    let mut out = Vec::new();
    engine.export(&mut out).unwrap();
    let lines = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    (lines, engine.last_op().unwrap())
}

// Delivery 3: without the hive, reads come from the local copy and writes wait as pending ones;
// when it answers again they go up first, in order, each with its id, its moment and the hash of
// what it changes; the next context says how it went.
#[test]
fn without_the_hive_the_copy_answers_and_writes_wait_their_turn() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (lines, last) = one_memory_export();
    let online = Arc::new(AtomicBool::new(false));
    let seen: Seen = Arc::default();
    let (up, log, copy) = (online.clone(), seen.clone(), lines.clone());
    let remote = Remote::with_call(
        cfg(),
        Box::new(move |_, method, path, body| {
            if !up.load(Ordering::SeqCst) {
                return Err("curl: (7) no route to host".into());
            }
            let body: Value = serde_json::from_str(body.unwrap_or("null")).unwrap();
            log.lock()
                .unwrap()
                .push((format!("{method} {path}"), body.clone()));
            let answer = match path {
                "/v1/state" => json!({"seq": last}),
                p if p.starts_with("/v1/copy") => {
                    json!({"lines": copy, "last_op": last, "last_decision": 0, "more": false})
                }
                _ if body.get("pending").is_some() => {
                    json!({"answer": "saved: it is memory now (m20, semántico)", "embed": [], "seq": last})
                }
                _ => json!({"answer": "desde la colmena", "embed": [], "seq": last}),
            };
            Ok((200, answer.to_string()))
        }),
    );
    let dir = tempfile::tempdir().unwrap();
    clio_memory::cloud::copy::rebuild(dir.path(), &lines).unwrap();
    let clock = Arc::new(clio_memory::FixedClock::new(1_000_000));
    let mut s = Session::new(
        dir.path().to_path_buf(),
        Some("demo".into()),
        "mcp:claude".into(),
    )
    .with_remote(remote)
    .with_clock(clock.clone());

    let found = s
        .call("memory_search", &json!({"query": "riego terraza"}))
        .unwrap();
    assert!(
        found.starts_with("sin conexión: memoria hasta el "),
        "{found}"
    );
    assert!(found.contains("a las siete"), "{found}");
    let p1 = s
        .call(
            "memory_save",
            &json!({"text": "Las persianas se suben a las ocho", "kind": "semantic"}),
        )
        .unwrap();
    assert_eq!(p1, "pendiente p1: sube al volver la conexión");
    let id = 1;
    let p2 = s
        .call(
            "memory_update",
            &json!({"id": id, "text": "El riego es a las ocho"}),
        )
        .unwrap();
    assert_eq!(p2, "pendiente p2: sube al volver la conexión");
    let context = s.call("memory_context", &json!({})).unwrap();
    assert!(
        context.contains("[p1] memory_save Las persianas"),
        "{context}"
    );
    // within the minute, the hive is not even tried
    online.store(true, Ordering::SeqCst);
    assert!(
        s.call("memory_get", &json!({"id": id}))
            .unwrap()
            .starts_with("sin conexión")
    );
    assert!(seen.lock().unwrap().is_empty());

    clock.set(1_000_061);
    let answer = s
        .call(
            "memory_save",
            &json!({"text": "Otra cosa", "kind": "semantic"}),
        )
        .unwrap();
    assert!(answer.starts_with("desde la colmena"), "{answer}");
    let calls: Vec<(String, Value)> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p == "POST /v1/call")
        .cloned()
        .collect();
    assert_eq!(calls.len(), 3, "{calls:?}");
    // the hive's key is the id with this folder's mark: another machine's p1 is another write
    let key = calls[0].1["pending"]["id"].as_str().unwrap().to_owned();
    assert!(key.starts_with("p1-") && key.len() == 19, "{key}");
    assert_eq!(calls[0].1["pending"]["at"], 1_000_000);
    assert_eq!(
        calls[1].1["pending"]["id"].as_str().unwrap(),
        key.replacen("p1-", "p2-", 1)
    );
    assert!(
        calls[1].1["pending"]["hashes"][id.to_string()].is_string(),
        "{:?}",
        calls[1].1
    );
    assert!(calls[2].1.get("pending").is_none());
    assert!(clio_memory::cloud::pending::list(dir.path()).is_empty());
    let context = s.call("memory_context", &json!({})).unwrap();
    assert!(
        context.starts_with("Al volver la conexión: 2 subidas (p1→m20, p2→m20)"),
        "{context}"
    );
}
