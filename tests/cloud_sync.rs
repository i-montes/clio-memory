#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
//! The upload pass against a fake cloud: what it sends, in what order, and what it does when the
//! cloud is away, says no, or speaks another protocol.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use clio_memory::cloud::*;
use clio_memory::*;
use common::*;
use serde_json::{Value, json};

/// A fake token, built at run time so no token-shaped literal sits in the repository.
fn cfg(device: &str) -> Config {
    Config {
        url: "https://clio.example.workers.dev".into(),
        token: "cd".repeat(32),
        device: device.into(),
        account: None,
        hive: false,
    }
}

type Reply = std::result::Result<(u16, String), String>;
type Script = Box<dyn Fn(&Seen) -> Option<Reply> + Send + Sync>;

/// One call as the cloud saw it.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    body: Option<Value>,
}

/// A cloud that keeps only its position in the log and the table hashes it was sent; `answer`
/// may replace any reply.
struct Cloud {
    calls: Mutex<Vec<Seen>>,
    last_op: Mutex<(i64, Option<String>)>,
    tables: Mutex<serde_json::Map<String, Value>>,
    answer: Script,
}

impl Cloud {
    fn new() -> Arc<Self> {
        Self::answering(|_| None)
    }

    fn answering(answer: impl Fn(&Seen) -> Option<Reply> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            last_op: Mutex::new((0, None)),
            tables: Mutex::new(serde_json::Map::new()),
            answer: Box::new(answer),
        })
    }

    fn call(&self, _cfg: &Config, method: &str, path: &str, body: Option<&str>) -> Reply {
        let seen = Seen {
            method: method.into(),
            path: path.into(),
            body: body.map(|b| serde_json::from_str(b).unwrap()),
        };
        self.calls.lock().unwrap().push(seen.clone());
        if let Some(a) = (self.answer)(&seen) {
            return a;
        }
        let mut last = self.last_op.lock().unwrap();
        let reply = match (method, path) {
            ("GET", "/v1/state") => json!({
                "protocol": 1, "worker_version": 1, "writer": null,
                "last_op": last.0, "last_op_hash": last.1, "last_decision": 0,
                "tables": *self.tables.lock().unwrap()
            }),
            ("PUT", "/v1/tables") => {
                let b = seen.body.unwrap();
                if b["last"] == true {
                    self.tables
                        .lock()
                        .unwrap()
                        .insert(b["table"].as_str().unwrap().into(), b["hash"].clone());
                }
                json!({"ok": true})
            }
            ("POST", "/v1/ops") => {
                let b = seen.body.unwrap();
                assert_eq!(b["prev_hash"].as_str(), last.1.as_deref(), "prev_hash");
                if let Some(id) = op_ids(&b).last() {
                    last.0 = *id;
                }
                last.1 = Some(b["last_hash"].as_str().unwrap().into());
                json!({"last_op": last.0})
            }
            other => panic!("unexpected call {other:?}"),
        };
        Ok((200, reply.to_string()))
    }

    /// As if its D1 were rebuilt empty, with the same URL and token.
    fn reset(&self) {
        *self.last_op.lock().unwrap() = (0, None);
        self.tables.lock().unwrap().clear();
    }

    fn take(&self) -> Vec<Seen> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    /// A pass with this cloud (a `Call` is `'static`, so it holds a handle to it).
    fn pass(self: &Arc<Self>, data: &Path) -> Pass {
        let cloud = self.clone();
        sync(data, &move |c: &Config,
                          m: &str,
                          p: &str,
                          b: Option<&str>| {
            cloud.call(c, m, p, b)
        })
    }
}

