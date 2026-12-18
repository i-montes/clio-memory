#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
//! `setup cloud --restore`: an empty machine gets the memory back from the cloud, with the real
//! `curl` against `cloud/worker.js` served by Node (`cloud/dev-server.mjs`). Skipped without
//! `node`, unless `CLIO_MEMORY_REQUIRE_NODE=1`.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;

use clio_memory::cloud::http::curl_call;
use clio_memory::cloud::restore::{fetch, note_restored, restore, take_over, without};
use clio_memory::cloud::*;
use clio_memory::*;
use common::*;
use serde_json::Value;

fn link_a(f: &Fixture, cloud: &DevCloud) -> Config {
    let cfg = Config {
        url: cloud.url.clone(),
        token: cloud.token.clone(),
        device: "portatil".into(),
        account: None,
        hive: false,
    };
    save(f._dir.path(), &cfg).unwrap();
    cfg
}

fn note(f: &Fixture, text: &str) -> Outcome {
    f.engine.propose(prop(f.scope, f.person, text)).unwrap()
}

/// Built at run time so no key-shaped literal sits in the repository.
fn key() -> String {
    format!("AKIA{}", "ABCDEFGHIJKLMNOP")
}

/// A memory written before today's detector: `key()` goes into its text behind the engine's back.
fn with_old_secret(f: &Fixture) -> MemoryId {
    let mut p = prop(f.scope, f.person, "la clave vieja MARCA del servidor");
    p.title = Some("credencial vieja".into());
    let m = f.engine.propose(p).unwrap().memory;
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    for sql in [
        "UPDATE operations SET changes = replace(changes, 'MARCA', ?1)",
        "UPDATE memories SET content = replace(content, 'MARCA', ?1)",
    ] {
        conn.execute(sql, [key()]).unwrap();
    }
    m
}

fn local_export(db: &Path) -> Vec<Value> {
    let engine = Engine::open(db, OpenMode::ReadOnly, Arc::new(SystemClock)).unwrap();
    let mut out = Vec::new();
    engine.export(&mut out).unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|r| r["type"] != "header" && r["type"] != "usage")
        .collect()
}

/// Every row of every table of D1, lowercased.
fn cloud_dump(cfg: &Config) -> String {
    let schema =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/cloud/schema.sql")).unwrap();
    let mut all = String::new();
    for t in schema.split("CREATE TABLE IF NOT EXISTS ").skip(1) {
        let t = t.split('(').next().unwrap().trim();
        let (status, body) =
            curl_call(PathBuf::from("curl"), 30)(cfg, "GET", &format!("/__dump/{t}"), None)
                .unwrap();
        assert_eq!(status, 200, "{t}: {body}");
        all.push_str(&body.to_lowercase());
    }
    all
}

/// `<t>/data`, the data folder of an empty machine (its home goes beside it).
fn empty_machine(t: &tempfile::TempDir) -> PathBuf {
    let data = t.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    data
}

