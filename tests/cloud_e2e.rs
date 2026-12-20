#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
//! The upload pass with the real `curl` against `cloud/worker.js` served by Node
//! (`cloud/dev-server.mjs`). Skipped without `node`, unless `CLIO_MEMORY_REQUIRE_NODE=1`.

mod common;

use std::path::{Path, PathBuf};

use clio_memory::cloud::http::curl_call;
use clio_memory::cloud::*;
use clio_memory::*;
use common::*;
use serde_json::Value;

fn link(f: &Fixture, cloud: &DevCloud, device: &str) -> Config {
    let cfg = Config {
        url: cloud.url.clone(),
        token: cloud.token.clone(),
        device: device.into(),
        account: None,
        hive: false,
    };
    save(f._dir.path(), &cfg).unwrap();
    cfg
}

/// GET with the real curl; the parsed body of a 200.
fn get(cfg: &Config, path: &str) -> Value {
    let (status, body) = curl_call(PathBuf::from("curl"), 30)(cfg, "GET", path, None).unwrap();
    assert_eq!(status, 200, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

/// Every record of `GET /v1/export`, page after page, without the header.
fn cloud_export(cfg: &Config) -> Vec<Value> {
    let (mut op, mut decision, mut all) = (0, 0, Vec::new());
    loop {
        let page = get(
            cfg,
            &format!("/v1/export?op={op}&decision={decision}&limit=7"),
        );
        all.extend(page["records"].as_array().unwrap().iter().cloned());
        match page["next"].as_object() {
            Some(next) => {
                op = next["op"].as_i64().unwrap();
                decision = next["decision"].as_i64().unwrap();
            }
            None => break,
        }
    }
    all.retain(|r| r["type"] != "header");
    all
}

fn local_export(engine: &Engine) -> Vec<Value> {
    let mut out = Vec::new();
    engine.export(&mut out).unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|r| r["type"] != "header" && r["type"] != "usage")
        .collect()
}

/// The same records, whatever their order (the cloud gives the log before the small tables).
fn same_records(local: Vec<Value>, mut cloud: Vec<Value>) {
    for r in local {
        let at = cloud
            .iter()
            .position(|c| *c == r)
            .unwrap_or_else(|| panic!("not in the cloud: {r}\ncloud: {cloud:#?}"));
        cloud.remove(at);
    }
    assert!(cloud.is_empty(), "only in the cloud: {cloud:#?}");
}

fn local_memories(path: &Path) -> Vec<Value> {
    let conn = rusqlite::Connection::open(path).unwrap();
    // Not the channel: D1's readable copy has no such column (it rides in each operation's record).
    let mut stmt = conn
        .prepare(
            "SELECT id, scope, kind, content, content_hash, topic_key, origin, actor, session,
                    episode, source, state, valid_from, valid_to, known_since, replaced_by,
                    supersedes, title, category
             FROM memories ORDER BY id",
        )
        .unwrap();
    let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    stmt.query_map([], |r| {
        let mut row = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            let v = match r.get_ref(i)? {
                rusqlite::types::ValueRef::Null => Value::Null,
                rusqlite::types::ValueRef::Integer(n) => n.into(),
                rusqlite::types::ValueRef::Real(x) => x.into(),
                rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).into(),
                rusqlite::types::ValueRef::Blob(_) => panic!("blob in memories"),
            };
            row.insert(name.clone(), v);
        }
        Ok(Value::Object(row))
    })
    .unwrap()
    .collect::<std::result::Result<_, _>>()
    .unwrap()
}

fn cloud_memories(cfg: &Config) -> Vec<Value> {
    let mut rows: Vec<Value> = get(cfg, "/__dump/memories").as_array().unwrap().clone();
    for r in &mut rows {
        r.as_object_mut().unwrap().remove("device");
    }
    rows
}

fn note(f: &Fixture, text: &str) -> Outcome {
    f.engine.propose(prop(f.scope, f.person, text)).unwrap()
}

