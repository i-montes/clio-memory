#![allow(clippy::unwrap_used)] // test helpers: panicking is the failure mode

mod common;

use std::path::Path;
use std::process::{Command, Output};
use std::sync::Arc;

use clio_memory::*;
use common::*;

/// The binary, kept away from this machine's agents: `doctor` looks for them in the home and
/// the `PATH`, and here there are none.
fn isolated(cmd: &mut Command) -> &mut Command {
    cmd.env("HOME", "/nonexistent/clio-memory-test-home")
        .env("PATH", "/nonexistent/clio-memory-test-path")
        .env_remove("CLIO_MEMORY_CLAUDE")
        .env_remove("CODEX_HOME")
        // tests may run inside an agent; the person's commands refuse agents, and a test is the person
        .env("CLIO_MEMORY_AGENT", "cli")
        .env_remove("CLIO_MEMORY_AS_PERSON")
        .env_remove("CLIO_MEMORY_TEMIS_URL")
        .env_remove("CLIO_MEMORY_TEMIS_TOKEN")
        // Clio's vault, which may hold the real key, lives under it.
        .env_remove("XDG_RUNTIME_DIR")
}

fn run(db: Option<&Path>, args: &[&str]) -> Output {
    run_env(db, &[], args)
}

/// `run` with extra environment, applied after the defaults.
fn run_env(db: Option<&Path>, envs: &[(&str, &str)], args: &[&str]) -> Output {
    // Tests run in parallel threads. While one thread holds an engine open, another can fork a
    // child that inherits a copy of the lock file until its `exec`; the lock then outlives the
    // first thread's `drop(engine)` for a moment. That is the harness, not the product: wait it
    // out. The only tests that want the lock error use the library, not this helper.
    for _ in 0..60 {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_clio-memory"));
        if let Some(db) = db {
            cmd.arg("--db").arg(db);
        }
        let o = isolated(&mut cmd)
            .env("USER", "tester")
            .env("CLIO_MEMORY_DATA", "/nonexistent/clio-memory-test")
            .envs(envs.iter().copied())
            .args(args)
            .output()
            .unwrap();
        let locked = o.status.code() == Some(1)
            && String::from_utf8_lossy(&o.stderr).contains("another process owns the write lock");
        if !locked {
            return o;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_clio-memory"));
    if let Some(db) = db {
        cmd.arg("--db").arg(db);
    }
    isolated(&mut cmd)
        .env("USER", "tester")
        .env("CLIO_MEMORY_DATA", "/nonexistent/clio-memory-test")
        .envs(envs.iter().copied())
        .args(args)
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8(o.stdout.clone()).unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8(o.stderr.clone()).unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

/// A scope "main" with an active memory, a quarantined one and a pending Embed job.
fn populated() -> Fixture {
    let f = fixture_with(Arc::new(HashEmbedder::new("m", 256)));
    f.engine
        .propose(prop(f.scope, f.person, "vive en Medellín"))
        .unwrap();
    quarantined(&f, "dato de fuera");
    f
}

#[test]
#[cfg_attr(windows, ignore = "fakes a Unix program, socket or path")]
fn no_command_or_unknown_command_exits_2_with_usage() {
    let f = populated();
    let o = run(None, &[]);
    assert_eq!(code(&o), 2);
    assert!(err(&o).to_lowercase().contains("usage"), "{}", err(&o));
    let o = run(Some(&f.path), &["frobnicate"]);
    assert_eq!(code(&o), 2);
    assert!(err(&o).contains("frobnicate"));
    // Without --db the shared file is used: here one that does not exist.
    let o = run(None, &["scopes"]);
    assert_eq!(code(&o), 1);
    assert!(
        err(&o).contains("/nonexistent/clio-memory-test/memory.db"),
        "{}",
        err(&o)
    );
    let o = run(Some(&f.path), &["get", "not-an-id"]);
    assert_eq!(code(&o), 2);
    let o = run(Some(&f.path), &["list"]);
    assert_eq!(code(&o), 2, "list needs a scope");
    let o = run(None, &["--help"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("clio-memory [--db PATH]") && out(&o).contains("mcp"));
}

#[test]
fn version_prints_the_crate_version() {
    // Scripts (install.sh, the release workflow) compare this line; it must not open the file.
    let dir = tempfile::tempdir().unwrap();
    for flag in ["--version", "-V"] {
        let o = Command::new(env!("CARGO_BIN_EXE_clio-memory"))
            .env("CLIO_MEMORY_DATA", dir.path())
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(code(&o), 0, "{flag}: {}", err(&o));
        assert_eq!(
            out(&o),
            format!("clio-memory {}\n", env!("CARGO_PKG_VERSION")),
            "{flag}"
        );
    }
    assert!(listing(dir.path()).is_empty());
}

#[test]
fn scopes_stats_list_get_history_review_jobs_print_what_the_library_holds() {
    let f = populated();
    let o = run(Some(&f.path), &["scopes"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("main") && out(&o).contains("es"));

    let o = run(Some(&f.path), &["stats"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("main") && out(&o).contains("operations"));

    let o = run(Some(&f.path), &["list", "main"]);
    assert!(out(&o).contains("vive en Medellín") && out(&o).contains("dato de fuera"));
    let o = run(Some(&f.path), &["list", "main", "--state", "quarantine"]);
    assert!(!out(&o).contains("Medellín") && out(&o).contains("dato de fuera"));
    let o = run(Some(&f.path), &["list", "main", "--state", "bogus"]);
    assert_eq!(code(&o), 2);

    for id in ["1", "m1"] {
        let o = run(Some(&f.path), &["get", id]);
        assert_eq!(code(&o), 0);
        assert!(out(&o).contains("vive en Medellín") && out(&o).contains("Active"));
    }
    let o = run(Some(&f.path), &["get", "99"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).to_lowercase().contains("not found"));

    let o = run(Some(&f.path), &["history", "1"]);
    assert!(out(&o).contains("Add"));

    let o = run(Some(&f.path), &["review", "main"]);
    assert!(out(&o).contains("dato de fuera") && !out(&o).contains("Medellín"));

    let o = run(Some(&f.path), &["jobs"]);
    assert!(out(&o).contains("Embed") && out(&o).contains("Pending"));
    let o = run(Some(&f.path), &["jobs", "--state", "failed"]);
    assert!(!out(&o).contains("Embed"));

    let o = run(Some(&f.path), &["list", "nope"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("unknown scope") && err(&o).contains("main"));
}

#[test]
fn json_flag_prints_valid_json() {
    let f = populated();
    let json = |args: &[&str]| -> serde_json::Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let o = run(Some(&f.path), &all);
        assert_eq!(code(&o), 0, "{args:?}: {}", err(&o));
        serde_json::from_str(&out(&o)).unwrap_or_else(|e| panic!("{args:?}: {e}: {}", out(&o)))
    };
    assert_eq!(json(&["scopes"])[0]["name"], "main");
    assert!(json(&["stats"])["file_bytes"].as_u64().unwrap() > 0);
    let doctor = json(&["doctor"]);
    assert_eq!(doctor["ok"], true);
    assert!(doctor["checks"].as_array().unwrap().len() >= 8);
    assert_eq!(json(&["list", "main"]).as_array().unwrap().len(), 2);
    assert_eq!(json(&["get", "1"])["content"], "vive en Medellín");
    assert_eq!(json(&["history", "1"]).as_array().unwrap().len(), 1);
    assert_eq!(json(&["jobs"])[0]["kind"], "Embed");
}

#[test]
fn doctor_exits_0_when_healthy_and_1_when_a_check_fails() {
    let f = populated();
    let o = run(Some(&f.path), &["doctor"]);
    assert_eq!(code(&o), 0, "{}", out(&o));
    rusqlite::Connection::open(&f.path)
        .unwrap()
        .execute("UPDATE memories SET content = 'x' WHERE id = 1", [])
        .unwrap();
    let o = run(Some(&f.path), &["doctor"]);
    assert_eq!(code(&o), 1);
    assert!(out(&o).contains("projection_matches_log") && out(&o).contains("FAIL"));
}

#[test]
fn doctor_fails_when_the_sleep_is_overdue() {
    let f = populated();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let sleep = f.path.parent().unwrap().join("sleep");
    std::fs::create_dir_all(&sleep).unwrap();
    let state = |cursor: i64| {
        std::fs::write(
            sleep.join("state.json"),
            serde_json::json!({"cursor": cursor, "rules_version": 1, "last_complete": now - 4 * 86_400 - 600})
                .to_string(),
        )
        .unwrap();
    };
    state(0);
    let o = run(Some(&f.path), &["doctor"]);
    assert_eq!(code(&o), 1, "{}", out(&o));
    assert!(
        out(&o)
            .lines()
            .any(|l| l.starts_with("FAIL sueño: no corre desde hace 4 días")),
        "{}",
        out(&o)
    );
    let j: serde_json::Value =
        serde_json::from_str(&out(&run(Some(&f.path), &["--json", "doctor"]))).unwrap();
    assert_eq!(j["ok"], false, "{j}");
    // Nothing unreviewed after the cursor: an old sleep is no failure.
    state(1_000_000);
    let o = run(Some(&f.path), &["doctor"]);
    assert_eq!(code(&o), 0, "{}", out(&o));
}

#[test]
fn doctor_fails_while_a_purged_memory_keeps_its_title() {
    let f = fixture();
    let id = f
        .engine
        .propose(Proposal {
            title: Some("Viejo título".into()),
            ..prop(f.scope, f.person, "un dato que se purgará")
        })
        .unwrap()
        .memory;
    f.engine.purge(id, f.person, "prueba").unwrap();
    let o = run(Some(&f.path), &["doctor"]);
    assert_eq!(code(&o), 0, "{}", out(&o));

    // the file as v0.9.0 left it: the title back in the snapshot of the memory's `Add`
    let conn = rusqlite::Connection::open(&f.path).unwrap();
    let (op, kind): (i64, String) = conn
        .query_row(
            "SELECT o.id, o.kind FROM operation_memories m JOIN operations o ON o.id = m.op
             WHERE m.memory = ?1 ORDER BY o.id LIMIT 1",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(kind, "Add");
    conn.execute(
        "UPDATE operations SET changes = json_set(changes, '$[0].after.title', 'Viejo título') WHERE id = ?1",
        [op],
    )
    .unwrap();
    drop(conn);

    let o = run(Some(&f.path), &["doctor"]);
    assert_eq!(code(&o), 1, "{}", out(&o));
    assert!(
        out(&o)
            .lines()
            .any(|l| l.starts_with("FAIL purged_scrubbed")),
        "{}",
        out(&o)
    );
}

#[test]
fn recall_and_context_work_without_a_model() {
    let f = populated();
    let o = run(Some(&f.path), &["recall", "main", "Medellín"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("vive en Medellín"));
    let o = run(Some(&f.path), &["recall", "main", "astronomía"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("nothing relevant"));
    let o = run(Some(&f.path), &["context", "main", "Medellín"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("vive en Medellín"));
}

#[test]
fn read_commands_work_while_another_process_holds_the_writer_lock() {
    let f = populated(); // `f.engine` keeps the writer lock for the whole test
    for args in [
        vec!["scopes"],
        vec!["list", "main"],
        vec!["recall", "main", "Medellín"],
    ] {
        let o = run(Some(&f.path), &args);
        assert_eq!(code(&o), 0, "{args:?}: {}", err(&o));
    }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| !n.ends_with("-wal") && !n.ends_with("-shm"))
        .collect();
    names.sort();
    names
}

#[test]
fn read_commands_never_write() {
    let f = populated();
    let (path, clock) = (f.path.clone(), f.clock.clone());
    let jobs_before = job_rows(&path);
    let dir = path.parent().unwrap().to_owned();
    drop(f.engine);
    let bytes = std::fs::read(&path).unwrap();
    let names = listing(&dir);
    for args in [
        vec!["recall", "main", "Medellín"],
        vec!["context", "main", "Medellín"],
        vec!["list", "main"],
        vec!["stats"],
        vec!["doctor"],
    ] {
        let o = run(Some(&path), &args);
        assert_eq!(code(&o), 0, "{args:?}: {}", err(&o));
    }
    // SQLite itself keeps `-wal`/`-shm` next to a WAL database while someone reads it; `listing`
    // leaves those out, and the main file and every other name must be untouched
    assert_eq!(std::fs::read(&path).unwrap(), bytes, "the file changed");
    assert_eq!(listing(&dir), names, "files appeared or vanished");
    assert_eq!(job_rows(&path), jobs_before, "a job was queued");
    let _ = clock;
}

#[test]
fn missing_database_is_a_clear_error_and_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("none.db");
    let o = run(Some(&db), &["scopes"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).to_lowercase().contains("not found"), "{}", err(&o));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

// S-25: whoever can register a person can promote; the command line has no way to do it
#[test]
fn the_cli_has_no_way_to_register_actors_create_scopes_or_set_retention() {
    let f = populated();
    for word in [
        "register-actor",
        "register_actor",
        "create-scope",
        "create_scope",
        "set-retention",
        "set_retention",
        "retention",
    ] {
        let o = run(Some(&f.path), &[word, "x"]);
        assert_eq!(code(&o), 2, "{word} should be an unknown command");
    }
}

#[cfg(not(any(feature = "model2vec", feature = "granite")))]
#[test]
fn the_model_flag_needs_a_model_feature() {
    let f = populated();
    let o = run(
        Some(&f.path),
        &["--model", "/nowhere", "recall", "main", "x"],
    );
    assert_eq!(code(&o), 2);
    assert!(err(&o).contains("model2vec"));
}

#[cfg(feature = "granite")]
#[test]
fn the_model_flag_takes_a_granite_folder() {
    let Some(dir) = std::env::var_os("CLIO_MEMORY_GRANITE_DIR") else {
        eprintln!("skipped: CLIO_MEMORY_GRANITE_DIR is not set");
        return;
    };
    let f = populated();
    let o = run(
        Some(&f.path),
        &["--model", dir.to_str().unwrap(), "recall", "main", "x"],
    );
    assert_eq!(code(&o), 0, "{}", err(&o));
}

#[test]
fn terminal_escapes_in_memories_are_not_printed_raw() {
    let f = populated();
    f.engine
        .propose(prop(
            f.scope,
            f.person,
            "hola \u{1b}[31mrojo\u{1b}[0m amigo\r",
        ))
        .unwrap();
    for args in [
        vec!["list", "main"],
        vec!["get", "3"],
        vec!["recall", "main", "rojo"],
        vec!["context", "main", "rojo"],
        vec!["history", "3"],
    ] {
        let o = run(Some(&f.path), &args);
        assert_eq!(code(&o), 0, "{args:?}: {}", err(&o));
        assert!(!o.stdout.contains(&0x1b), "{args:?} printed a raw ESC");
        assert!(!o.stdout.contains(&b'\r'), "{args:?} printed a raw CR");
    }
    let o = run(Some(&f.path), &["list", "main"]);
    assert!(out(&o).contains("rojo"), "the text itself still shows");
    // JSON escapes control characters on its own
    let o = run(Some(&f.path), &["--json", "get", "3"]);
    assert!(!o.stdout.contains(&0x1b));
}

// ---- write commands ----

/// `populated()` with the engine closed, so the CLI can take the writer lock.
/// Memory 1 is active, memory 2 is quarantined; operations 1 and 2 added them, 3 forgot memory 2.
fn closed() -> (tempfile::TempDir, std::path::PathBuf) {
    let Fixture {
        engine, path, _dir, ..
    } = populated();
    drop(engine);
    (_dir, path)
}

fn state_of(db: &Path, id: &str) -> String {
    let o = run(Some(db), &["--json", "get", id]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    serde_json::from_str::<serde_json::Value>(&out(&o)).unwrap()["state"]
        .as_str()
        .unwrap()
        .to_string()
}

// S-25: promote, archive and revert are done by a person actor, and are in the history under that name
#[test]
fn promote_archive_revert_work_as_a_person() {
    let (_dir, db) = closed();
    let o = run(Some(&db), &["promote", "2"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(state_of(&db, "2"), "Active");
    let o = run(Some(&db), &["history", "m2"]);
    assert!(
        out(&o).contains("Promote") && out(&o).contains("cli:tester"),
        "{}",
        out(&o)
    );

    let o = run(Some(&db), &["archive", "1"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(state_of(&db, "1"), "Archived");
    // operations 1 and 2 were the adds, 3 the forget, 4 the promote, 5 the archive
    let o = run(Some(&db), &["revert", "5"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(state_of(&db, "1"), "Active");

    assert_eq!(
        code(&run(Some(&db), &["promote", "1"])),
        1,
        "already active"
    );
    assert_eq!(code(&run(Some(&db), &["revert", "999"])), 1);
    assert_eq!(code(&run(Some(&db), &["revert", "x"])), 2);
}

#[test]
fn feedback_through_the_cli_can_flag_a_memory() {
    let (_dir, db) = closed();
    let o = run(Some(&db), &["feedback", "1", "useful"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("0.60"), "{}", out(&o));
    for _ in 0..3 {
        assert_eq!(code(&run(Some(&db), &["feedback", "1", "wrong"])), 0);
    }
    assert_eq!(state_of(&db, "1"), "Quarantine");
    assert!(out(&run(Some(&db), &["history", "1"])).contains("Flag"));
    assert_eq!(
        code(&run(Some(&db), &["feedback", "1", "wrong"])),
        1,
        "not active any more"
    );
    assert_eq!(code(&run(Some(&db), &["feedback", "1", "meh"])), 2);
}

fn job_states(db: &Path) -> Vec<(String, String)> {
    job_rows(db)
}

#[test]
fn run_jobs_applies_queued_work_and_leaves_heavy_jobs_unless_asked() {
    let f = fixture(); // no embedder, so no Embed jobs
    f.engine
        .propose(prop(f.scope, f.person, "vive en Medellín"))
        .unwrap();
    f.engine
        .recall(f.scope, "Medellín", &RecallOpts::default())
        .unwrap(); // queues a Touch
    f.engine.enqueue_vacuum().unwrap();
    let (path, _dir) = (f.path.clone(), f._dir);
    drop(f.engine);

    let o = run(Some(&path), &["run-jobs"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(
        out(&o).contains("done 1") && out(&o).contains("skipped heavy 1"),
        "{}",
        out(&o)
    );
    assert!(job_states(&path).contains(&("Touch".into(), "Done".into())));
    assert!(job_states(&path).contains(&("Vacuum".into(), "Pending".into())));

    let o = run(Some(&path), &["run-jobs", "--heavy"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(job_states(&path).contains(&("Vacuum".into(), "Done".into())));
}

#[test]
fn run_jobs_will_not_fail_embed_jobs_it_cannot_run() {
    let (_dir, db) = closed(); // an embedder queued an Embed job; the CLI has no model
    let o = run(Some(&db), &["run-jobs"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("--model"), "{}", err(&o));
    assert_eq!(
        job_states(&db),
        [("Embed".to_string(), "Pending".to_string())]
    );
}

// S-23: a backup made from the command line is 0600 and never overwrites
#[test]
#[cfg(unix)]
fn backup_creates_a_private_copy_that_opens() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let (dir, db) = closed(); // has a pending Embed job the backup must not run
    let copy = dir.path().join("copy.db");
    let o = run(Some(&db), &["backup", copy.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(
        std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(code(&run(Some(&copy), &["doctor"])), 0);
    assert!(out(&run(Some(&copy), &["list", "main"])).contains("vive en Medellín"));
    assert_eq!(
        job_states(&db),
        [
            ("Embed".to_string(), "Pending".to_string()),
            ("Backup".to_string(), "Done".to_string()),
        ]
    );

    // never over an existing file, and without leaving a failed job behind
    let o = run(Some(&db), &["backup", copy.to_str().unwrap()]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("overwrite"), "{}", err(&o));
    assert!(out(&run(Some(&db), &["jobs", "--state", "failed"])).is_empty());
}

// S-23: an export made from the command line is 0600
#[test]
#[cfg(unix)]
fn export_then_import_through_the_cli_round_trips() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let (dir, db) = closed();
    let dump = dir.path().join("dump.jsonl");
    let o = run(Some(&db), &["export", dump.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(
        std::fs::metadata(&dump).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let restored = dir.path().join("restored.db");
    let o = run(Some(&restored), &["import", dump.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(code(&run(Some(&restored), &["doctor"])), 0);
    assert_eq!(
        out(&run(Some(&restored), &["list", "main"])),
        out(&run(Some(&db), &["list", "main"]))
    );
    // exporting the restored file gives the same lines (only the header carries a time)
    let again = dir.path().join("again.jsonl");
    assert_eq!(
        code(&run(Some(&restored), &["export", again.to_str().unwrap()])),
        0
    );
    let body = |p: &Path| -> Vec<String> {
        std::fs::read_to_string(p)
            .unwrap()
            .lines()
            .skip(1)
            .map(String::from)
            .collect()
    };
    assert_eq!(body(&dump), body(&again));
    // importing again is refused: the file has data now
    let o = run(Some(&restored), &["import", dump.to_str().unwrap()]);
    assert_eq!(code(&o), 1);
}

#[test]
fn export_refuses_to_overwrite() {
    let (dir, db) = closed();
    let dump = dir.path().join("dump.jsonl");
    std::fs::write(&dump, "precious").unwrap();
    let o = run(Some(&db), &["export", dump.to_str().unwrap()]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("overwrite"), "{}", err(&o));
    assert_eq!(std::fs::read_to_string(&dump).unwrap(), "precious");
}

#[test]
fn import_memories_reports_rejected_lines_and_exits_1() {
    let (dir, db) = closed();
    let file = dir.path().join("loose.jsonl");
    std::fs::write(
        &file,
        "{\"content\":\"usa Rust\"}\nthis is not json\n{\"content\":\"tiene un perro\"}\n",
    )
    .unwrap();
    let o = run(
        Some(&db),
        &["import-memories", "main", file.to_str().unwrap()],
    );
    assert_eq!(code(&o), 1, "{}", err(&o));
    assert!(out(&o).contains("line 2"), "{}", out(&o));
    assert!(
        out(&o).contains("read 3") && out(&o).contains("added 2"),
        "{}",
        out(&o)
    );
    let list = out(&run(Some(&db), &["list", "main", "--state", "active"]));
    assert!(list.contains("usa Rust") && list.contains("tiene un perro"));
    let actors = out(&run(Some(&db), &["--json", "stats"]));
    assert!(!actors.is_empty());

    // a clean file exits 0; --origin user vouches for it
    std::fs::write(&file, "{\"content\":\"es zurdo\"}\n").unwrap();
    let o = run(
        Some(&db),
        &[
            "import-memories",
            "main",
            file.to_str().unwrap(),
            "--origin",
            "user",
        ],
    );
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("added 1"), "{}", out(&o));
    assert_eq!(
        code(&run(
            Some(&db),
            &[
                "import-memories",
                "main",
                file.to_str().unwrap(),
                "--origin",
                "bogus"
            ]
        )),
        2
    );
    assert_eq!(
        code(&run(
            Some(&db),
            &["import-memories", "nope", file.to_str().unwrap()]
        )),
        1
    );
}

#[test]
fn write_commands_fail_clearly_while_another_process_holds_the_writer_lock() {
    let f = populated(); // keeps the writer lock
    for args in [
        vec!["promote", "2"],
        vec!["run-jobs"],
        vec!["feedback", "1", "useful"],
    ] {
        let o = run(Some(&f.path), &args);
        assert_eq!(code(&o), 1, "{args:?}");
        assert!(err(&o).contains("lock"), "{args:?}: {}", err(&o));
    }
    // reading is still fine, and so is exporting (it only reads)
    let dump = f.path.with_file_name("dump.jsonl");
    assert_eq!(
        code(&run(Some(&f.path), &["export", dump.to_str().unwrap()])),
        0
    );
}

#[test]
fn write_commands_do_not_create_a_missing_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("none.db");
    let o = run(Some(&db), &["promote", "1"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).to_lowercase().contains("not found"), "{}", err(&o));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn actor_flag_must_name_a_person() {
    let (_dir, db) = closed();
    let o = run(Some(&db), &["--actor", "bot", "promote", "2"]); // "bot" is an agent
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("person"), "{}", err(&o));
    assert_eq!(state_of(&db, "2"), "Quarantine");
    // an unknown name becomes a person
    let o = run(Some(&db), &["--actor", "marta", "promote", "2"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&run(Some(&db), &["history", "2"])).contains("marta"));
}

#[test]
fn the_default_actor_is_created_once_and_reused() {
    let (_dir, db) = closed();
    for _ in 0..2 {
        assert_eq!(code(&run(Some(&db), &["feedback", "1", "useful"])), 0);
    }
    let named = |like: &str| -> i64 {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM actors WHERE name = ?1", [like], |r| {
                r.get(0)
            })
            .unwrap()
    };
    assert_eq!(named("cli:tester"), 1);
    // without $USER the name falls back to "unknown"
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_clio-memory"));
    let o = isolated(&mut cmd)
        .env_remove("USER")
        .arg("--db")
        .arg(&db)
        .args(["feedback", "1", "useful"])
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(named("cli:unknown"), 1);
}

#[test]
fn a_failed_import_into_a_new_file_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad.jsonl");
    std::fs::write(&bad, "this is not an export\n").unwrap();
    let db = dir.path().join("new.db");
    let o = run(Some(&db), &["import", bad.to_str().unwrap()]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("import rejected"), "{}", err(&o));
    let left: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["bad.jsonl"]);
    // a missing input file is the same: no database appears
    let o = run(
        Some(&db),
        &["import", dir.path().join("nope").to_str().unwrap()],
    );
    assert_eq!(code(&o), 1);
    assert!(!db.exists());
}

// ---- fixes from the final review ----

#[test]
fn backup_that_could_not_happen_is_not_reported_as_written() {
    let (dir, db) = closed();
    let copy = dir.path().join("copy.db");
    // a directory where the temporary file should go: an error no retry would fix quickly
    std::fs::create_dir(dir.path().join("copy.db.tmp")).unwrap();
    let o = run(Some(&db), &["backup", copy.to_str().unwrap()]);
    assert_eq!(code(&o), 1, "{}", out(&o));
    assert!(!out(&o).contains("backup written"), "{}", out(&o));
    assert!(!copy.exists());
    assert!(err(&o).to_lowercase().contains("backup"), "{}", err(&o));
}

#[test]
fn run_jobs_sees_a_waiting_embed_job_under_a_thousand_newer_ones() {
    let (_dir, db) = closed(); // one Embed job, queued first
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("BEGIN").unwrap();
    for _ in 0..1001 {
        conn.execute(
            "INSERT INTO jobs(kind, payload, priority, state, run_after, created_at)
             VALUES ('Touch', '{\"ids\":[1],\"at\":1}', 5, 'Pending', 0, 1)",
            [],
        )
        .unwrap();
    }
    conn.execute_batch("COMMIT").unwrap();
    drop(conn);
    let o = run(Some(&db), &["run-jobs"]);
    assert_eq!(code(&o), 1, "{}", out(&o));
    assert!(err(&o).contains("--model"), "{}", err(&o));
    assert!(job_states(&db).contains(&("Embed".to_string(), "Pending".to_string())));
}

#[test]
fn run_jobs_exits_1_when_a_job_failed() {
    let f = fixture(); // no embedder: no Embed jobs
    let taken = f.path.with_file_name("taken.db");
    std::fs::write(&taken, "x").unwrap();
    f.engine.enqueue_backup(&taken).unwrap(); // the destination exists: fails for good
    let (path, _dir) = (f.path.clone(), f._dir);
    drop(f.engine);
    let o = run(Some(&path), &["run-jobs", "--heavy"]);
    assert_eq!(code(&o), 1, "{}", out(&o));
    assert!(out(&o).contains("failed 1"), "{}", out(&o));
}

/// A new file with one scope, made through the library: the CLI cannot do it (S-25).
fn new_db_with_scope(dir: &Path) -> std::path::PathBuf {
    let db = dir.join("new.db");
    let engine = Engine::open(&db, OpenMode::ReadWrite, Arc::new(SystemClock)).unwrap();
    engine.create_scope("work", "es").unwrap();
    db
}

#[test]
fn remember_writes_through_the_normal_rules() {
    let dir = tempfile::tempdir().unwrap();
    let db = new_db_with_scope(dir.path());
    let o = run(
        Some(&db),
        &[
            "remember",
            "work",
            "vive",
            "en",
            "Medellín",
            "--topic",
            "ciudad",
        ],
    );
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("Add"), "{}", out(&o));
    let o = run(Some(&db), &["remember", "work", "vive en Medellín"]);
    assert!(out(&o).contains("Noop"), "same content twice: {}", out(&o));
    let listed = out(&run(Some(&db), &["list", "work", "--state", "active"]));
    assert!(listed.contains("Medellín"), "{listed}");
    assert!(out(&run(Some(&db), &["recall", "work", "Medellín"])).contains("Medellín"));
}

#[test]
fn remember_as_an_agent_goes_through_the_agent_rules() {
    let dir = tempfile::tempdir().unwrap();
    let db = new_db_with_scope(dir.path());
    let o = run(
        Some(&db),
        &[
            "--actor",
            "claude",
            "remember",
            "work",
            "el CLI no crea ámbitos",
            "--kind",
            "episodic",
        ],
    );
    assert_eq!(code(&o), 0, "{}", err(&o));
    let got = out(&run(Some(&db), &["get", "1"]));
    assert!(got.contains("Agent") && got.contains("Episodic"), "{got}");
}

#[test]
fn remember_needs_an_existing_scope_and_file() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("x.db");
    let o = run(Some(&db), &["remember", "work", "algo"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("database not found"), "{}", err(&o));
    assert!(!db.exists(), "remember must not create the file");
    let db = new_db_with_scope(dir.path());
    let o = run(Some(&db), &["remember", "otro", "algo"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("unknown scope"), "{}", err(&o));
    let o = run(Some(&db), &["remember", "work", "algo", "--kind", "raro"]);
    assert_eq!(code(&o), 2);
}

// S-25: purge is for a person, asks first, and leaves a tombstone that `get` and `history` show
#[test]
fn purge_needs_confirmation_a_person_and_leaves_a_tombstone() {
    let (_dir, db) = closed();
    // no terminal and no --yes: refused, nothing erased
    let o = run(Some(&db), &["purge", "1"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("--yes"), "{}", err(&o));
    assert_eq!(state_of(&db, "1"), "Active");
    // an agent cannot (the actor "bot" is an agent)
    let o = run(Some(&db), &["--actor", "bot", "purge", "1", "--yes"]);
    assert_eq!(code(&o), 1);
    assert_eq!(state_of(&db, "1"), "Active");

    let o = run(Some(&db), &["purge", "m1", "--yes", "--reason", "pedido"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o).lines().count(), 1, "{}", out(&o));
    assert!(out(&o).contains("purged m1 (op "), "{}", out(&o));

    let got = out(&run(Some(&db), &["get", "1"]));
    assert!(got.contains("Purged") && got.contains("pedido"), "{got}");
    assert!(!got.contains("Medell"), "{got}");
    let json = out(&run(Some(&db), &["--json", "get", "1"]));
    assert!(json.contains("\"reason\":\"pedido\"") && !json.contains("Medell"));
    let hist = out(&run(Some(&db), &["history", "1"]));
    assert!(hist.contains("Purge") && !hist.contains("Medell"), "{hist}");
    let hist = out(&run(Some(&db), &["--json", "history", "1"]));
    assert!(!hist.contains("Medell"), "{hist}");
    assert!(!dump_all(&db).contains("Medell"));

    let o = run(Some(&db), &["purge", "1", "--yes"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("already purged"), "{}", err(&o));
    let o = run(Some(&db), &["purge", "99", "--yes"]);
    assert!(err(&o).contains("does not exist"), "{}", err(&o));
    assert_eq!(code(&run(Some(&db), &["get", "99"])), 1);
    assert_eq!(code(&run(Some(&db), &["doctor"])), 0);
    assert_eq!(code(&run(Some(&db), &["purge"])), 2);
}

const REFUSAL: &str = "esta orden es de la persona: córrela tú en una terminal (o pon CLIO_MEMORY_AS_PERSON=1 si eres tú quien la corre desde un agente)";
const CODEX: [(&str, &str); 1] = [("CLIO_MEMORY_AGENT", "codex")];

#[test]
fn an_agent_cannot_purge() {
    let (_dir, db) = closed();
    let o = run_env(Some(&db), &CODEX, &["purge", "1", "--yes"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains(REFUSAL), "{}", err(&o));
    assert_eq!(state_of(&db, "1"), "Active");
    // the other commands of the list refuse too, whatever else they take
    for args in [
        &["promote", "1"][..],
        &["archive", "1"],
        &["revert", "1"],
        &["feedback", "1", "useful"],
        &["import", "/nonexistent/export"],
        &[
            "import-memories",
            "main",
            "/nonexistent/x",
            "--origin",
            "user",
        ],
    ] {
        let o = run_env(Some(&db), &CODEX, args);
        assert_eq!(
            (code(&o), err(&o).contains(REFUSAL)),
            (1, true),
            "{args:?}: {}",
            err(&o)
        );
    }
    // import-memories with any other origin is not the person's authority: it gets past the guard
    let o = run_env(
        Some(&db),
        &CODEX,
        &["import-memories", "main", "/nonexistent/x"],
    );
    assert!(!err(&o).contains(REFUSAL), "{}", err(&o));
}

#[test]
#[cfg(unix)]
fn an_agent_cannot_uninstall_the_data() {
    let m = machine();
    // Isolated like `Machine::run`: should the guard fail, nothing real is uninstalled.
    let o = Command::new(env!("CARGO_BIN_EXE_clio-memory"))
        .env("HOME", &m.home)
        .env("PATH", &m.bin)
        .env("CLIO_MEMORY_DATA", &m.data)
        .env_remove("CLIO_MEMORY_CLAUDE")
        .env_remove("CLIO_MEMORY_BIN_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CLIO_MEMORY_AS_PERSON")
        .env("CLIO_MEMORY_AGENT", "codex")
        .args(["uninstall", "--data", "--yes"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains(REFUSAL), "{}", err(&o));
    assert!(m.data.exists(), "a refusal changes nothing");
}

#[test]
fn an_agent_cannot_write_as_the_person() {
    let (_dir, db) = closed();
    let o = run_env(Some(&db), &CODEX, &["remember", "main", "soy la persona"]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains(REFUSAL), "{}", err(&o));
    let o = run_env(
        Some(&db),
        &CODEX,
        &["--actor", "mcp:codex", "remember", "main", "soy un agente"],
    );
    assert_eq!(code(&o), 0, "{}", err(&o));
}

#[test]
fn the_person_can_say_it_is_them() {
    let (_dir, db) = closed();
    let env = [
        ("CLIO_MEMORY_AGENT", "codex"),
        ("CLIO_MEMORY_AS_PERSON", "1"),
    ];
    let o = run_env(Some(&db), &env, &["remember", "main", "soy la persona"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    let o = run_env(Some(&db), &env, &["purge", "1", "--yes"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
}

#[test]
fn reading_commands_are_not_stopped() {
    let (_dir, db) = closed();
    let dump = tempfile::tempdir().unwrap();
    let export = dump.path().join("out.jsonl");
    let export = export.to_str().unwrap();
    for args in [
        &["list", "main"][..],
        &["get", "1"],
        &["stats"],
        &["doctor"],
        &["export", export],
    ] {
        let o = run_env(Some(&db), &CODEX, args);
        assert_eq!(code(&o), 0, "{args:?}: {}", err(&o));
    }
    // a command that opens the file read-write but is nobody's authority is not stopped either
    let copy = dump.path().join("copy.db");
    let o = run_env(Some(&db), &CODEX, &["backup", copy.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", err(&o));
}

#[test]
fn from_a_plain_shell_nothing_changes() {
    // the helper says `cli` by default: the person's commands run as they always did
    let (_dir, db) = closed();
    assert_eq!(code(&run(Some(&db), &["remember", "main", "a mano"])), 0);
    assert_eq!(code(&run(Some(&db), &["purge", "1", "--yes"])), 0);
}

#[test]
fn without_db_the_default_file_is_used() {
    let dir = tempfile::tempdir().unwrap();
    {
        let e = Engine::open(
            &dir.path().join("memory.db"),
            OpenMode::ReadWrite,
            Arc::new(SystemClock),
        )
        .unwrap();
        e.create_scope("main", "es").unwrap();
    }
    let o = Command::new(env!("CARGO_BIN_EXE_clio-memory"))
        .env("CLIO_MEMORY_DATA", dir.path())
        .arg("scopes")
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("main"), "{}", out(&o));
}

#[test]
#[cfg(unix)]
fn without_home_or_clio_memory_data_nothing_is_created_in_the_current_folder() {
    let dir = tempfile::tempdir().unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_clio-memory"))
        .env_remove("HOME")
        .env_remove("CLIO_MEMORY_DATA")
        .current_dir(dir.path())
        .arg("mcp")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert!(err(&o).contains("CLIO_MEMORY_DATA"), "{}", err(&o));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

// ---- the agents: `uninstall` and the agent lines of `doctor` ----

/// A machine for the agents' commands: a temporary home, a `PATH` with only `bin` (a fake
/// `systemctl` there, so the real one is never touched), and the memory in `data`.
struct Machine {
    _t: tempfile::TempDir,
    home: std::path::PathBuf,
    bin: std::path::PathBuf,
    data: std::path::PathBuf,
    /// This binary as it sees itself: what its MCP entries point at.
    exe: std::path::PathBuf,
}

#[cfg(unix)]
fn machine() -> Machine {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let t = short_dir();
    let home = t.path().join("home");
    let bin = t.path().join("bin");
    let data = t.path().join("data");
    for d in [&home, &bin, &data] {
        std::fs::create_dir_all(d).unwrap();
    }
    let systemctl = bin.join("systemctl");
    std::fs::write(&systemctl, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    {
        let e = Engine::open(
            &data.join("memory.db"),
            OpenMode::ReadWrite,
            Arc::new(SystemClock),
        )
        .unwrap();
        e.create_scope("main", "es").unwrap();
    }
    let exe = std::fs::canonicalize(env!("CARGO_BIN_EXE_clio-memory")).unwrap();
    Machine {
        _t: t,
        home,
        bin,
        data,
        exe,
    }
}

impl Machine {
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_clio-memory"))
            .env("HOME", &self.home)
            .env("PATH", &self.bin)
            .env("CLIO_MEMORY_DATA", &self.data)
            .env_remove("CLIO_MEMORY_CLAUDE")
            .env_remove("CLIO_MEMORY_BIN_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            // a test is the person, even when the tests run inside an agent
            .env("CLIO_MEMORY_AGENT", "cli")
            .env_remove("CLIO_MEMORY_AS_PERSON")
            .env_remove("CLIO_MEMORY_TEMIS_URL")
            .env_remove("CLIO_MEMORY_TEMIS_TOKEN")
            // Clio's vault, which may hold the real key, lives under it.
            .env_remove("XDG_RUNTIME_DIR")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    /// OpenCode connected to this binary, with its skill.
    fn opencode_connected(&self) -> std::path::PathBuf {
        let config = self.home.join(".config/opencode/opencode.json");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(
            &config,
            serde_json::json!({"mcp": {"clio-memory": {"type": "local", "command": [self.exe, "mcp"], "enabled": true}}})
                .to_string(),
        )
        .unwrap();
        let skill = self
            .home
            .join(".config/opencode/skills/clio-memory/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, clio_memory::setup::SKILL).unwrap();
        config
    }
}

#[test]
#[cfg(unix)]
fn uninstall_data_needs_yes_without_tty() {
    let m = machine();
    let config = m.opencode_connected();
    let before = std::fs::read(&config).unwrap();
    let o = m.run(&["uninstall", "--data"]);
    assert!(matches!(code(&o), 1 | 2), "{}", err(&o));
    assert!(err(&o).contains("--yes"), "{}", err(&o));
    assert!(
        m.data.join("memory.db").is_file(),
        "the memory is still there"
    );
    assert_eq!(std::fs::read(&config).unwrap(), before, "nothing was done");
}

#[test]
#[cfg(unix)]
fn uninstall_with_data_and_yes_takes_everything_out() {
    let m = machine();
    let config = m.opencode_connected();
    let models = m.home.join(".cache/clio-models/potion-multilingual-128M");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("model.safetensors"), "pesos").unwrap();
    // Temis's URL and token are the memory's too: they go with it
    std::fs::write(m.data.join("temis.json"), "{}").unwrap();
    let o = m.run(&["uninstall", "--data", "--models", "--yes"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(!m.data.join("memory.db").exists(), "{}", out(&o));
    assert!(!m.data.join("temis.json").exists(), "{}", out(&o));
    assert!(m.data.is_dir(), "the folder itself stays");
    assert!(!m.home.join(".cache/clio-models").exists());
    assert!(m.home.is_dir());
    let left: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert!(left.get("mcp").is_none(), "{left}");
    assert!(!m.home.join(".config/opencode/skills/clio-memory").exists());
    assert!(out(&o).contains("✔ OpenCode"), "{}", out(&o));
    // The models were Clio's too: the line says so.
    assert!(
        out(&o)
            .lines()
            .any(|l| l.contains("modelos borrados") && l.contains("también eran de Clio")),
        "{}",
        out(&o)
    );
}

#[test]
#[cfg(unix)]
fn uninstall_without_data_keeps_the_memory_and_takes_the_agents_listed() {
    let m = machine();
    let config = m.opencode_connected();
    let o = m.run(&["uninstall", "--agents", "antigravity"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(
        std::fs::read_to_string(&config)
            .unwrap()
            .contains("clio-memory")
    );
    let o = m.run(&["uninstall", "--agents", "opencode,antigravity"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(
        !std::fs::read_to_string(&config)
            .unwrap()
            .contains("clio-memory")
    );
    assert!(m.data.join("memory.db").is_file());
    let o = m.run(&["uninstall", "--agents", "vscode"]);
    assert_eq!(code(&o), 2);
    assert!(err(&o).contains("vscode"), "{}", err(&o));
}

#[test]
#[cfg(unix)]
fn doctor_lists_agents() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let m = machine();
    m.opencode_connected();
    // Gemini CLI is there, not connected; Antigravity points at an older binary.
    let gemini = m.bin.join("gemini");
    std::fs::write(&gemini, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&gemini, std::fs::Permissions::from_mode(0o755)).unwrap();
    let old = m.home.join(".cargo/bin/clio-memory");
    let antigravity = m.home.join(".gemini/config/mcp_config.json");
    std::fs::create_dir_all(antigravity.parent().unwrap()).unwrap();
    std::fs::write(
        &antigravity,
        serde_json::json!({"mcpServers": {"clio-memory": {"command": old, "args": ["mcp"]}}})
            .to_string(),
    )
    .unwrap();
    let o = m.run(&["doctor"]);
    let text = out(&o);
    assert_eq!(code(&o), 1, "{text}");
    assert!(
        text.contains("ok   agente opencode: conectado (MCP)\n"),
        "{text}"
    );
    assert!(
        text.contains("--   agente gemini: no conectado\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "FAIL agente antigravity: el MCP apunta a {}\n",
            old.display()
        )),
        "{text}"
    );
    assert!(!text.contains("agente claude-code"), "{text}");
    // The agent lines come after the checks.
    assert!(
        text.find("ok   agente").unwrap() > text.find("info sueño").unwrap(),
        "{text}"
    );
    // Only FAIL changes the exit code.
    std::fs::remove_file(&antigravity).unwrap();
    let o = m.run(&["doctor"]);
    assert_eq!(code(&o), 0, "{}", out(&o));
    let o = m.run(&["--json", "doctor"]);
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["agents"][0]["agent"], "opencode");
    assert_eq!(v["agents"][0]["ok"], true);
}

#[test]
#[cfg(unix)]
fn uninstall_data_deletes_only_the_memorys_files() {
    let m = machine();
    // The memory's own files, and its sleep's folder...
    let ours = [
        "memory.db-wal",
        "memory.db-shm",
        "memory.db.lock",
        "memory.db.sleep.lock",
    ];
    for name in ours {
        std::fs::write(m.data.join(name), "de la memoria").unwrap();
    }
    std::fs::create_dir_all(m.data.join("sleep")).unwrap();
    std::fs::write(m.data.join("sleep/state.json"), "{}").unwrap();
    // ...beside what Clio keeps in the same folder.
    let foreign = [
        ("vault.bin", &b"\x00secreto\xff"[..]),
        ("runs/x", b"una corrida"),
        ("projects.json", b"{\"p\": 1}"),
    ];
    for (name, bytes) in foreign {
        let p = m.data.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
    let o = m.run(&["uninstall", "--data", "--yes"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(!m.data.join("memory.db").exists(), "{}", out(&o));
    for name in ours {
        assert!(!m.data.join(name).exists(), "{name}");
    }
    assert!(!m.data.join("sleep").exists());
    for (name, bytes) in foreign {
        assert_eq!(std::fs::read(m.data.join(name)).unwrap(), bytes, "{name}");
    }
}

// ---- `setup` with no subcommand: without a terminal, the plain lines ----

/// A setup run on `m`: the fake agents in `m.bin` (on the `PATH`, with links to the few system
/// tools the fakes use), Codex's home in the temporary folder, fake `systemctl` and `launchctl`
/// for the sleep, and `CLIO_MEMORY_CLAUDE` at a fake `claude` when `claude` is given (else Claude
/// Code is nowhere: the `PATH` is only `m.bin`).
#[cfg(unix)]
fn setup_on(m: &Machine, claude: Option<&Path>, args: &[&str]) -> Output {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    for tool in ["cat", "grep", "rm", "mkdir", "dirname"] {
        let link = m.bin.join(tool);
        if let Some(real) = ["/usr/bin", "/bin"]
            .iter()
            .map(|d| Path::new(d).join(tool))
            .find(|p| p.is_file())
            .filter(|_| !link.exists())
        {
            std::os::unix::fs::symlink(real, link).unwrap();
        }
    }
    let launchctl = m.bin.join("launchctl");
    if !launchctl.exists() {
        std::fs::write(&launchctl, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&launchctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let codex_home = m.home.join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_clio-memory"));
    cmd.env("HOME", &m.home)
        .env("PATH", &m.bin)
        .env("CLIO_MEMORY_DATA", &m.data)
        .env("CODEX_HOME", &codex_home)
        .env("SHELL", "/bin/bash")
        .env_remove("CLIO_MEMORY_BIN_DIR")
        .env_remove("CLIO_MEMORY_CLAUDE")
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CLIO_MEMORY_AGENT");
    if let Some(claude) = claude {
        cmd.env("CLIO_MEMORY_CLAUDE", claude);
    }
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

#[test]
#[cfg(unix)]
fn setup_yes_connects_found_agents() {
    let m = machine();
    fakes::fake_codex(&m.bin, false);
    fakes::fake_gemini(&m.bin, &m.home);
    let o = setup_on(&m, None, &["setup", "--yes", "--model", "none"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(text.contains("✓ Codex · "), "{text}");
    assert!(text.contains("✓ Gemini CLI · "), "{text}");
    assert!(
        text.contains("Listo. Abre Codex y Gemini CLI: la memoria ya está ahí."),
        "{text}"
    );
    assert!(fakes::codex_registry(&m.home.join(".codex")).is_file());
    // Line-based: no carriage returns, no escapes.
    assert!(!text.contains('\r') && !text.contains('\u{1b}'), "{text:?}");
}

#[test]
#[cfg(unix)]
fn setup_agents_flag_only_adds() {
    let m = machine();
    let fakes_dir = m.home.parent().unwrap().join("claude-bin");
    let claude = fakes::fake_claude_mcp(&fakes_dir);
    fakes::fake_codex(&m.bin, false);
    let o = setup_on(
        &m,
        Some(&claude),
        &[
            "setup",
            "--yes",
            "--agents",
            "claude-code",
            "--model",
            "none",
            "--mode",
            "mcp",
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(fakes::claude_registry(&fakes_dir).is_file(), "{}", out(&o));
    let o = setup_on(
        &m,
        Some(&claude),
        &["setup", "--yes", "--agents", "codex", "--model", "none"],
    );
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(fakes::claude_registry(&fakes_dir).is_file(), "{text}");
    assert!(
        !fakes::calls(&fakes_dir, "claude")
            .iter()
            .any(|c| c.get(1).is_some_and(|a| a == "remove")),
        "Claude Code was disconnected: {text}"
    );
    assert!(
        text.contains("Listo. Abre Claude Code y Codex: la memoria ya está ahí."),
        "{text}"
    );
}

#[test]
#[cfg(unix)]
fn setup_unknown_agent_is_usage_error() {
    let m = machine();
    let o = setup_on(&m, None, &["setup", "--yes", "--agents", "cursor"]);
    assert_eq!(code(&o), 2, "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("claude-code, opencode, codex, gemini, antigravity"),
        "{}",
        err(&o)
    );
    assert!(err(&o).contains("cursor"), "{}", err(&o));
}

#[test]
#[cfg(unix)]
fn setup_requested_but_missing_agent_fails_only_that_step() {
    let m = machine();
    fakes::fake_codex(&m.bin, false);
    let o = setup_on(
        &m,
        None,
        &[
            "setup",
            "--yes",
            "--agents",
            "opencode,codex",
            "--model",
            "none",
        ],
    );
    let text = out(&o);
    assert_eq!(code(&o), 1, "{text}{}", err(&o));
    assert!(text.contains("✖ OpenCode"), "{text}");
    assert!(text.contains("✓ Codex · "), "{text}");
    assert!(fakes::codex_registry(&m.home.join(".codex")).is_file());
}

// install.sh appends `--yes` when there is no terminal, so a person's own `--yes` comes twice.
#[test]
#[cfg(unix)]
fn setup_accepts_repeated_yes_and_from_installer() {
    let m = machine();
    let o = setup_on(
        &m,
        None,
        &[
            "setup",
            "--from-installer",
            "--yes",
            "--from-installer",
            "--yes",
            "--model",
            "none",
        ],
    );
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    // From the installer, with ~/.local/bin off the PATH: the line for bash.
    assert!(
        text.contains(r#"echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc"#),
        "{text}"
    );
    assert!(text.contains("clio-memory instalado"), "{text}");
}

#[test]
#[cfg(unix)]
fn setup_flags_that_contradict_are_usage_errors() {
    let m = machine();
    for args in [
        &["setup", "--instructions", "--no-instructions"][..],
        &["setup", "--model", "big"],
        &["setup", "claude-code", "--yes"],
        &["setup", "model", "--agents", "codex"],
        &["setup", "--mode", "both"],
        &["setup", "claude-code", "--mode", "mcp"],
    ] {
        let o = setup_on(&m, None, args);
        assert_eq!(code(&o), 2, "{args:?}: {}{}", out(&o), err(&o));
    }
}

#[test]
#[cfg(unix)]
fn setup_model_none_with_nothing_installed_says_text_search() {
    let m = machine();
    let o = setup_on(&m, None, &["setup", "--yes", "--model", "none"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(text.contains("búsqueda será por texto"), "{text}");
    assert!(!m.home.join(".cache/clio-models").exists(), "{text}");
}

/// A fake `curl` that logs its call, writes part of the file to `-o` and fails.
#[cfg(unix)]
fn fake_failing_curl(bin: &Path) {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let curl = bin.join("curl");
    std::fs::write(
        &curl,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && printf partial > \"$2\"; shift; done\necho 'curl: (56) Recv failure' >&2\nexit 56\n",
            bin.join("curl.log").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// `update` runs `setup --yes`: a Granite of before 0.9 (the full model) keeps Granite and brings the
// quantized model; the full one is only removed once the new one and its runtime are in place.
#[test]
#[cfg(unix)]
fn setup_yes_brings_an_older_granite_up_to_date() {
    let m = machine();
    fake_failing_curl(&m.bin);
    let granite = m
        .home
        .join(".cache/clio-models/granite-embedding-311m-multilingual-r2");
    std::fs::create_dir_all(&granite).unwrap();
    for f in ["tokenizer.json", "model.onnx"] {
        std::fs::write(granite.join(f), "pesos").unwrap();
    }
    let o = setup_on(&m, None, &["setup", "--yes"]);
    let text = out(&o);
    let log = std::fs::read_to_string(m.bin.join("curl.log")).unwrap_or_default();
    // The fake tokenizer is not the pinned one, so the first download asked for is Granite's.
    assert!(
        log.contains("granite-embedding-311m-multilingual-r2/resolve/"),
        "{log}{text}"
    );
    assert!(!log.contains("potion"), "{log}");
    // The download failed: the old model is still there, and still used.
    assert!(granite.join("model.onnx").is_file(), "{text}");
    assert_ne!(code(&o), 0, "{text}");
}

// A better or equal model already there: the default asks for nothing to be downloaded.
#[test]
#[cfg(unix)]
fn setup_default_model_downloads_nothing_when_a_good_one_is_installed() {
    let m = machine();
    fake_failing_curl(&m.bin);
    let granite = m
        .home
        .join(".cache/clio-models/granite-embedding-311m-multilingual-r2");
    std::fs::create_dir_all(&granite).unwrap();
    for f in clio_memory::setup::GRANITE.files {
        std::fs::write(granite.join(f.local), "pesos").unwrap();
    }
    // Granite brings the judge too: with it there as well, nothing is downloaded.
    let temis = m.home.join(clio_memory::setup::TEMIS.dir);
    std::fs::create_dir_all(&temis).unwrap();
    for f in clio_memory::setup::TEMIS.files {
        std::fs::write(temis.join(f.local), "pesos").unwrap();
    }
    let o = setup_on(&m, None, &["setup", "--yes"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(!m.bin.join("curl.log").exists(), "{text}");
    assert!(text.contains("Granite"), "{text}");
}

// A download that breaks: its step says so, nothing half-downloaded stays, the agents are
// connected anyway, and the exit code is not 0.
#[test]
#[cfg(unix)]
fn setup_failed_download_leaves_no_partial_file_and_the_agents_connected() {
    let m = machine();
    fake_failing_curl(&m.bin);
    fakes::fake_codex(&m.bin, false);
    let o = setup_on(&m, None, &["setup", "--yes", "--model", "potion"]);
    let text = out(&o);
    assert_eq!(code(&o), 1, "{text}{}", err(&o));
    assert!(m.bin.join("curl.log").is_file(), "{text}");
    assert!(text.contains("✖ modelo · "), "{text}");
    assert!(text.contains("✓ Codex · "), "{text}");
    let potion = m.home.join(".cache/clio-models/potion-multilingual-128M");
    let left: Vec<_> = std::fs::read_dir(&potion)
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
}

// An agent's program that is there but fails: its step says why and the others are connected
// anyway; the exit code is not 0. A reason of several lines (the service manager's) stays one
// line of output.
#[test]
#[cfg(unix)]
fn setup_a_failing_step_is_one_line_and_the_others_go_on() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let m = machine();
    fakes::fake_codex(&m.bin, false);
    let failing = "#!/bin/sh\necho 'primera línea' >&2\necho 'segunda línea' >&2\nexit 1\n";
    for program in ["gemini", "systemctl", "launchctl"] {
        let p = m.bin.join(program);
        std::fs::write(&p, failing).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let o = setup_on(&m, None, &["setup", "--yes", "--model", "none"]);
    let text = out(&o);
    assert_eq!(code(&o), 1, "{text}{}", err(&o));
    assert!(
        text.lines()
            .any(|l| l.starts_with("✖ Gemini CLI · ") && l.contains("primera línea")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("✖ sueño · ") && l.contains("primera línea / segunda línea")),
        "{text}"
    );
    assert!(text.contains("✓ Codex · "), "{text}");
    assert!(
        text.contains("Listo. Abre Codex: la memoria ya está ahí."),
        "{text}"
    );
}

#[test]
#[cfg(unix)]
fn setup_refuses_options_given_before_it() {
    let m = machine();
    for (args, name) in [
        (&["--model", "/tmp/x", "setup", "--yes"][..], "--model"),
        (&["--db", "/tmp/memory.db", "setup", "--yes"], "--db"),
        (&["--actor", "ana", "setup", "--yes"], "--actor"),
        (&["--json", "setup", "--yes"], "--json"),
    ] {
        let o = setup_on(&m, None, args);
        assert_eq!(code(&o), 2, "{args:?}: {}{}", out(&o), err(&o));
        assert!(err(&o).contains(name), "{args:?}: {}", err(&o));
    }
}

// A plain re-run keeps what was chosen: no agent that was left out is connected, no line is
// added to an agent that had none, and no model is downloaded.
#[test]
#[cfg(unix)]
fn setup_rerun_without_flags_keeps_what_was_chosen() {
    let m = machine();
    fake_failing_curl(&m.bin);
    let fakes_dir = m.home.parent().unwrap().join("claude-bin");
    let claude = fakes::fake_claude_mcp(&fakes_dir);
    let o = setup_on(
        &m,
        Some(&claude),
        &[
            "setup",
            "--yes",
            "--agents",
            "claude-code",
            "--model",
            "none",
            "--no-instructions",
            "--mode",
            "mcp",
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    // OpenCode appears afterwards (its folder).
    std::fs::create_dir_all(m.home.join(".config/opencode")).unwrap();
    let o = setup_on(&m, Some(&claude), &["setup", "--yes"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(fakes::claude_registry(&fakes_dir).is_file(), "{text}");
    assert!(
        !m.home.join(".config/opencode/opencode.json").exists(),
        "OpenCode was connected: {text}"
    );
    assert!(!m.home.join(".claude/CLAUDE.md").exists(), "{text}");
    assert!(!m.bin.join("curl.log").exists(), "{text}");
    assert!(
        text.contains("Listo. Abre Claude Code: la memoria ya está ahí."),
        "{text}"
    );
    assert!(text.contains("--agents opencode"), "{text}");
    // A flag still applies on a re-run.
    let o = setup_on(
        &m,
        Some(&claude),
        &[
            "setup", "--yes", "--agents", "opencode", "--model", "none", "--mode", "mcp",
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        m.home.join(".config/opencode/opencode.json").is_file(),
        "{}",
        out(&o)
    );
}

#[test]
#[cfg(unix)]
fn setup_rerun_skips_an_agent_that_is_no_longer_installed() {
    let m = machine();
    fake_failing_curl(&m.bin);
    let fakes_dir = m.home.parent().unwrap().join("claude-bin");
    let claude = fakes::fake_claude_mcp(&fakes_dir);
    let o = setup_on(
        &m,
        Some(&claude),
        &[
            "setup",
            "--yes",
            "--agents",
            "claude-code",
            "--model",
            "none",
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    // Gemini CLI was connected once and then uninstalled: its settings remain, `gemini` does not.
    let settings = m.home.join(".gemini/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(
        &settings,
        r#"{"mcpServers":{"clio-memory":{"command":"/old/bin/clio-memory","args":["mcp"]}}}"#,
    )
    .unwrap();
    let o = setup_on(&m, Some(&claude), &["setup", "--yes"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(!text.contains("no se encontró"), "{text}");
    assert!(
        text.contains("Listo. Abre Claude Code: la memoria ya está ahí."),
        "{text}"
    );
}

/// A `clio-memory` in `m.bin`, first on the `PATH`: an old `cargo install`.
#[cfg(unix)]
fn old_clio_memory_on_the_path(m: &Machine) -> std::path::PathBuf {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let old = m.bin.join("clio-memory");
    std::fs::write(&old, "#!/bin/sh\necho viejo\n").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
    old
}

#[test]
#[cfg(unix)]
fn setup_names_an_older_clio_memory_that_runs_first() {
    let m = machine();
    let old = old_clio_memory_on_the_path(&m);
    let o = setup_on(&m, None, &["setup", "--yes", "--model", "none"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    let line = text
        .lines()
        .find(|l| l.contains(&old.display().to_string()))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("cargo uninstall clio-memory"), "{text}");
}

/// Makes the old `clio-memory` in `m.bin` a `cargo install` (its root is `m.bin`'s parent), with
/// a `cargo` that logs its arguments and, when `works`, takes the binary away.
#[cfg(unix)]
fn as_a_cargo_install(m: &Machine, works: bool) -> std::path::PathBuf {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let root = m.bin.parent().unwrap().to_path_buf();
    std::fs::write(
        root.join(".crates2.json"),
        r#"{"installs":{"clio-memory 0.5.0 (path+file:///src/clio-memory)":{"bins":["clio-memory"]}}}"#,
    )
    .unwrap();
    let cargo = m.bin.join("cargo");
    let body = if works {
        "#!/bin/sh\necho \"$@\" > \"$(dirname \"$0\")/../cargo.log\"\nrm \"$(dirname \"$0\")/clio-memory\"\n"
    } else {
        "#!/bin/sh\necho \"$@\" > \"$(dirname \"$0\")/../cargo.log\"\nexit 101\n"
    };
    std::fs::write(&cargo, body).unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    root
}

#[test]
#[cfg(unix)]
fn setup_takes_away_an_older_cargo_install_that_runs_first() {
    let m = machine();
    let old = old_clio_memory_on_the_path(&m);
    let root = as_a_cargo_install(&m, true);
    let o = setup_on(&m, None, &["setup", "--yes", "--model", "none"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(!old.exists(), "{text}");
    let log = std::fs::read_to_string(root.join("cargo.log")).unwrap();
    assert_eq!(
        log.trim(),
        format!("uninstall --root {} clio-memory", root.display())
    );
    let line = text
        .lines()
        .find(|l| l.contains(&old.display().to_string()))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("Quité"), "{text}");
    assert!(!text.contains("cargo uninstall clio-memory"), "{text}");
}

#[test]
#[cfg(unix)]
fn setup_only_warns_when_cargo_cannot_take_the_old_one_away() {
    let m = machine();
    let old = old_clio_memory_on_the_path(&m);
    as_a_cargo_install(&m, false);
    let o = setup_on(&m, None, &["setup", "--yes", "--model", "none"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(old.exists());
    let line = text
        .lines()
        .find(|l| l.contains(&old.display().to_string()))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("cargo uninstall clio-memory"), "{text}");
}

#[test]
#[cfg(unix)]
fn setup_leaves_an_older_clio_memory_that_cargo_did_not_install() {
    let m = machine();
    let old = old_clio_memory_on_the_path(&m);
    // cargo is here, but its records name another crate
    as_a_cargo_install(&m, true);
    std::fs::write(
        m.bin.parent().unwrap().join(".crates2.json"),
        r#"{"installs":{"ripgrep 14.1.0 (registry+https://github.com/rust-lang/crates.io-index)":{"bins":["rg"]}}}"#,
    )
    .unwrap();
    let o = setup_on(&m, None, &["setup", "--yes", "--model", "none"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(old.exists(), "{text}");
    assert!(!m.bin.parent().unwrap().join("cargo.log").exists());
    assert!(text.contains("cargo uninstall clio-memory"), "{text}");
}

#[test]
#[cfg(unix)]
fn doctor_warns_of_an_older_clio_memory_that_runs_first_without_failing() {
    let m = machine();
    let old = old_clio_memory_on_the_path(&m);
    let o = m.run(&["doctor"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}");
    let line = text
        .lines()
        .find(|l| l.contains(&old.display().to_string()))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.starts_with("--   "), "{text}");
    assert!(line.contains("cargo uninstall clio-memory"), "{text}");
}

/// Claude Code connected by skill and Codex by MCP, by `setup` (each its default); with
/// `on_path`, this binary is on the `PATH` as `clio-memory`. The fake `claude` lives outside the
/// `PATH` (`CLIO_MEMORY_CLAUDE`): what it is returned, for the next runs.
#[cfg(unix)]
fn claude_by_skill_and_codex_by_mcp(m: &Machine, on_path: bool) -> std::path::PathBuf {
    let claude = fakes::fake_claude_mcp(&m.home.parent().unwrap().join("claude-bin"));
    fakes::fake_codex(&m.bin, false);
    // On the PATH while setting up (the default by skill needs it), then gone if `!on_path`.
    let link = m.bin.join("clio-memory");
    std::os::unix::fs::symlink(&m.exe, &link).unwrap();
    let o = setup_on(
        m,
        Some(&claude),
        &[
            "setup",
            "--yes",
            "--agents",
            "claude-code,codex",
            "--model",
            "none",
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    if !on_path {
        std::fs::remove_file(&link).unwrap();
    }
    claude
}

#[test]
#[cfg(unix)]
fn doctor_names_the_way_each_agent_is_connected() {
    let m = machine();
    let claude = claude_by_skill_and_codex_by_mcp(&m, true);
    let o = setup_on(&m, Some(&claude), &["doctor"]);
    let text = out(&o);
    assert!(
        text.contains("ok   agente claude-code: conectado (skill)\n"),
        "{text}"
    );
    assert!(
        text.contains("ok   agente codex: conectado (MCP)\n"),
        "{text}"
    );
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
}

#[test]
#[cfg(unix)]
fn doctor_fails_when_the_skill_way_cannot_find_the_binary() {
    let m = machine();
    let claude = claude_by_skill_and_codex_by_mcp(&m, false);
    let o = setup_on(&m, Some(&claude), &["doctor"]);
    let text = out(&o);
    assert!(
        text.contains(&format!(
            "FAIL agente claude-code: por skill, pero «clio-memory» no está en el PATH (agrega {} al PATH)\n",
            m.exe.parent().unwrap().display()
        )),
        "{text}"
    );
    // Codex goes through its server: the PATH is not its business.
    assert!(
        text.contains("ok   agente codex: conectado (MCP)\n"),
        "{text}"
    );
    assert_eq!(code(&o), 1, "{text}");
    // Another `clio-memory` first on the PATH runs instead of this one: the skill way is broken.
    let old = old_clio_memory_on_the_path(&m);
    let o = setup_on(&m, Some(&claude), &["doctor"]);
    let text = out(&o);
    let line = text
        .lines()
        .find(|l| l.starts_with("FAIL agente claude-code: por skill, pero "))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains(&old.display().to_string()), "{text}");
    assert!(line.contains("cargo uninstall clio-memory"), "{text}");
    assert_eq!(code(&o), 1, "{text}");
}

#[test]
#[cfg(unix)]
fn doctor_fails_when_the_skill_is_gone() {
    let m = machine();
    let claude = claude_by_skill_and_codex_by_mcp(&m, true);
    std::fs::remove_dir_all(m.home.join(".claude/skills/clio-memory")).unwrap();
    let o = setup_on(&m, Some(&claude), &["doctor"]);
    let text = out(&o);
    assert!(
        text.contains(
            "FAIL agente claude-code: por skill, pero no ve la skill (clio-memory setup la repone)\n"
        ),
        "{text}"
    );
    assert_eq!(code(&o), 1, "{text}");
}

// Right after an install nothing has used the memory yet: doctor says so, still checks the
// agents, and only an agent's FAIL makes it fail.
#[test]
#[cfg(unix)]
fn doctor_before_the_first_memory_is_not_a_failure() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let m = machine();
    std::fs::remove_file(m.data.join("memory.db")).unwrap();
    m.opencode_connected();
    let o = m.run(&["doctor"]);
    let text = out(&o);
    assert_eq!(code(&o), 0, "{text}{}", err(&o));
    assert!(
        text.contains("todavía no hay memoria: se crea la primera vez que un agente la usa"),
        "{text}"
    );
    assert!(
        text.contains("ok   agente opencode: conectado (MCP)\n"),
        "{text}"
    );
    assert!(
        !m.data.join("memory.db").exists(),
        "doctor created the memory"
    );
    let o = m.run(&["--json", "doctor"]);
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["agents"][0]["agent"], "opencode");
    // An agent that fails still fails it.
    let gemini = m.bin.join("gemini");
    std::fs::write(&gemini, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&gemini, std::fs::Permissions::from_mode(0o755)).unwrap();
    let settings = m.home.join(".gemini/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "{ esto no es JSON").unwrap();
    let o = m.run(&["doctor"]);
    let text = out(&o);
    assert_eq!(
        code(&o),
        0,
        "unreadable and not connected is not a failure: {text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("--   agente gemini: ") && l.contains("settings.json")),
        "{text}"
    );
    std::fs::write(
        m.home.join(".config/opencode/opencode.json"),
        serde_json::json!({"mcp": {"clio-memory": {"type": "local", "command": ["/viejo/clio-memory", "mcp"]}}})
            .to_string(),
    )
    .unwrap();
    let o = m.run(&["doctor"]);
    assert_eq!(code(&o), 1, "{}", out(&o));
    assert!(out(&o).contains("FAIL agente opencode"), "{}", out(&o));
}

#[cfg(target_os = "linux")]
#[test]
fn the_binary_runs_itself_again_with_telemetry_off() {
    use std::io::{BufRead, BufReader, Write};
    let t = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_clio-memory"))
        .arg("mcp")
        .env_remove("ORT_DISABLE_TELEMETRY")
        .env("HOME", t.path())
        .env("CLIO_MEMORY_DATA", t.path().join("data"))
        .current_dir(t.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"ping"}}"#).unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let environ = std::fs::read(format!("/proc/{}/environ", child.id())).unwrap();
    drop(stdin);
    child.wait().unwrap();
    assert!(
        environ
            .split(|b| *b == 0)
            .any(|v| v == b"ORT_DISABLE_TELEMETRY=1"),
        "the process serving must carry the variable"
    );
}

// ---- the daemon: `doctor`, `uninstall` and `setup` know it ----

/// The daemon of `m`'s folder, started the way a client does and told to leave when dropped.
struct Daemon<'a>(&'a Machine);

impl Daemon<'_> {
    fn pid(&self) -> u64 {
        let launch = clio_memory::daemon::Launch {
            exe: env!("CARGO_BIN_EXE_clio-memory").into(),
            env: vec![
                ("HOME".into(), self.0.home.display().to_string()),
                ("CLIO_MEMORY_DAEMON_IDLE".into(), "60".into()),
            ],
        };
        let a = clio_memory::daemon::request(
            &self.0.data,
            Some(&launch),
            &serde_json::json!({"op": "status"}),
        )
        .unwrap();
        a["pid"].as_u64().unwrap()
    }
}

impl Drop for Daemon<'_> {
    fn drop(&mut self) {
        let _ = clio_memory::daemon::request(
            &self.0.data,
            None,
            &serde_json::json!({"op": "shutdown"}),
        );
    }
}

fn alive(pid: u64) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn gone_soon(pid: u64) -> bool {
    let start = std::time::Instant::now();
    while alive(pid) && start.elapsed() < std::time::Duration::from_secs(3) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    !alive(pid)
}

#[test]
#[cfg(unix)]
fn doctor_says_whether_the_daemon_runs() {
    let m = machine();
    let o = m.run(&["doctor"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("info demonio: inactivo (se inicia solo con la primera llamada)"),
        "{}",
        out(&o)
    );
    let d = Daemon(&m);
    let pid = d.pid();
    let o = m.run(&["doctor"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains(&format!("info demonio: activo (pid {pid}, ")),
        "{}",
        out(&o)
    );
}

#[test]
#[cfg(unix)]
fn doctor_fails_on_a_socket_path_too_long() {
    let m = machine();
    let sock = format!("/tmp/{}", "x".repeat(120));
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_clio-memory"))
            .env("HOME", &m.home)
            .env("PATH", &m.bin)
            .env("CLIO_MEMORY_DATA", &m.data)
            .env("CLIO_MEMORY_SOCK", &sock)
            .env_remove("CLIO_MEMORY_CLAUDE")
            .env_remove("CODEX_HOME")
            .args(extra)
            .output()
            .unwrap()
    };
    let o = run(&["doctor"]);
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("FAIL demonio: la ruta del socket es demasiado larga"),
        "{}",
        out(&o)
    );
    let o = run(&["--json", "doctor"]);
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    let report: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["daemon"]["ok"], false, "{report}");
}

#[test]
#[cfg(unix)]
fn uninstall_data_stops_the_daemon_and_takes_its_files() {
    let m = machine();
    let d = Daemon(&m);
    let pid = d.pid();
    assert!(m.data.join("daemon.sock").exists());
    let o = m.run(&["uninstall", "--data", "--yes"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    for f in ["daemon.sock", "daemon.lock", "daemon.log", "memory.db"] {
        assert!(!m.data.join(f).exists(), "{f} is still there");
    }
    assert!(gone_soon(pid), "the daemon is still running");
}

#[test]
#[cfg(unix)]
fn uninstall_does_not_wait_for_a_socket_nobody_answers() {
    let m = machine();
    // What a daemon killed with -9 leaves: the socket file, nobody behind it.
    drop(std::os::unix::net::UnixListener::bind(m.data.join("daemon.sock")).unwrap());
    let started = std::time::Instant::now();
    let o = m.run(&["uninstall", "--data", "--yes"]);
    let took = started.elapsed();
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(took < std::time::Duration::from_millis(1500), "{took:?}");
}

#[test]
#[cfg(unix)]
fn setup_ends_by_stopping_an_older_daemon() {
    let m = machine();
    let fakes_dir = m.home.parent().unwrap().join("claude-bin");
    let claude = fakes::fake_claude_mcp(&fakes_dir);
    let args = &[
        "setup",
        "--yes",
        "--agents",
        "claude-code",
        "--model",
        "none",
    ];
    // None running: nothing is said about it.
    let o = setup_on(&m, Some(&claude), args);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(!out(&o).contains("demonio"), "{}", out(&o));
    let d = Daemon(&m);
    let pid = d.pid();
    let o = setup_on(&m, Some(&claude), args);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("demonio anterior detenido: el próximo uso lanza el de esta versión"),
        "{}",
        out(&o)
    );
    assert!(gone_soon(pid), "the daemon is still running");
    let o = m.run(&["daemon", "--status"]);
    assert!(out(&o).contains("inactivo"), "{}", out(&o));
}

/// An older daemon at `sock`: it answers one request `stale` and leaves. If nobody asks within
/// 10 s, the test fails instead of waiting.
#[cfg(unix)]
fn stale_daemon(sock: &Path) -> std::thread::JoinHandle<()> {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
    listener.set_nonblocking(true).unwrap();
    let sock = sock.to_path_buf();
    std::thread::spawn(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let conn = loop {
            match listener.accept() {
                Ok((conn, _)) => break conn,
                Err(_) if std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => panic!("nobody asked the daemon: {e}"),
            }
        };
        conn.set_nonblocking(false).unwrap();
        BufReader::new(&conn).read_line(&mut String::new()).unwrap();
        writeln!(&conn, r#"{{"ok":false,"error":"stale","text":"vieja"}}"#).unwrap();
        std::fs::remove_file(&sock).unwrap();
    })
}

// The upgrade itself: the daemon of the version before answers `stale` (and leaves), not `ok`.
#[test]
#[cfg(unix)]
fn setup_tells_of_an_older_daemon_that_answers_stale() {
    let m = machine();
    let claude = fakes::fake_claude_mcp(&m.home.parent().unwrap().join("claude-bin"));
    let older = stale_daemon(&m.data.join("daemon.sock"));
    let o = setup_on(
        &m,
        Some(&claude),
        &[
            "setup",
            "--yes",
            "--agents",
            "claude-code",
            "--model",
            "none",
        ],
    );
    older.join().unwrap();
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("demonio anterior detenido: el próximo uso lanza el de esta versión"),
        "{}",
        out(&o)
    );
}

// The daemon keeps the models it found at start: after `setup model` (even one that failed part
// way, which may have left a new model or runtime) the next use starts one that sees them.
#[test]
#[cfg(unix)]
fn setup_model_stops_the_daemon() {
    let m = machine();
    fake_failing_curl(&m.bin);
    let d = Daemon(&m);
    let pid = d.pid();
    let o = m.run(&["setup", "model", "potion"]);
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    assert!(gone_soon(pid), "the daemon is still running");
}

// `setup temis`: the URL and the token of Temis, kept once it answered. A fake `curl` first on the
// PATH answers `/health` and `/v1/model` and logs the URL line of each config it reads.
const TEMIS_URL: &str = "https://h/temis";

fn temis_token() -> String {
    concat!("un-token-de-prueba-", "de-32-caracteres").to_owned()
}

#[cfg(unix)]
fn fake_temis_curl(bin: &Path) -> std::path::PathBuf {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let log = bin.join("temis-curl.log");
    let curl = bin.join("curl");
    std::fs::write(
        &curl,
        format!(
            r#"#!/bin/sh
PATH=/usr/bin:/bin
cfg=$(cat)
printf '%s\n' "$cfg" | grep '^url' >> '{}'
case "$cfg" in
  *'/health"'*) printf '{{"model":"temis-2.4.0"}}\n200' ;;
  *'/v1/model"'*)
    if [ "$FAKE_TEMIS_REFUSES" = 1 ]; then
      printf '{{"detail":{{"error_type":"authentication_error"}}}}\n401'
    else
      printf '{{"model":"%s"}}\n200' "${{FAKE_TEMIS_MODEL:-temis-2.4.0}}"
    fi ;;
  *) printf '{{}}\n404' ;;
esac
"#,
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    log
}

impl Machine {
    /// `run` with the standard input given, extra environment and the agent that runs it.
    fn run_temis(&self, args: &[&str], stdin: &str, envs: &[(&str, &str)], agent: &str) -> Output {
        use std::io::Write;
        let mut child = Command::new(env!("CARGO_BIN_EXE_clio-memory"))
            .env("HOME", &self.home)
            .env("PATH", &self.bin)
            .env("CLIO_MEMORY_DATA", &self.data)
            .env_remove("CLIO_MEMORY_CLAUDE")
            .env_remove("CLIO_MEMORY_BIN_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("CLIO_MEMORY_AS_PERSON")
            .env_remove("CLIO_MEMORY_TEMIS_URL")
            .env_remove("CLIO_MEMORY_TEMIS_TOKEN")
            // Clio's vault, which may hold the real key, lives under it.
            .env_remove("XDG_RUNTIME_DIR")
            .env("CLIO_MEMORY_AGENT", agent)
            .envs(envs.iter().copied())
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        let _ = pipe.write_all(stdin.as_bytes());
        drop(pipe);
        child.wait_with_output().unwrap()
    }

    fn temis(&self, args: &[&str], stdin: &str) -> Output {
        self.run_temis(args, stdin, &[], "cli")
    }
}

#[test]
#[cfg(unix)]
fn setup_temis_saves_what_it_could_verify() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let m = machine();
    fake_temis_curl(&m.bin);
    let token = temis_token();
    let o = m.temis(
        &["setup", "temis", "--url", TEMIS_URL],
        &format!("{token}\n"),
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(
        out(&o).trim(),
        "Temis listo: temis-2.4.0 en https://h/temis"
    );
    let file = m.data.join("temis.json");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        (saved["url"].as_str(), saved["token"].as_str()),
        (Some(TEMIS_URL), Some(token.as_str()))
    );
    assert!(!out(&o).contains(&token) && !err(&o).contains(&token));
    // --model names the model the sleep will ask for; a trailing slash is not kept
    let o = m.temis(
        &[
            "setup",
            "temis",
            "--url",
            "https://h/temis/",
            "--model",
            "temis-x",
        ],
        &format!("{token}\r\n"),
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        (saved["url"].as_str(), saved["model"].as_str()),
        (Some(TEMIS_URL), Some("temis-x"))
    );
    assert_eq!(
        saved["token"].as_str(),
        Some(token.as_str()),
        "the line ending is not the token's"
    );
}

#[test]
#[cfg(unix)]
fn the_model_name_temis_sends_is_cleaned_and_cut() {
    let m = machine();
    fake_temis_curl(&m.bin);
    // An escape sequence and a line break, as JSON escapes, and a name far too long.
    let model = format!("temis\\u001b[31m\\nrojo-{}", "x".repeat(200));
    let o = m.run_temis(
        &["setup", "temis", "--url", TEMIS_URL],
        &format!("{}\n", temis_token()),
        &[("FAKE_TEMIS_MODEL", &model)],
        "cli",
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let line = out(&o);
    let line = line.trim();
    assert!(!line.chars().any(char::is_control), "{line:?}");
    let name = line
        .strip_prefix("Temis listo: ")
        .and_then(|l| l.strip_suffix(" en https://h/temis"))
        .unwrap();
    assert_eq!(name.chars().count(), 80, "{name:?}");
    assert!(name.starts_with("temis [31m rojo-x"), "{name:?}");
}

#[test]
#[cfg(unix)]
fn a_token_that_temis_refuses_saves_nothing() {
    let m = machine();
    fake_temis_curl(&m.bin);
    let token = temis_token();
    let o = m.run_temis(
        &["setup", "temis", "--url", TEMIS_URL],
        &format!("{token}\n"),
        &[("FAKE_TEMIS_REFUSES", "1")],
        "cli",
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("authentication_error"), "{}", err(&o));
    assert!(err(&o).contains("no se guardó nada"), "{}", err(&o));
    assert!(!m.data.join("temis.json").exists());
    assert!(!out(&o).contains(&token) && !err(&o).contains(&token));
}

#[test]
#[cfg(unix)]
fn a_short_token_or_a_plain_http_url_is_refused_before_any_call() {
    let m = machine();
    let log = fake_temis_curl(&m.bin);
    let o = m.temis(&["setup", "temis", "--url", TEMIS_URL], "corto-1234\n");
    assert_eq!(code(&o), 2, "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("al menos 24"), "{}", err(&o));
    let o = m.temis(
        &["setup", "temis", "--url", "http://api.x"],
        &format!("{}\n", temis_token()),
    );
    assert_eq!(code(&o), 2, "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("https"), "{}", err(&o));
    // an empty standard input is a token too short
    let o = m.temis(&["setup", "temis", "--url", TEMIS_URL], "");
    assert_eq!(code(&o), 2, "{}{}", out(&o), err(&o));
    assert!(!log.exists(), "curl was called");
    assert!(!m.data.join("temis.json").exists());
}

#[test]
#[cfg(unix)]
fn the_token_is_never_an_argument() {
    let m = machine();
    let log = fake_temis_curl(&m.bin);
    let o = m.temis(
        &[
            "setup",
            "temis",
            "--url",
            TEMIS_URL,
            "--token",
            &temis_token(),
        ],
        "",
    );
    assert_eq!(code(&o), 2, "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("unknown option --token"), "{}", err(&o));
    assert!(!log.exists() && !m.data.join("temis.json").exists());
}

#[test]
#[cfg(unix)]
fn remove_and_check() {
    let m = machine();
    let log = fake_temis_curl(&m.bin);
    let o = m.temis(&["setup", "temis", "--check"], "");
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("Temis no está configurado"), "{}", err(&o));
    let token = temis_token();
    let o = m.temis(
        &["setup", "temis", "--url", TEMIS_URL],
        &format!("{token}\n"),
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    // --check asks Temis again with what was saved
    let o = m.temis(&["setup", "temis", "--check"], "");
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(
        out(&o).trim(),
        "Temis listo: temis-2.4.0 en https://h/temis"
    );
    let o = m.run_temis(
        &["setup", "temis", "--check"],
        "",
        &[("FAKE_TEMIS_REFUSES", "1")],
        "cli",
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("Temis no respondió bien (") && err(&o).contains("authentication_error"),
        "{}",
        err(&o)
    );
    let o = m.temis(&["setup", "temis", "--remove"], "");
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(out(&o).contains("Temis quitado"), "{}", out(&o));
    assert!(!m.data.join("temis.json").exists());
    assert!(log.exists());
}

#[test]
#[cfg(unix)]
fn an_agent_cannot_set_up_temis() {
    let m = machine();
    let log = fake_temis_curl(&m.bin);
    let token = temis_token();
    std::fs::write(m.data.join("temis.json"), "{}").unwrap();
    for args in [
        &["setup", "temis", "--url", TEMIS_URL][..],
        &["setup", "temis", "--check"],
        &["setup", "temis", "--remove"],
    ] {
        let o = m.run_temis(args, &format!("{token}\n"), &[], "claude-code");
        assert_eq!(
            (code(&o), err(&o).contains(REFUSAL)),
            (1, true),
            "{args:?}: {}{}",
            out(&o),
            err(&o)
        );
    }
    assert!(!log.exists(), "curl was called");
    assert_eq!(
        std::fs::read_to_string(m.data.join("temis.json")).unwrap(),
        "{}"
    );
    // the person at the keyboard of an agent says so
    let o = m.run_temis(
        &["setup", "temis", "--remove"],
        "",
        &[("CLIO_MEMORY_AS_PERSON", "1")],
        "claude-code",
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
}

#[test]
#[cfg(unix)]
fn doctor_says_whether_temis_is_set_without_calling_it() {
    let m = machine();
    let log = fake_temis_curl(&m.bin);
    let o = m.temis(&["doctor"], "");
    assert!(
        out(&o).contains("info temis: no configurado (clio-memory setup temis --url URL)"),
        "{}{}",
        out(&o),
        err(&o)
    );
    let token = temis_token();
    std::fs::write(
        m.data.join("temis.json"),
        serde_json::json!({"url": TEMIS_URL, "token": token}).to_string(),
    )
    .unwrap();
    let o = m.temis(&["doctor"], "");
    assert!(
        out(&o).contains("info temis: configurado (https://h/temis)"),
        "{}{}",
        out(&o),
        err(&o)
    );
    assert!(!out(&o).contains(&token) && !err(&o).contains(&token));
    assert!(!log.exists(), "doctor called Temis");
}

#[test]
#[cfg(unix)]
fn doctor_says_the_local_judge() {
    let m = machine();
    let log = fake_temis_curl(&m.bin);
    let dir = m.home.join(".cache/clio-models/temis-0.2.0");
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["config.json", "tokenizer.json", "decisor.int8.onnx"] {
        std::fs::write(dir.join(f), "x").unwrap();
    }
    // Without the runtime's library on disk, Temis cannot run here: it is not local.
    let o = m.temis(&["doctor"], "");
    assert!(
        out(&o).contains("info temis: no configurado"),
        "{}{}",
        out(&o),
        err(&o)
    );
    let lib = setup::runtime_library(&m.home);
    std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
    std::fs::write(&lib, "lib").unwrap();
    let o = m.temis(&["doctor"], "");
    // Present is enough: `doctor` never loads the model.
    assert!(
        out(&o).contains("info temis: local (Temis 0.2.0)"),
        "{}{}",
        out(&o),
        err(&o)
    );
    // A server of the person's own is what the sleep asks, so it is what `doctor` says.
    temis_file(&m, &temis_token());
    let o = m.temis(&["doctor"], "");
    assert!(
        out(&o).contains("info temis: configurado (https://h/temis)"),
        "{}{}",
        out(&o),
        err(&o)
    );
    // The key's server is not: the local one wins.
    std::fs::write(
        m.data.join("temis.json"),
        serde_json::json!({"url": "https://api.imontes.dev/temis", "token": temis_token()})
            .to_string(),
    )
    .unwrap();
    let o = m.temis(&["doctor"], "");
    assert!(
        out(&o).contains("info temis: local (Temis 0.2.0)"),
        "{}",
        out(&o)
    );
    assert!(!log.exists(), "doctor called Temis");
}

// The sleep and Temis: a fake `curl` that answers `/v1/decide` and logs each call it gets.
#[cfg(unix)]
fn fake_decide_curl(bin: &Path) -> std::path::PathBuf {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let log = bin.join("decide-curl.log");
    let curl = bin.join("curl");
    std::fs::write(
        &curl,
        format!(
            r#"#!/bin/sh
PATH=/usr/bin:/bin
cfg=$(cat)
printf '%s\n' "$cfg" | grep '^url' >> '{}'
printf '{{"answers":{{"se_conserva":{{"type":"noul","noul":0.95}},"relacion":{{"type":"choice","choice":"compatible","confidence":0.9}}}}}}\n200'
"#,
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    log
}

/// Two near-identical memories (Granite: cosine 0.94, in the sleep's near-duplicate band); the
/// shorter has no number, so the longer keeps it whole. No vectors yet: the sleep computes them.
fn seed_pair(m: &Machine) {
    // Another test's fork can hold a copy of the lock file for a moment (see `run_env`).
    let open = || {
        Engine::open(
            &m.data.join("memory.db"),
            OpenMode::ReadWrite,
            Arc::new(SystemClock),
        )
    };
    let mut e = open();
    for _ in 0..60 {
        if e.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        e = open();
    }
    let e = e.unwrap();
    let scope = e.scopes().unwrap()[0].id;
    let agent = e
        .register_actor("agente", ActorKind::Agent, Quota::default())
        .unwrap();
    for text in [
        "El servidor de pruebas usa docker compose y se levanta con make up",
        "El servidor de pruebas corre en el puerto 8080 con docker compose y se levanta con make up",
    ] {
        e.propose(prop(scope, agent, text)).unwrap();
    }
}

fn temis_file(m: &Machine, token: &str) {
    std::fs::write(
        m.data.join("temis.json"),
        serde_json::json!({"url": TEMIS_URL, "token": token}).to_string(),
    )
    .unwrap();
}

fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = vec![];
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if f.path().is_dir() {
            found.extend(files_under(&f.path()));
        } else {
            found.push(f.path());
        }
    }
    found
}

/// The sleep with the real model, from the binary: what is asked of Temis, and when not. They need
/// the Granite files (`CLIO_MEMORY_GRANITE_DIR`) and say so, and pass, without them.
#[cfg(feature = "granite")]
#[cfg(unix)]
fn granite_sleep(
    temis: bool,
    extra: &[&str],
) -> Option<(Machine, std::path::PathBuf, String, Output)> {
    let Some(dir) = std::env::var_os("CLIO_MEMORY_GRANITE_DIR") else {
        eprintln!("skipped: CLIO_MEMORY_GRANITE_DIR is not set");
        return None;
    };
    let m = machine();
    seed_pair(&m);
    let log = fake_decide_curl(&m.bin);
    let token = temis_token();
    if temis {
        temis_file(&m, &token);
    }
    let mut args = vec!["--model", dir.to_str().unwrap(), "sleep", "--now"];
    args.extend_from_slice(extra);
    let o = m.temis(&args, "");
    Some((m, log, token, o))
}

#[cfg(feature = "granite")]
#[test]
#[cfg(unix)]
fn sleep_asks_temis_when_it_is_set() {
    let Some((m, log, token, o)) = granite_sleep(true, &[]) else {
        return;
    };
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("1 contenida en otra"),
        "{}{}",
        out(&o),
        err(&o)
    );
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.contains("/v1/decide"), "{calls}");
    // Neither the output nor what the sleep keeps carries the token.
    assert!(!out(&o).contains(&token) && !err(&o).contains(&token));
    let kept = files_under(&m.data.join("sleep"));
    assert!(!kept.is_empty());
    for f in kept {
        let bytes = std::fs::read(&f).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(&token),
            "{}",
            f.display()
        );
    }
}

#[cfg(feature = "granite")]
#[test]
#[cfg(unix)]
fn dry_run_never_calls_temis() {
    // A dry run computes no vectors, so a first sleep (without Temis) stores them and its cursor
    // is forgotten: the pair is new again, and a dry run could ask about it.
    let Some((m, log, token, o)) = granite_sleep(false, &[]) else {
        return;
    };
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    std::fs::write(
        m.data.join("sleep/state.json"),
        serde_json::json!({"cursor": 0, "rules_version": clio_memory::sleep::signals::RULES_VERSION, "last_complete": 0}).to_string(),
    )
    .unwrap();
    temis_file(&m, &token);
    let dir = std::env::var("CLIO_MEMORY_GRANITE_DIR").unwrap();
    let o = m.temis(&["--model", &dir, "sleep", "--now", "--dry-run"], "");
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(!log.exists(), "curl was called in a dry run");
}

#[cfg(feature = "granite")]
#[test]
#[cfg(unix)]
fn sleep_without_temis_is_silent_about_it() {
    let Some((_m, log, _, o)) = granite_sleep(false, &[]) else {
        return;
    };
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let said = format!("{}{}", out(&o), err(&o)).to_lowercase();
    assert!(
        !said.contains("temis") && !said.contains("contenida"),
        "{said}"
    );
    assert!(!log.exists(), "curl was called");
}

/// Only the wiring, with no model: `sleep --now` with a `temis.json` builds the judge, exits 0 and
/// shows no token. The step that asks Temis cannot run without a model (the tests above).
#[test]
#[cfg(unix)]
fn sleep_with_temis_and_no_model_exits_0_and_shows_no_token() {
    let m = machine();
    let token = temis_token();
    temis_file(&m, &token);
    let o = m.temis(&["sleep", "--now"], "");
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(!out(&o).contains(&token) && !err(&o).contains(&token));
}

/// A data folder with a scope `main`, and an empty `bin` for the `PATH` (a fake `curl` goes
/// there), side by side in `t`.
struct Cloudy {
    _t: tempfile::TempDir,
    data: std::path::PathBuf,
    bin: std::path::PathBuf,
}

fn cloudy() -> Cloudy {
    let t = short_dir();
    let (data, bin) = (t.path().join("data"), t.path().join("bin"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    Engine::open(
        &data.join("memory.db"),
        OpenMode::ReadWrite,
        Arc::new(SystemClock),
    )
    .unwrap()
    .create_scope("main", "es")
    .unwrap();
    Cloudy { _t: t, data, bin }
}

impl Cloudy {
    fn run(&self, args: &[&str]) -> Output {
        clio_in(&self.data, &self.bin).args(args).output().unwrap()
    }
}

#[test]
#[cfg_attr(windows, ignore = "fakes a Unix program, socket or path")]
fn a_persons_write_uploads_before_it_ends() {
    let c = cloudy();
    fakes::fake_cloud_curl(&c.bin, "");
    fakes::link_fake_cloud(&c.data);
    let o = c.run(&["remember", "main", "vive en Medellín"]);
    assert!(o.status.success(), "{o:?}");
    let posted = fakes::posted_ops(&c.bin);
    assert_eq!(posted.len(), 1, "{:?}", fakes::cloud_calls(&c.bin));
    assert!(posted[0].contains("Medell"), "{}", posted[0]);
}

#[test]
#[cfg_attr(windows, ignore = "fakes a Unix program, socket or path")]
fn a_write_ends_well_with_the_cloud_down() {
    let (down, off) = (cloudy(), cloudy());
    fakes::fake_cloud_curl(
        &down.bin,
        "echo 'curl: (6) Could not resolve host' >&2; exit 6",
    );
    fakes::link_fake_cloud(&down.data);
    let a = down.run(&["remember", "main", "vive en Medellín"]);
    let b = off.run(&["remember", "main", "vive en Medellín"]);
    assert!(a.status.success(), "{a:?}");
    assert_eq!(a.stdout, b.stdout);
    assert_eq!(fakes::cloud_calls(&down.bin).len(), 1, "it tried");
    let said = clio_memory::cloud::state(&down.data).last_error.unwrap();
    assert!(said.contains("curl"), "{said}");
}

#[test]
fn without_cloud_no_curl_runs() {
    let c = cloudy();
    fakes::fake_cloud_curl(&c.bin, "");
    for args in [
        &["remember", "main", "vive en Medellín"][..],
        &["m", "save", "usa cargo test"],
        &["m", "search", "cargo"],
        &["purge", "1", "--yes"],
        &["sleep", "--now"],
    ] {
        let o = c.run(args);
        assert!(o.status.success(), "{args:?}: {o:?}");
    }
    assert!(fakes::cloud_calls(&c.bin).is_empty());
}

const DISPLACED: &str = "aviso: la nube no recibe lo de este equipo: ahora escribe «sobremesa» (clio-memory doctor lo explica)";

#[test]
fn a_displaced_device_says_so_on_every_write() {
    let c = cloudy();
    std::fs::write(
        c.data.join("cloud-state.json"),
        r#"{"displaced_by": "sobremesa"}"#,
    )
    .unwrap();
    let o = c.run(&["m", "save", "usa cargo test"]);
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(o.status.success(), "{out}");
    assert!(out.trim_end().ends_with(DISPLACED), "{out}");
    let o = c.run(&["m", "search", "cargo"]);
    assert!(!String::from_utf8(o.stdout).unwrap().contains("aviso"));
    // and through the daemon
    let mut cmd = clio_in(&c.data, &c.bin);
    let o = cmd
        .env_remove("CLIO_MEMORY_NO_DAEMON")
        .env("CLIO_MEMORY_DAEMON_IDLE", "30")
        // `sh` launches the daemon
        .env("PATH", format!("{}:/usr/bin:/bin", c.bin.display()))
        .args(["m", "save", "usa cargo build"])
        .output()
        .unwrap();
    let _ = c.run(&["daemon", "--stop"]);
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(o.status.success(), "{out}");
    assert!(out.trim_end().ends_with(DISPLACED), "{out}");
}

#[test]
#[cfg_attr(windows, ignore = "fakes a Unix program, socket or path")]
fn mcp_without_a_daemon_uploads_when_its_input_ends() {
    use std::io::Write;
    let c = cloudy();
    fakes::fake_cloud_curl(&c.bin, "");
    fakes::link_fake_cloud(&c.data);
    let mut child = clio_in(&c.data, &c.bin)
        .arg("mcp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"clientInfo":{{"name":"t"}}}}}}"#
    )
    .unwrap();
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"memory_save","arguments":{{"text":"usa cargo test","kind":"semantic"}}}}}}"#
    )
    .unwrap();
    drop(input);
    assert!(child.wait_with_output().unwrap().status.success());
    assert_eq!(fakes::posted_ops(&c.bin).len(), 1);
}

impl Cloudy {
    /// `doctor`'s exit code and its line about the cloud.
    fn doctor_cloud(&self) -> (i32, String) {
        let o = self.run(&["doctor"]);
        let said = out(&o)
            .lines()
            .find(|l| l.contains(" nube: "))
            .unwrap_or_else(|| panic!("no cloud line: {}{}", out(&o), err(&o)))
            .to_owned();
        (code(&o), said)
    }

    fn cloud_state(&self, state: serde_json::Value) {
        std::fs::write(self.data.join("cloud-state.json"), state.to_string()).unwrap();
    }

    /// The file the sleep's timer is (`setup::sleep_present` looks for it), in the test's home.
    fn sleep_timer(&self) -> std::path::PathBuf {
        let home = self.data.parent().unwrap().join("home");
        if cfg!(target_os = "macos") {
            home.join("Library/LaunchAgents")
                .join(format!("{}.plist", clio_memory::setup::SLEEP_LABEL))
        } else {
            home.join(".config/systemd/user")
                .join(format!("{}.service", clio_memory::setup::SLEEP_UNIT))
        }
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
#[cfg_attr(windows, ignore = "fakes a Unix program, socket or path")]
fn doctor_says_where_the_cloud_stands() {
    let c = cloudy();
    for text in ["vive en Medellín", "usa cargo test"] {
        assert!(c.run(&["remember", "main", text]).status.success());
    }
    let (_, said) = c.doctor_cloud();
    assert!(said.starts_with("info nube: sin conectar"), "{said}");

    let timer = c.sleep_timer();
    std::fs::create_dir_all(timer.parent().unwrap()).unwrap();
    std::fs::write(&timer, "").unwrap();
    fakes::link_fake_cloud(&c.data);
    let version = clio_memory::cloud::WORKER_VERSION;
    let up_to_date = serde_json::json!({
        "uploaded_op": 1_000_000, "last_ok": now_secs() - 300, "worker_version": version
    });
    c.cloud_state(up_to_date.clone());
    let (_, said) = c.doctor_cloud();
    assert_eq!(said, "info nube: al día (última subida hace 5 min)");

    c.cloud_state(serde_json::json!({"last_error": "unauthorized", "worker_version": version}));
    let pending = clio_memory::cloud::pending(&c.data);
    assert!(pending > 1);
    let (_, said) = c.doctor_cloud();
    assert!(
        said.starts_with(&format!(
            "info nube: {pending} cambios sin subir (la nube no acepta la clave de este equipo"
        )),
        "{said}"
    );

    c.cloud_state(serde_json::json!({
        "displaced_by": "sobremesa", "last_error": "ahora escribe sobremesa", "worker_version": version
    }));
    let (_, said) = c.doctor_cloud();
    assert!(
        said.starts_with("info nube: otro equipo escribe ahora: «sobremesa»"),
        "{said}"
    );
    for way in [
        "clio-memory export",
        "clio-memory daemon --stop",
        "memory.db, memory.db-wal y memory.db-shm",
        "clio-memory setup cloud --restore",
    ] {
        assert!(said.contains(way), "{way}: {said}");
    }

    c.cloud_state(serde_json::json!({"uploaded_op": 1_000_000, "worker_version": version - 1}));
    let (_, said) = c.doctor_cloud();
    assert!(
        said.ends_with(" · el Worker es viejo: corre clio-memory update en una terminal"),
        "{said}"
    );

    std::fs::remove_file(&timer).unwrap();
    c.cloud_state(up_to_date);
    let (_, said) = c.doctor_cloud();
    assert_eq!(
        said,
        "info nube: al día (última subida hace 5 min) · sin timer del sueño: solo sube al usar la memoria"
    );
}

#[test]
#[cfg(unix)]
fn doctor_does_not_fail_for_a_cloud_that_is_behind() {
    let c = cloudy();
    assert!(
        c.run(&["remember", "main", "vive en Medellín"])
            .status
            .success()
    );
    fakes::link_fake_cloud(&c.data);
    for state in [
        serde_json::json!({"last_error": "curl: (6) Could not resolve host", "worker_version": 0}),
        serde_json::json!({"last_error": "diverged", "stopped_with": "x"}),
        serde_json::json!({"displaced_by": "sobremesa"}),
    ] {
        c.cloud_state(state);
        let (code, said) = c.doctor_cloud();
        assert_eq!(code, 0, "{said}");
        assert!(said.starts_with("info nube: "), "{said}");
    }
    let j: serde_json::Value = serde_json::from_str(&out(&c.run(&["--json", "doctor"]))).unwrap();
    assert_eq!(j["ok"], true, "{j}");
    assert!(
        j["cloud"]["detail"].as_str().unwrap().contains("sobremesa"),
        "{j}"
    );

    // only a cloud.json that cannot be read is a failure
    let config = clio_memory::cloud::config_path(&c.data);
    std::fs::write(&config, "no es json").unwrap();
    let (code, said) = c.doctor_cloud();
    assert_eq!(code, 1, "{said}");
    assert!(said.starts_with("FAIL nube: "), "{said}");
    // a good one that other users can read is refused too, and its token is not shown
    fakes::link_fake_cloud(&c.data);
    assert!(
        std::fs::read_to_string(&config)
            .unwrap()
            .contains(&"ab".repeat(32))
    );
    std::fs::set_permissions(&config, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    let o = c.run(&["doctor"]);
    let (code, said) = c.doctor_cloud();
    assert_eq!(code, 1, "{said}");
    assert!(
        said.starts_with("FAIL nube: ") && said.contains("group or others"),
        "{said}"
    );
    assert!(!out(&o).contains(&"ab".repeat(32)) && !err(&o).contains(&"ab".repeat(32)));
}