/// `setup cloud --restore` with the link code on standard input; every question takes its default.
fn restore_cli(data: &Path, code: &str) -> Output {
    let mut child = clio_in(data, Path::new("/usr/bin:/bin"))
        .args(["setup", "cloud", "--restore", "--allow-http"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // one that refuses before reading has closed its end: its output says so, not this write
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{code}\n").as_bytes());
    child.wait_with_output().unwrap()
}

fn said(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// The library's restore, as the flow does it, without the questions.
fn restore_lib(data: &Path, cloud: &DevCloud, device: &str) -> Config {
    let cfg = Config {
        url: cloud.url.clone(),
        token: cloud.token.clone(),
        device: device.into(),
        account: None,
        hive: false,
    };
    let fetched = fetch(&cfg, &*curl_call(PathBuf::from("curl"), 30)).unwrap();
    let last = fetched.last_op;
    let lines = without(fetched, 5000).unwrap();
    restore(data, &lines, Arc::new(FixedClock::new(5000))).unwrap();
    note_restored(data, last).unwrap();
    save(data, &cfg).unwrap();
    cfg
}

#[test]
fn an_empty_machine_gets_the_whole_memory_back() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    link_a(&f, &cloud);
    let a = note(&f, "el build usa cargo");
    let mut changed = prop(f.scope, f.person, "las pruebas usan tempfile y assert_eq");
    changed.title = Some("pruebas".into());
    let b = note(&f, "las pruebas usan tempfile");
    f.engine.replace(b.memory, changed).unwrap();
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
    let gone = note(&f, "una nota que se purga");
    f.engine.purge(gone.memory, f.person, "purga").unwrap();
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));

    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    let o = restore_cli(&data, &link(&load_yes(f._dir.path())));
    assert!(o.status.success(), "{}", said(&o));
    assert!(!said(&o).contains(&cloud.token), "{}", said(&o));
    assert!(said(&o).contains("vectores"), "{}", said(&o));
    assert_eq!(local_export(&data.join("memory.db")), local_export(&f.path));
    let Ok(Answer::Yes(cfg)) = load(&data) else {
        panic!("no cloud.json")
    };
    assert_ne!(cfg.device, "portatil");
    assert_eq!(state(&data).uploaded_op, f.engine.last_op().unwrap());
    assert_eq!(pending(&data), 0);
}

// More than one page of `GET /v1/export` (500 records a page): every page comes back, in order.
#[test]
fn a_memory_of_many_pages_comes_back_whole() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    link_a(&f, &cloud);
    f.engine
        .set_quota(
            f.person,
            Quota {
                max: 1000,
                window_secs: 3600,
            },
        )
        .unwrap();
    for i in 0..520 {
        note(&f, &format!("nota número {i} sobre el tema {}", i * 7));
    }
    assert!(matches!(
        sync_default(f._dir.path(), 60),
        Pass::Uploaded { ops: 520 }
    ));
    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    restore_lib(&data, &cloud, "b");
    assert_eq!(local_export(&data.join("memory.db")), local_export(&f.path));
    assert_eq!(state(&data).uploaded_op, 520);
}

fn load_yes(data: &Path) -> Config {
    match load(data).unwrap() {
        Answer::Yes(cfg) => cfg,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_machine_with_memory_is_refused_and_untouched() {
    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    {
        let engine = Engine::open(
            &data.join("memory.db"),
            OpenMode::ReadWrite,
            Arc::new(SystemClock),
        )
        .unwrap();
        let scope = engine.create_scope("main", "es").unwrap();
        let ana = engine
            .register_actor("ana", ActorKind::Person, Quota::default())
            .unwrap();
        engine
            .propose(prop(scope, ana, "lo que ya hay aquí"))
            .unwrap();
    }
    let before = dump_all(&data.join("memory.db"));
    // nobody listens there: the memory here is set aside only once the cloud's is in hand
    let o = restore_cli(&data, &format!("http://127.0.0.1:9#{}", "ab".repeat(32)));
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(said(&o).contains("no se escribió nada"), "{}", said(&o));
    assert_eq!(dump_all(&data.join("memory.db")), before);
    assert!(!data.join("antes-de-unir").exists());
    assert!(!config_path(&data).exists());
    assert!(!state_path(&data).exists());
}

/// The one folder `restore` set the memory aside in.
fn aside(data: &Path) -> PathBuf {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(data.join("antes-de-unir"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(dirs.len(), 1, "{dirs:?}");
    let dir = dirs.pop().unwrap();
    // only its owner reads them, as the rest of the data folder
    #[cfg(unix)]
    for d in [&dir, &data.join("antes-de-unir")] {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(d).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{}", d.display());
    }
    dir
}

#[test]
fn a_machine_with_memory_sets_it_aside_and_gets_the_clouds() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    link_a(&f, &cloud);
    note(&f, "el build usa cargo");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    {
        let engine = Engine::open(
            &data.join("memory.db"),
            OpenMode::ReadWrite,
            Arc::new(SystemClock),
        )
        .unwrap();
        let scope = engine.create_scope("main", "es").unwrap();
        let ana = engine
            .register_actor("ana", ActorKind::Person, Quota::default())
            .unwrap();
        engine
            .propose(prop(scope, ana, "lo que ya hay aquí"))
            .unwrap();
    }
    let before = dump_all(&data.join("memory.db"));
    let o = restore_cli(&data, &link(&load_yes(f._dir.path())));
    assert!(o.status.success(), "{}", said(&o));
    assert!(said(&o).contains("antes-de-unir"), "{}", said(&o));
    assert_eq!(local_export(&data.join("memory.db")), local_export(&f.path));
    assert_eq!(dump_all(&aside(&data).join("memory.db")), before);
}

#[test]
fn a_secret_stops_the_restore_until_the_person_decides() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    let cfg = link_a(&f, &cloud);
    note(&f, "una nota limpia");
    let m = with_old_secret(&f);
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));

    let fetched = fetch(&cfg, &*curl_call(PathBuf::from("curl"), 30)).unwrap();
    assert_eq!(fetched.tainted, vec![(m.0, "credencial vieja".to_owned())]);

    // with no terminal every question takes its default, and this one's is no
    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    let o = restore_cli(&data, &link(&cfg));
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        said(&o).contains("1 memoria parece llevar un secreto"),
        "{}",
        said(&o)
    );
    assert!(said(&o).contains("credencial vieja"), "{}", said(&o));
    assert!(!said(&o).contains(&key()), "{}", said(&o));
    assert!(!data.join("memory.db").exists());
    assert!(!config_path(&data).exists());
    assert!(!state_path(&data).exists());
}

