//! Delivery 3: the hive's memory copied to this machine, for when there is no connection. It lives
//! in `<data>/copia/memory.db` and only this module writes it (and the vectors the daemon adds).
//! Each refresh rebuilds it whole from the hive's export, so what the hive purged never survives
//! here. `shortcut: the copy is rebuilt whole each time it is behind; apply ops one by one when
//! memories pass a few thousand`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use super::remote::Remote;
use crate::agent::memory::DB_FILE;
use crate::{Clock, Engine, OpenMode, SystemClock};

/// The copy's folder, inside the memory's.
pub const COPY_DIR: &str = "copia";
/// Where the next copy is built before it takes the place of the last one.
const NEXT_DIR: &str = "copia-nueva";
/// Where the last copy goes while the new one takes its place (readers may still have it open).
const OLD_DIR: &str = "copia-vieja";

/// `<data>/copia`: a folder like the memory's, whose `memory.db` is the copy.
pub fn dir(data: &Path) -> PathBuf {
    data.join(COPY_DIR)
}

/// The last operation the copy has; 0 without a copy.
pub fn seq(data: &Path) -> i64 {
    Engine::open(
        &dir(data).join(DB_FILE),
        OpenMode::ReadOnly,
        Arc::new(SystemClock),
    )
    .and_then(|e| e.last_op())
    .unwrap_or(0)
}

/// Every page of `GET /v1/copy`, as one export: the header and the small tables of the last page
/// (the newest), with every operation and decision of all of them, in the export's order.
pub fn fetch(remote: &Remote) -> Result<Vec<String>, String> {
    let (mut after, mut decisions) = (0_i64, 0_i64);
    let mut logged: Vec<String> = Vec::new();
    let mut order: HashMap<String, usize> = HashMap::new();
    let mut tables: Vec<String>;
    loop {
        let page = remote.get(&format!("/v1/copy?after={after}&decisions={decisions}"))?;
        let lines = page["lines"]
            .as_array()
            .ok_or("la colmena contestó una copia que no se entiende")?;
        tables = Vec::new();
        for line in lines.iter().filter_map(Value::as_str) {
            let kind = kind_of(line);
            let next = order.len();
            order.entry(kind.clone()).or_insert(next);
            if kind == "operation" || kind == "decision" {
                logged.push(line.to_owned());
            } else {
                tables.push(line.to_owned());
            }
        }
        let (a, d) = (page["last_op"].as_i64(), page["last_decision"].as_i64());
        if page["more"].as_bool() != Some(true) {
            break;
        }
        // a page that moves neither cursor would loop for ever
        match (a, d) {
            (Some(a), Some(d)) if (a, d) != (after, decisions) => (after, decisions) = (a, d),
            _ => return Err("la colmena repitió la misma página de la copia".into()),
        }
    }
    let mut all: Vec<String> = tables.into_iter().chain(logged).collect();
    // a type the first pages did not have goes after the ones they did, as it came
    all.sort_by_key(|l| order.get(&kind_of(l)).copied().unwrap_or(usize::MAX));
    Ok(all)
}