/// The records of a `POST /v1/ops`, which travel as their export lines.
fn records(body: &Value) -> Vec<Value> {
    body["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| serde_json::from_str(r.as_str().unwrap()).unwrap())
        .collect()
}

fn op_ids(body: &Value) -> Vec<i64> {
    records(body)
        .iter()
        .filter(|r| r["type"] == "operation")
        .map(|r| r["id"].as_i64().unwrap())
        .collect()
}

/// The `PUT /v1/tables` of a pass: table, and its rows parsed, each in one piece.
fn puts(calls: &[Seen]) -> Vec<(String, Vec<Value>)> {
    calls
        .iter()
        .filter(|c| c.method == "PUT")
        .map(|c| {
            let b = c.body.as_ref().unwrap();
            assert_eq!((&b["piece"], &b["last"]), (&json!(0), &json!(true)));
            let rows = b["rows"].as_array().unwrap();
            let rows = rows
                .iter()
                .map(|r| serde_json::from_str(r.as_str().unwrap()).unwrap())
                .collect();
            (b["table"].as_str().unwrap().to_owned(), rows)
        })
        .collect()
}

fn posts(calls: &[Seen]) -> Vec<Value> {
    calls
        .iter()
        .filter(|c| c.method == "POST" && c.path == "/v1/ops")
        .map(|c| c.body.clone().unwrap())
        .collect()
}

fn note(f: &Fixture, text: &str) -> MemoryId {
    f.engine
        .propose(prop(f.scope, f.person, text))
        .unwrap()
        .memory
}

/// A fixture whose data folder says "yes" to the cloud.
fn linked() -> Fixture {
    let f = fixture();
    save(f._dir.path(), &cfg("portatil")).unwrap();
    f
}

#[test]
fn without_a_yes_nothing_happens() {
    let f = fixture();
    note(&f, "el build usa cargo");
    let cloud = Cloud::new();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Off);
    decline(f._dir.path()).unwrap();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Off);
    assert!(cloud.take().is_empty());
    assert_eq!(pending(f._dir.path()), 0);
}

#[test]
fn with_nothing_new_the_network_is_not_touched() {
    let f = linked();
    note(&f, "el build usa cargo");
    let cloud = Cloud::new();
    assert_eq!(pending(f._dir.path()), 1);
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 1 });
    assert_eq!(pending(f._dir.path()), 0);
    cloud.take();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Nothing);
    assert!(cloud.take().is_empty());
    let st = state(f._dir.path());
    assert_eq!(st.uploaded_op, 1);
    assert!(st.last_ok.is_some() && st.last_error.is_none());
    assert_eq!(st.worker_version, Some(1));
}

#[test]
fn what_is_missing_goes_up_in_order() {
    let f = linked();
    for t in [
        "el build usa cargo",
        "las pruebas usan tempfile",
        "el CI corre en Linux",
    ] {
        note(&f, t);
    }
    let cloud = Cloud::new();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 3 });
    let calls = cloud.take();
    let order: Vec<_> = calls
        .iter()
        .map(|c| format!("{} {}", c.method, c.path))
        .collect();
    let mut expected = vec!["GET /v1/state"];
    expected.extend(["PUT /v1/tables"; 8]);
    expected.push("POST /v1/ops");
    assert_eq!(order, expected);
    assert!(
        calls
            .iter()
            .filter(|c| c.method == "PUT")
            .all(|c| c.body.as_ref().unwrap()["device"] == "portatil")
    );
    // every small table the first time, an empty one as []
    let tables: std::collections::BTreeMap<String, Vec<Value>> = puts(&calls).into_iter().collect();
    assert_eq!(tables.len(), 8);
    assert_eq!(tables["pins"], Vec::<Value>::new());
    assert_eq!(tables["scopes"].len(), 1);
    assert!(tables["actors"].len() >= 2);
    let post = &posts(&calls)[0];
    assert_eq!(post["device"], "portatil");
    assert_eq!(op_ids(post), [1, 2, 3]);
    assert_eq!(post["prev_hash"], Value::Null);
    assert_eq!(
        post["last_hash"].as_str(),
        f.engine.op_mark(3).unwrap().as_deref()
    );
    // neither the header nor usage travel
    assert!(
        records(post)
            .iter()
            .all(|r| r["type"] == "operation" || r["type"] == "decision")
    );

    // Next time: only what is new, from where the cloud is; a pin changes one table.
    let id = note(&f, "el formato es rustfmt");
    note(&f, "clippy sin avisos");
    f.engine.pin(id, f.person).unwrap();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 2 });
    let calls = cloud.take();
    let put = puts(&calls);
    assert_eq!(put.len(), 1);
    assert_eq!(put[0].0, "pins");
    assert_eq!(put[0].1.len(), 1);
    let post = &posts(&calls)[0];
    assert_eq!(op_ids(post), [4, 5]);
    assert_eq!(
        post["prev_hash"].as_str(),
        f.engine.op_mark(3).unwrap().as_deref()
    );
    assert_eq!(
        post["last_hash"].as_str(),
        f.engine.op_mark(5).unwrap().as_deref()
    );

    // An unpin empties the table: it goes up as [].
    f.engine.unpin(id, f.person).unwrap();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 0 });
    let calls = cloud.take();
    assert_eq!(puts(&calls), [("pins".to_owned(), Vec::new())]);
    assert!(posts(&calls).is_empty());
}