#[test]
fn without_them_the_rest_comes_back_and_they_are_purged() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    let cfg = link_a(&f, &cloud);
    let clean = note(&f, "una nota limpia");
    let m = with_old_secret(&f);
    f.engine.pin(m, f.person).unwrap();
    f.engine
        .relate(clean.memory, m, Relation::Related, "jev", 0.75)
        .unwrap();
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    assert!(cloud_dump(&cfg).contains(&key().to_lowercase()));

    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    let b = restore_lib(&data, &cloud, "b");
    let db = data.join("memory.db");
    let engine = Engine::open(&db, OpenMode::ReadOnly, Arc::new(SystemClock)).unwrap();
    assert!(engine.get(m).is_err());
    assert_eq!(engine.get(clean.memory).unwrap().content, "una nota limpia");
    let here = dump_all(&db);
    assert!(!here.contains(&key()) && !here.contains("credencial"));
    // the next pass uploads exactly the purge
    assert_eq!(pending(&data), 1);

    take_over(&b, &*curl_call(PathBuf::from("curl"), 30)).unwrap();
    assert_eq!(sync_default(&data, 30), Pass::Uploaded { ops: 1 });
    let there = cloud_dump(&cfg);
    assert!(!there.contains(&key().to_lowercase()), "{there}");
    assert!(!there.contains("credencial"), "{there}");
    assert!(there.contains("una nota limpia"));
}

#[test]
fn taking_over_displaces_the_old_device() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    link_a(&f, &cloud);
    note(&f, "el build usa cargo");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));

    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    let b = restore_lib(&data, &cloud, "b");
    take_over(&b, &*curl_call(PathBuf::from("curl"), 30)).unwrap();
    note(&f, "el viejo sigue escribiendo");
    assert_eq!(
        sync_default(f._dir.path(), 30),
        Pass::Displaced { writer: "b".into() }
    );
}

#[test]
fn without_taking_over_the_old_device_keeps_uploading() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    let cfg = link_a(&f, &cloud);
    note(&f, "el build usa cargo");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));

    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    let o = restore_cli(&data, &link(&cfg));
    assert!(o.status.success(), "{}", said(&o));
    assert!(
        said(&o).contains("sigue escribiendo «portatil»"),
        "{}",
        said(&o)
    );
    note(&f, "el viejo sigue escribiendo");
    assert_eq!(sync_default(f._dir.path(), 30), Pass::Uploaded { ops: 1 });
    assert_eq!(
        sync_default(&data, 30),
        Pass::Displaced {
            writer: "portatil".into()
        }
    );
}