fn kind_of(line: &str) -> String {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|v| v["type"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The copy rebuilt from `lines` (an export): restored into a new folder, given the vectors of the
/// old copy for the memories whose text did not change, then put in its place. The old one is
/// deleted, or (when something still has it open, on Windows) on the next refresh. The new
/// copy's last operation.
pub fn rebuild(data: &Path, lines: &[String]) -> Result<i64, String> {
    // what a refresh that died left behind
    for left in [NEXT_DIR, OLD_DIR] {
        let _ = std::fs::remove_dir_all(data.join(left));
    }
    let next = data.join(NEXT_DIR);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    super::restore::restore(&next, lines, clock.clone())?;
    let old = dir(data).join(DB_FILE);
    if old.exists()
        && let Err(e) = crate::sqlite::carry_vectors(&next.join(DB_FILE), &old)
    {
        // the vectors are computed again; the copy is still good
        eprintln!("clio-memory: copia: no se pasaron los vectores: {e}");
    }
    let last = Engine::open(&next.join(DB_FILE), OpenMode::ReadOnly, clock)
        .and_then(|e| e.last_op())
        .map_err(|e| e.to_string())?;
    let current = dir(data);
    if current.exists() {
        std::fs::rename(&current, data.join(OLD_DIR))
            .map_err(|e| format!("copia: no se pudo apartar la anterior: {e}"))?;
    }
    std::fs::rename(&next, &current).map_err(|e| format!("copia: {e}"))?;
    let _ = std::fs::remove_dir_all(data.join(OLD_DIR));
    Ok(last)
}

/// The copy brought up to the hive, when it is behind `hive_seq` (or always, with `None`). The
/// copy's last operation.
pub fn refresh(data: &Path, remote: &Remote, hive_seq: Option<i64>) -> Result<i64, String> {
    let here = seq(data);
    if hive_seq.is_some_and(|s| s <= here) {
        return Ok(here);
    }
    rebuild(data, &fetch(remote)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(v: Value) -> String {
        v.to_string()
    }

    #[test]
    fn the_pages_make_one_export_in_its_order() {
        use serde_json::json;
        let pages = std::sync::Mutex::new(vec![
            json!({"lines": [
                line(json!({"type": "header", "n": 1})),
                line(json!({"type": "scope", "id": 1})),
                line(json!({"type": "operation", "id": 1})),
                line(json!({"type": "operation", "id": 2})),
                line(json!({"type": "decision", "id": 1})),
            ], "last_op": 2, "last_decision": 1, "more": true}),
            json!({"lines": [
                line(json!({"type": "header", "n": 2})),
                line(json!({"type": "scope", "id": 1})),
                line(json!({"type": "scope", "id": 2})),
                line(json!({"type": "operation", "id": 3})),
                line(json!({"type": "pin", "id": 3})),
            ], "last_op": 3, "last_decision": 1, "more": false}),
        ]);
        let remote = Remote::with_call(
            crate::cloud::Config {
                url: "https://colmena.test".into(),
                token: "t".into(),
                device: "portatil".into(),
                account: None,
                hive: true,
            },
            Box::new(move |_, _, path, _| {
                let page = pages.lock().expect("pages").remove(0);
                assert!(path.starts_with("/v1/copy?after="), "{path}");
                Ok((200, page.to_string()))
            }),
        );
        let types: Vec<String> = fetch(&remote)
            .expect("export")
            .iter()
            .map(|l| {
                let v: Value = serde_json::from_str(l).expect("json");
                format!(
                    "{}{}",
                    v["type"].as_str().unwrap_or(""),
                    v["id"].as_i64().or(v["n"].as_i64()).unwrap_or(0)
                )
            })
            .collect();
        assert_eq!(
            types,
            [
                "header2",
                "scope1",
                "scope2",
                "operation1",
                "operation2",
                "operation3",
                "decision1",
                "pin3"
            ]
        );
    }

    /// A model of two dimensions that is never asked anything.
    struct Two;
    impl crate::Embedder for Two {
        fn model_id(&self) -> &str {
            "m"
        }
        fn dim(&self) -> usize {
            2
        }
        fn embed(&self, _: &[&str]) -> crate::Result<Vec<Vec<f32>>> {
            Err(crate::Error::Embedding("not here".into()))
        }
    }

    // A memory saved on a file, exported as the hive would serve it: the copy has it, and a
    // second rebuild keeps the vector the first one was given.
    #[test]
    fn a_rebuild_takes_the_export_and_keeps_the_vectors() {
        let src = tempfile::tempdir().expect("dir");
        let mut s = crate::tools::Session::new(src.path().to_path_buf(), None, "mcp:prueba".into());
        let said = s
            .call(
                "memory_save",
                &serde_json::json!({"text": "El riego de la terraza es a las siete", "kind": "semantic"}),
            )
            .expect("saved");
        assert!(said.starts_with("saved"), "{said}");
        let mut out = Vec::new();
        Engine::open(
            &src.path().join(DB_FILE),
            OpenMode::ReadOnly,
            Arc::new(SystemClock),
        )
        .and_then(|e| e.export(&mut out).map(drop))
        .expect("export");
        let lines: Vec<String> = String::from_utf8_lossy(&out)
            .lines()
            .map(str::to_owned)
            .collect();

        let data = tempfile::tempdir().expect("dir");
        assert_eq!(seq(data.path()), 0);
        let last = rebuild(data.path(), &lines).expect("rebuilt");
        assert!(last > 0);
        assert_eq!(seq(data.path()), last);
        let copy = Engine::open(
            &dir(data.path()).join(DB_FILE),
            OpenMode::ReadWrite,
            Arc::new(SystemClock),
        )
        .expect("copy")
        .with_embedder(Arc::new(Two));
        let id = copy.waiting_for_vectors("m", 8).expect("waiting")[0].0;
        let v = crate::Vectors::given("m", 2, vec![(id, vec![0.6, 0.8])]).expect("vectors");
        assert_eq!(copy.store_vectors(v).expect("stored"), 1);
        drop(copy);

        rebuild(data.path(), &lines).expect("rebuilt again");
        let copy = Engine::open(
            &dir(data.path()).join(DB_FILE),
            OpenMode::ReadOnly,
            Arc::new(SystemClock),
        )
        .expect("copy");
        assert!(
            copy.waiting_for_vectors("m", 8)
                .expect("waiting")
                .is_empty()
        );
        assert!(!data.path().join(NEXT_DIR).exists() && !data.path().join(OLD_DIR).exists());
    }
}