#[test]
fn many_operations_go_in_pieces_of_a_hundred() {
    let f = linked();
    f.engine
        .set_quota(
            f.person,
            Quota {
                max: 1000,
                window_secs: 3600,
            },
        )
        .unwrap();
    for i in 0..250 {
        note(&f, &format!("nota número {i} sobre el tema {}", i * 7));
    }
    let cloud = Cloud::new();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 250 });
    let sizes: Vec<_> = posts(&cloud.take())
        .iter()
        .map(|p| op_ids(p).len())
        .collect();
    assert_eq!(sizes, [100, 100, 50]);
    assert_eq!(state(f._dir.path()).uploaded_op, 250);
}

#[test]
fn a_record_over_the_limit_travels_alone() {
    let mut f = linked();
    f.engine = f.engine.with_limits(Limits {
        max_content_bytes: 2 * 1024 * 1024,
        ..Limits::default()
    });
    note(&f, "antes del grande");
    note(&f, &"una palabra larga más ".repeat(30_000)); // ~690 KB
    note(&f, "después del grande");
    note(&f, "y otra pequeña");
    let cloud = Cloud::new();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 4 });
    let ids: Vec<_> = posts(&cloud.take()).iter().map(op_ids).collect();
    assert_eq!(ids, [vec![1], vec![2], vec![3, 4]]);
}

#[test]
fn offline_is_quiet_and_leaves_the_memory_alone() {
    let f = linked();
    note(&f, "el build usa cargo");
    let db = f._dir.path().join("memory.db");
    let before = std::fs::metadata(&db).unwrap().modified().unwrap();
    let cloud = Cloud::answering(|_| Some(Err("curl falló: Could not resolve host".into())));
    assert!(matches!(cloud.pass(f._dir.path()), Pass::Offline(_)));
    assert_eq!(std::fs::metadata(&db).unwrap().modified().unwrap(), before);
    let st = state(f._dir.path());
    assert!(st.last_error.is_some());
    assert_eq!(st.uploaded_op, 0);
    assert_eq!(pending(f._dir.path()), 1);
    // offline is tried again
    cloud.take();
    assert!(matches!(cloud.pass(f._dir.path()), Pass::Offline(_)));
    assert!(!cloud.take().is_empty());
}