#[test]
fn a_secret_in_a_reason_comes_back_purged_and_named_as_in_the_log() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    let cfg = link_a(&f, &cloud);
    let clean = note(&f, "una nota limpia");
    let gone = note(&f, "una nota que se olvida");
    f.engine
        .forget(gone.memory, f.person, "ya no: MARCA")
        .unwrap();
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    conn.execute(
        "UPDATE operations SET reason = replace(reason, 'MARCA', ?1)",
        [key()],
    )
    .unwrap();
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));

    let fetched = fetch(&cfg, &*curl_call(PathBuf::from("curl"), 30)).unwrap();
    assert_eq!(fetched.in_log, vec![gone.memory.0]);
    assert_eq!(fetched.tainted.len(), 1);
    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    let lines = without(fetched, 5000).unwrap();
    restore(&data, &lines, Arc::new(FixedClock::new(5000))).unwrap();
    let db = data.join("memory.db");
    let engine = Engine::open(&db, OpenMode::ReadOnly, Arc::new(SystemClock)).unwrap();
    assert!(engine.get(gone.memory).is_err());
    assert!(engine.get(clean.memory).is_ok());
    assert!(!dump_all(&db).contains(&key()));
}

#[test]
fn a_failure_after_the_import_says_how_to_start_again() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    let cfg = link_a(&f, &cloud);
    note(&f, "el build usa cargo");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    // the state cannot be written there
    std::fs::create_dir(state_path(&data)).unwrap();
    let o = restore_cli(&data, &link(&cfg));
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let want = "la memoria quedó aquí, pero sin conectar a la nube; vuelve a correr `clio-memory setup cloud --restore`";
    assert!(said(&o).contains(want), "{}", said(&o));
    assert!(!config_path(&data).exists());
}

// A write-ahead log left without its file goes aside with the rest, and only once the cloud's
// memory is in hand: a new memory.db beside it could come out broken.
#[test]
fn a_leftover_write_ahead_log_stays_until_the_cloud_answers() {
    for left in ["memory.db-wal", "memory.db-shm"] {
        let t = tempfile::tempdir().unwrap();
        let data = empty_machine(&t);
        std::fs::write(data.join(left), "viejo").unwrap();
        let o = restore_cli(&data, &format!("http://127.0.0.1:9#{}", "ab".repeat(32)));
        assert_eq!(o.status.code(), Some(1), "{}", said(&o));
        assert!(!data.join("memory.db").exists());
        assert_eq!(std::fs::read(data.join(left)).unwrap(), b"viejo");
        assert!(!config_path(&data).exists());
        assert!(!state_path(&data).exists());
    }
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    link_a(&f, &cloud);
    note(&f, "el build usa cargo");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    std::fs::write(data.join("memory.db-wal"), "viejo").unwrap();
    let o = restore_cli(&data, &link(&load_yes(f._dir.path())));
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(
        std::fs::read(aside(&data).join("memory.db-wal")).unwrap(),
        b"viejo"
    );
    assert_eq!(local_export(&data.join("memory.db")), local_export(&f.path));
}

// The folder's daemon may hold the memory open: the restore stops it first.
#[test]
fn a_running_daemon_is_stopped_before_the_restore() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    link_a(&f, &cloud);
    note(&f, "el build usa cargo");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    let t = short_dir();
    let data = empty_machine(&t);
    let mut daemon = clio_in(&data, Path::new("/usr/bin:/bin"))
        .env_remove("CLIO_MEMORY_NO_DAEMON")
        .env("CLIO_MEMORY_DAEMON_IDLE", "30")
        .arg("daemon")
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while !data.join("daemon.sock").exists()
        && started.elapsed() < std::time::Duration::from_secs(5)
    {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let o = restore_cli(&data, &link(&load_yes(f._dir.path())));
    let gone = daemon.wait().unwrap();
    assert!(o.status.success(), "{}", said(&o));
    assert!(gone.success(), "the daemon left on its own: {gone:?}");
    assert_eq!(local_export(&data.join("memory.db")), local_export(&f.path));
}