#[test]
fn the_cloud_export_is_the_local_export() {
    let Some(cloud) = dev_cloud() else { return };
    let mut f = fixture();
    f.engine = f.engine.with_decider(
        ScriptedDecider::with_reason("jev", Behavior::Say(Choice::Add, 0.9), "parece nuevo"),
        DeciderMode::Active,
        0.5,
    );
    let cfg = link(&f, &cloud, "portatil");
    let agent = |text: &str| f.engine.propose(prop(f.scope, f.agent, text)).unwrap();

    let a = note(&f, "el build usa cargo");
    let b = agent("el build corre con cargo");
    let c = agent("para compilar se usa cargo build");
    let d = note(&f, "las pruebas usan tempfile");
    // half of it goes up before the rest is written
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    let e = note(&f, "el CI corre en Linux \"siempre\"");
    let mut changed = prop(f.scope, f.person, "las pruebas usan tempfile y assert_eq");
    changed.title = Some("pruebas".into());
    f.engine.replace(d.memory, changed).unwrap();
    let gone = note(&f, "una nota que se revierte");
    f.engine.revert(gone.op, f.person).unwrap();
    f.engine.forget(e.memory, f.person, "ya no").unwrap();
    f.engine
        .sleep_merge(
            &[b.memory, c.memory],
            "el build usa cargo build",
            Some("build"),
        )
        .unwrap();
    f.engine.pin(a.memory, f.person).unwrap();
    f.engine.mark_reviewed(a.memory, f.person).unwrap();
    let block = f
        .engine
        .create_block(f.scope, "base", 500, f.person)
        .unwrap();
    f.engine.block_set(block, &[a.memory], f.person).unwrap();
    f.engine
        .feedback(a.memory, Signal::Useful, f.agent)
        .unwrap();
    let x = note(&f, "una nota relacionada");
    f.engine
        .relate(a.memory, x.memory, Relation::Related, "jev", 0.75)
        .unwrap();
    let secret = agent("una nota con algo que hay que purgar");
    f.engine.purge(secret.memory, f.person, "purga").unwrap();
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    assert_eq!(pending(f._dir.path()), 0);

    let local = local_export(&f.engine);
    assert!(local.iter().any(|r| r["type"] == "decision"));
    same_records(local, cloud_export(&cfg));
    assert_eq!(local_memories(&f.path), cloud_memories(&cfg));
    assert_eq!(sync_default(f._dir.path(), 30), Pass::Nothing);
}

#[test]
fn a_purged_text_is_nowhere_in_the_cloud() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    let cfg = link(&f, &cloud, "portatil");
    let early = note(&f, "zafiro azul que subió antes de purgarse");
    note(&f, "otra nota cualquiera");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    let mut changed = prop(f.scope, f.person, "zafiro azul, ahora corregido");
    changed.title = Some("zafiro".into());
    let fixed = f.engine.replace(early.memory, changed).unwrap();
    f.engine.pin(fixed.memory, f.person).unwrap();
    let late = note(&f, "rubí que nunca llega a la nube entero");
    f.engine.purge(fixed.memory, f.person, "purga").unwrap();
    f.engine.purge(early.memory, f.person, "purga").unwrap();
    f.engine.purge(late.memory, f.person, "purga").unwrap();
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));

    let schema =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/cloud/schema.sql")).unwrap();
    let tables: Vec<&str> = schema
        .split("CREATE TABLE IF NOT EXISTS ")
        .skip(1)
        .map(|t| t.split('(').next().unwrap().trim())
        .collect();
    assert!(tables.contains(&"operations") && tables.contains(&"meta"));
    for t in tables {
        let rows = get(&cfg, &format!("/__dump/{t}"))
            .to_string()
            .to_lowercase();
        for word in ["zafiro", "rubí", "rub\\u00ed"] {
            assert!(!rows.contains(word), "{word} in {t}: {rows}");
        }
    }
}

#[test]
fn a_big_ugly_body_arrives_whole() {
    let Some(cloud) = dev_cloud() else { return };
    let mut f = fixture();
    f.engine = f.engine.with_limits(Limits {
        max_content_bytes: 1024 * 1024,
        ..Limits::default()
    });
    let cfg = link(&f, &cloud, "portatil");
    let piece = "comillas \" y 'simples', barra \\ y \\\\n, salto\nde línea, emoji 🦀🎉, tab\t, llaves {} [] %{http_code} @archivo ";
    let text = piece.repeat(400 * 1024 / piece.len());
    let big = note(&f, &text);
    note(&f, "una pequeña después");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { ops: 2 }
    ));
    let content = f.engine.get(big.memory).unwrap().content;
    assert!(content.len() > 350 * 1024);
    let rows = cloud_memories(&cfg);
    assert_eq!(rows[0]["content"].as_str().unwrap(), content);
    same_records(local_export(&f.engine), cloud_export(&cfg));
}

#[test]
fn a_second_device_cannot_upload() {
    let Some(cloud) = dev_cloud() else { return };
    let first = fixture();
    link(&first, &cloud, "portatil");
    note(&first, "el build usa cargo");
    assert_eq!(
        sync_default(first._dir.path(), 30),
        Pass::Uploaded { ops: 1 }
    );

    let second = fixture();
    link(&second, &cloud, "servidor");
    note(&second, "otra memoria, otro equipo");
    let displaced = Pass::Displaced {
        writer: "portatil".into(),
    };
    assert_eq!(sync_default(second._dir.path(), 30), displaced);
    assert_eq!(sync_default(second._dir.path(), 30), displaced);
    assert_eq!(
        state(second._dir.path()).displaced_by.as_deref(),
        Some("portatil")
    );
    // the first goes on as before
    note(&first, "y el primero sigue");
    assert_eq!(
        sync_default(first._dir.path(), 30),
        Pass::Uploaded { ops: 1 }
    );
}