#[test]
fn html_or_a_500_is_an_error_not_a_crash() {
    let f = linked();
    note(&f, "el build usa cargo");
    let page = format!("<html>{}</html>", "x".repeat(5000));
    for reply in [(500, page.clone()), (200, page.clone()), (200, "{}".into())] {
        let cloud = Cloud::answering(move |_| Some(Ok(reply.clone())));
        match cloud.pass(f._dir.path()) {
            Pass::Offline(why) => assert!(why.chars().count() < 300, "{why}"),
            other => panic!("{other:?}"),
        }
    }
    // a 500 on the upload itself, after a good state
    let cloud = Cloud::answering(move |s| (s.method == "POST").then(|| Ok((500, page.clone()))));
    assert!(matches!(cloud.pass(f._dir.path()), Pass::Offline(_)));
    assert_eq!(state(f._dir.path()).uploaded_op, 0);
}

#[test]
fn another_writer_stops_the_passes() {
    let f = linked();
    note(&f, "el build usa cargo");
    let writer = json!({"error": "writer", "writer": "servidor"}).to_string();
    let cloud = Cloud::answering(move |s| (s.method != "GET").then(|| Ok((409, writer.clone()))));
    let displaced = Pass::Displaced {
        writer: "servidor".into(),
    };
    assert_eq!(cloud.pass(f._dir.path()), displaced);
    assert_eq!(
        state(f._dir.path()).displaced_by.as_deref(),
        Some("servidor")
    );
    // the cloud answered, even if it said no
    assert!(state(f._dir.path()).last_ok.is_some());
    cloud.take();
    assert_eq!(cloud.pass(f._dir.path()), displaced);
    assert!(cloud.take().is_empty());
    // a new cloud.json is the person acting: the passes try again
    save(f._dir.path(), &cfg("portatil-2")).unwrap();
    cloud.pass(f._dir.path());
    assert!(!cloud.take().is_empty());
}

#[test]
fn another_protocol_stops_the_passes() {
    let f = linked();
    note(&f, "el build usa cargo");
    let cloud = Cloud::answering(|_| {
        Some(Ok((
            426,
            json!({"error": "protocol", "protocol": 2}).to_string(),
        )))
    });
    assert!(matches!(cloud.pass(f._dir.path()), Pass::Refused(_)));
    cloud.take();
    assert!(matches!(cloud.pass(f._dir.path()), Pass::Refused(_)));
    assert!(cloud.take().is_empty());
    assert!(state(f._dir.path()).last_error.is_some());
}

// A stop noted under another protocol (a binary updated since): this one asks the cloud again.
#[test]
fn a_stop_noted_under_another_protocol_does_not_stop_this_binary() {
    use sha2::{Digest, Sha256};
    let f = linked();
    note(&f, "el build usa cargo");
    let config = std::fs::read(config_path(f._dir.path())).unwrap();
    // the key of a stop that does not carry this binary's protocol
    let key: String = Sha256::digest(&config)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        state_path(f._dir.path()),
        json!({"stopped_with": key, "last_error": "protocol"}).to_string(),
    )
    .unwrap();
    let cloud = Cloud::new();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 1 });
}

#[test]
#[cfg_attr(windows, ignore = "fakes a Unix program, socket or path")]
fn two_passes_at_once_do_not_collide() {
    let f = linked();
    note(&f, "el build usa cargo");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(f._dir.path().join("cloud.lock"))
        .unwrap();
    lock.lock().unwrap();
    let cloud = Cloud::new();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Busy);
    assert!(cloud.take().is_empty());
    drop(lock);
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 1 });
}

#[test]
fn the_pass_reads_while_another_process_writes() {
    let f = linked();
    note(&f, "el build usa cargo");
    // the fixture's engine holds the writer lock
    assert!(matches!(
        Engine::open(&f.path, OpenMode::ReadWrite, f.clock.clone()),
        Err(Error::WriterLocked)
    ));
    let cloud = Cloud::new();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 1 });
    note(&f, "y sigue escribiendo");
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 1 });
}