/// The export's lines but the header and usage, as the engine writes them.
fn export_lines(db: &Path) -> Vec<String> {
    let engine = Engine::open(db, OpenMode::ReadOnly, Arc::new(SystemClock)).unwrap();
    let mut out = Vec::new();
    engine.export(&mut out).unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with(r#"{"type":"header""#) && !l.starts_with(r#"{"type":"usage""#))
        .map(str::to_owned)
        .collect()
}

// Attack round, C1: the Worker parsed every record into JS numbers, so i64::MAX came back as
// 9223372036854776000 (the restore refused the whole cloud) and 2^53+1 as 2^53 (a different
// memory, with no warning). An import an agent can run plants either.
#[test]
fn big_integers_go_up_and_come_back_byte_for_byte() {
    let Some(cloud) = dev_cloud() else { return };
    let f = fixture();
    link_a(&f, &cloud);
    note(&f, "una nota cualquiera");
    let loose = "{\"content\":\"vale para siempre\",\"valid_to\":9223372036854775807}\n\
                 {\"content\":\"vale casi para siempre\",\"valid_to\":9007199254740993}\n";
    let s = f
        .engine
        .import_memories(
            &mut loose.as_bytes(),
            f.scope,
            f.person,
            &ImportOpts::default(),
        )
        .unwrap();
    assert_eq!(s.added, 2, "{s:?}");
    assert!(matches!(
        sync_default(f._dir.path(), 30),
        Pass::Uploaded { .. }
    ));
    let sent = export_lines(&f.path);
    assert!(sent.iter().any(|l| l.contains("9223372036854775807")));
    assert!(sent.iter().any(|l| l.contains("9007199254740993")));
    let t = tempfile::tempdir().unwrap();
    let data = empty_machine(&t);
    restore_lib(&data, &cloud, "b");
    assert_eq!(export_lines(&data.join("memory.db")), sent);
}

// Attack round, M1: a cloud whose export said `next` forever, with empty pages, kept the restore
// asking page after page with no end.
#[test]
fn an_export_that_never_ends_is_refused() {
    let cfg = Config {
        url: "https://nube.test".into(),
        token: "ab".repeat(32),
        device: String::new(),
        account: None,
        hive: false,
    };
    const HEADER: &str = r#"{"type":"header","format":"clio-memory-export","format_version":"1.1.0","schema_version":2,"exported_at":1}"#;
    fn op(id: i64) -> String {
        format!(
            r#"{{"type":"operation","id":{id},"scope":1,"kind":"Purge","memory":1,"changes":[],"actor":1,"reason":"","at":1,"reverts":null,"trace_id":null}}"#
        )
    }
    // empty pages, each one step on; then full pages past what the state says the cloud has
    for full in [false, true] {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pages = asked.clone();
        let call = move |_: &Config, _: &str, path: &str, _: Option<&str>| {
            if path == "/v1/state" {
                return Ok((
                    200,
                    r#"{"protocol":1,"writer":"a","last_op":1,"last_op_hash":"x","last_decision":0}"#
                        .to_owned(),
                ));
            }
            let n = pages.fetch_add(1, std::sync::atomic::Ordering::SeqCst) as i64;
            // where the test itself stops a restore that would ask forever
            if n > 20_000 {
                return Err("sin fin".to_owned());
            }
            let records = match (n, full) {
                (0, false) => HEADER.to_owned(),
                (_, false) => String::new(),
                (0, true) => format!("{HEADER},{}", op(1)),
                (n, true) => op(n + 1),
            };
            Ok((
                200,
                format!(
                    r#"{{"records":[{records}],"next":{{"op":{},"decision":0}}}}"#,
                    n + 1
                ),
            ))
        };
        let e = fetch(&cfg, &call).unwrap_err();
        assert!(e.contains("no se entiende"), "{e}");
        let n = asked.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            if full {
                n > 10_000 && n <= 10_010
            } else {
                n == 1
            },
            "{n} pages"
        );
    }
}