#[test]
fn a_new_refusal_is_not_reported_as_the_old_displacement() {
    let f = linked();
    note(&f, "el build usa cargo");
    let writer = json!({"error": "writer", "writer": "servidor"}).to_string();
    let displacing = Cloud::answering(move |_| Some(Ok((409, writer.clone()))));
    assert!(matches!(
        displacing.pass(f._dir.path()),
        Pass::Displaced { .. }
    ));
    // the person edits cloud.json; now the cloud refuses the token
    save(f._dir.path(), &cfg("portatil-2")).unwrap();
    let refusing =
        Cloud::answering(|_| Some(Ok((401, json!({"error": "unauthorized"}).to_string()))));
    let refused = Pass::Refused("unauthorized".into());
    assert_eq!(refusing.pass(f._dir.path()), refused);
    assert_eq!(state(f._dir.path()).displaced_by, None);
    refusing.take();
    assert_eq!(refusing.pass(f._dir.path()), refused);
    assert!(refusing.take().is_empty());
}

#[test]
fn a_cloud_rebuilt_empty_gets_everything_again() {
    let f = linked();
    note(&f, "el build usa cargo");
    note(&f, "las pruebas usan tempfile");
    let cloud = Cloud::new();
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 2 });
    cloud.reset();
    cloud.take();
    // nothing changed locally, so the pass only looks at the cloud once something new is written
    note(&f, "el CI corre en Linux");
    assert_eq!(cloud.pass(f._dir.path()), Pass::Uploaded { ops: 3 });
    let calls = cloud.take();
    assert_eq!(puts(&calls).len(), 8);
    assert_eq!(op_ids(&posts(&calls)[0]), [1, 2, 3]);
}

#[test]
#[cfg_attr(windows, ignore = "fakes a Unix program, socket or path")]
fn a_pass_with_a_budget_stops_when_it_is_spent_and_keeps_what_went_up() {
    let f = linked();
    f.engine
        .set_quota(
            f.person,
            Quota {
                max: 1000,
                window_secs: 3600,
            },
        )
        .unwrap();
    for i in 0..450 {
        note(&f, &format!("nota número {i} sobre el tema {}", i * 7));
    }
    // 3 s a call but the tables' (eight, one a table), as curl would with less: cut at its
    // `max-time` (exit 28)
    let bin = f._dir.path().join("bin");
    let curl = fakes::fake_cloud_curl(
        &bin,
        r#"case "$config" in *'/v1/tables"'*) ;; *)
t=$(printf '%s\n' "$config" | sed -n 's/^max-time = //p')
if [ "$t" -lt 3 ]; then sleep "$t"; exit 28; fi
sleep 3;; esac"#,
    );
    let start = std::time::Instant::now();
    let pass = sync(
        f._dir.path(),
        &*clio_memory::cloud::http::curl_call_within(curl, 10),
    );
    let took = start.elapsed();
    // GET, the tables and the first two pieces of five fit in 10 s; the third is cut
    assert_eq!(pass, Pass::Offline("tiempo agotado".into()));
    assert!(took < std::time::Duration::from_millis(11_500), "{took:?}");
    assert_eq!(fakes::posted_ops(&bin).len(), 3);
    let st = state(f._dir.path());
    assert_eq!(st.uploaded_op, 200);
    assert_eq!(st.last_error.as_deref(), Some("tiempo agotado"));
}

// Attack round, I1: `op_mark` of an operation this memory lacks is None, so a state of
// `{last_op: 1e9, last_op_hash: null}` passed the divergence check, `uploaded_op` jumped to 1e9
// and nothing was ever sent again.
#[test]
fn a_cloud_ahead_or_without_a_hash_is_not_this_log() {
    for (last_op, hash) in [
        (1_000_000_000, Value::Null),
        (3, json!("x")),
        (1, Value::Null),
    ] {
        let f = linked();
        note(&f, "el build usa cargo");
        note(&f, "las pruebas usan tempfile");
        let cloud = Cloud::answering(move |s| {
            (s.path == "/v1/state").then(|| {
                Ok((
                    200,
                    json!({"protocol": 1, "worker_version": 1, "writer": null,
                        "last_op": last_op, "last_op_hash": hash, "last_decision": 0, "tables": {}})
                    .to_string(),
                ))
            })
        });
        assert_eq!(
            cloud.pass(f._dir.path()),
            Pass::Refused("diverged".into()),
            "{last_op}"
        );
        assert!(cloud.take().iter().all(|c| c.method == "GET"));
        let st = state(f._dir.path());
        assert_eq!(st.uploaded_op, 0);
        assert_eq!(st.last_error.as_deref(), Some("diverged"));
        assert_eq!(pending(f._dir.path()), 2);
    }
}

// Attack round, M4: joining another cloud kept the old one's upload state, so every pass to the
// new cloud was `Nothing` while it stayed empty.
#[test]
fn another_cloud_gets_everything_from_the_start() {
    let f = linked();
    note(&f, "el build usa cargo");
    note(&f, "las pruebas usan tempfile");
    assert_eq!(Cloud::new().pass(f._dir.path()), Pass::Uploaded { ops: 2 });
    // the same cloud saved again keeps its state
    save(f._dir.path(), &cfg("portatil")).unwrap();
    assert_eq!(state(f._dir.path()).uploaded_op, 2);
    let mut other = cfg("portatil");
    other.url = "https://otra.example.workers.dev".into();
    save(f._dir.path(), &other).unwrap();
    let second = Cloud::new();
    assert_eq!(second.pass(f._dir.path()), Pass::Uploaded { ops: 2 });
    assert_eq!(puts(&second.take()).len(), 8);
}

// Attack round, M2: a 300 MB answer was read whole into the agent's process.
#[test]
#[cfg(unix)]
fn an_answer_past_64_mb_is_not_read_whole() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let curl = dir.path().join("curl");
    std::fs::write(
        &curl,
        "#!/bin/sh\ncat > /dev/null\nhead -c 70000000 /dev/zero | tr '\\0' ' '\nprintf '{}\\n200'\n",
    )
    .unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let got =
        clio_memory::cloud::http::curl_call(curl, 30)(&cfg("portatil"), "GET", "/v1/state", None);
    assert_eq!(got, Err("la respuesta pasa de 64 MB".into()));
}

#[test]
fn sectors_go_up_only_to_a_worker_that_keeps_them() {
    let sectored = || {
        let f = linked();
        let m = note(&f, "el build usa cargo");
        let s = f
            .engine
            .create_sector("Trabajo", "#3366ff", f.person)
            .unwrap();
        f.engine.change_sector(s, &[m], &[], f.person).unwrap();
        f
    };
    let sent = |calls: &[Seen]| {
        puts(calls)
            .into_iter()
            .filter(|(t, _)| t.starts_with("sector"))
            .collect::<Vec<_>>()
    };

    // a Worker of version 1 refuses tables it does not know: they stay here, and do not count
    // as changed on the next pass
    let f = sectored();
    let old = Cloud::new();
    assert_eq!(old.pass(f._dir.path()), Pass::Uploaded { ops: 1 });
    assert!(sent(&old.take()).is_empty());
    assert_eq!(old.pass(f._dir.path()), Pass::Nothing);

    let f = sectored();
    let new = Cloud::answering(|s| {
        (s.method == "GET").then(|| {
            Ok((
                200,
                json!({"protocol": 1, "worker_version": 3, "writer": null, "last_op": 0,
                       "last_op_hash": null, "last_decision": 0, "tables": {}})
                .to_string(),
            ))
        })
    });
    assert_eq!(new.pass(f._dir.path()), Pass::Uploaded { ops: 1 });
    let sent: std::collections::BTreeMap<_, _> = sent(&new.take()).into_iter().collect();
    assert_eq!(sent["sectors"][0]["name"], "Trabajo");
    assert_eq!(sent["sector_memories"][0]["memory"], 1);
}
