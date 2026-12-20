//! Delivery 3: what a machine joined to the hive writes without a connection. Each write is kept
//! as the call itself in `<data>/pending/`, in order, and goes up as that call once the hive
//! answers again (`upload`). The copy never writes on its own: it would hold memories the hive
//! does not know, with ids of its own.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::remote::{Caller, OFFLINE, Remote};

/// `<data>/pending`.
pub const DIR: &str = "pending";
/// The next number, which never goes back: the hive remembers a pending id for 30 days.
const NEXT: &str = ".next";
const LOCK: &str = ".lock";
/// Random, made once per data folder.
const NONCE: &str = ".nonce";
/// What the hive refused, kept for the person (30 days).
pub const REJECTED: &str = "rejected";
/// What the last upload did, said once by the next `memory_context`.
const REPORT: &str = "report.txt";
const KEEP_REJECTED: i64 = 30 * 86_400;

/// One write made without a connection.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    /// `p3`: what the agent was told.
    pub id: String,
    /// This data folder's own mark (`.nonce`), so the hive's key for it (`id` with it, by device)
    /// is never another machine's, even when two have the same name. Given by `add`.
    #[serde(default)]
    pub nonce: String,
    pub tool: String,
    pub args: Map<String, Value>,
    /// When it was written: the hive runs it at this moment.
    pub at: i64,
    pub project: Option<String>,
    pub actor: String,
    /// The channel it was written in; none in a write kept before channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// Each memory it changes, with its `content_hash` as the copy had it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hashes: Vec<(i64, String)>,
}

pub fn dir(data: &Path) -> PathBuf {
    data.join(DIR)
}

fn path_of(data: &Path, n: u64) -> PathBuf {
    dir(data).join(format!("{n:08}.json"))
}

/// Keeps `p` (without its `id`, which is given here): its id, as the agent is told it.
pub fn add(data: &Path, mut p: Pending) -> Result<String, String> {
    let d = dir(data);
    crate::platform::private_dir_builder()
        .recursive(true)
        .create(&d)
        .map_err(|e| format!("pendientes: {e}"))?;
    let _lock = crate::platform::lock(&d.join(LOCK)).map_err(|e| e.to_string())?;
    let next = std::fs::read_to_string(d.join(NEXT))
        .ok()
        .and_then(|n| n.trim().parse::<u64>().ok())
        .unwrap_or(1);
    p.id = format!("p{next}");
    p.nonce = nonce(&d)?;
    let text = serde_json::to_string(&p).map_err(|e| e.to_string())?;
    write_private(&path_of(data, next), &text)?;
    write_private(&d.join(NEXT), &(next + 1).to_string())?;
    Ok(p.id)
}

/// This folder's mark, made the first time.
fn nonce(d: &Path) -> Result<String, String> {
    if let Ok(n) = std::fs::read_to_string(d.join(NONCE))
        && n.trim().len() == 16
    {
        return Ok(n.trim().to_owned());
    }
    let bytes = crate::platform::random_bytes().map_err(|e| e.to_string())?;
    let n: String = bytes[..8].iter().map(|b| format!("{b:02x}")).collect();
    write_private(&d.join(NONCE), &n)?;
    Ok(n)
}

impl Pending {
    /// What the hive remembers it by: `p3-<nonce>`.
    pub fn key(&self) -> String {
        format!("{}-{}", self.id, self.nonce)
    }
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = crate::platform::create_private_file(&tmp).map_err(|e| e.to_string())?;
    f.write_all(text.as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("pendientes: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("pendientes: {e}"))
}

/// The pending writes, oldest first, with their files.
pub fn list(data: &Path) -> Vec<(PathBuf, Pending)> {
    let Ok(read) = std::fs::read_dir(dir(data)) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = read
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|f| {
            let p = serde_json::from_str(&std::fs::read_to_string(&f).ok()?).ok()?;
            Some((f, p))
        })
        .collect()
}

/// `clio-memory pending drop p3`: the write is discarded (it never goes up).
pub fn drop_one(data: &Path, id: &str) -> Result<(), String> {
    let _lock = crate::platform::lock(&dir(data).join(LOCK)).map_err(|e| e.to_string())?;
    let (file, _) = list(data)
        .into_iter()
        .find(|(_, p)| p.id == id)
        .ok_or_else(|| format!("no hay una pendiente {id}"))?;
    std::fs::remove_file(file).map_err(|e| e.to_string())
}

/// The pending writes as `memory_context` and `memory_search` show them, apart: `None` without any.
pub fn shown(data: &Path) -> Option<String> {
    let all = list(data);
    if all.is_empty() {
        return None;
    }
    let lines: Vec<String> = all
        .iter()
        .map(|(_, p)| {
            let what = p
                .args
                .get("text")
                .and_then(Value::as_str)
                .map(|t| t.chars().take(80).collect::<String>())
                .unwrap_or_default();
            format!("[{}] {} {what}", p.id, p.tool)
        })
        .collect();
    Some(format!(
        "Pendientes (suben al volver la conexión):\n{}",
        lines.join("\n")
    ))
}

/// What the last upload did, once: read and forgotten.
pub fn take_report(data: &Path) -> Option<String> {
    let path = dir(data).join(REPORT);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(path);
    Some(text).filter(|t| !t.trim().is_empty())
}

/// Every pending write up to the hive, in order, each at its moment and over what its machine saw.
/// Stops at the first one the hive does not answer (the rest wait for the next time). What the
/// hive refused goes to `rejected/`. A line for the next `memory_context`, when something went up.
pub fn upload(data: &Path, remote: &Remote) -> Result<Option<String>, String> {
    let d = dir(data);
    if !d.exists() {
        return Ok(None);
    }
    // one upload at a time, also between the daemon and a call that has to wait for it
    let _lock = crate::platform::lock(&d.join(LOCK)).map_err(|e| e.to_string())?;
    let (mut up, mut refused, mut review) = (Vec::new(), Vec::new(), Vec::new());
    let mut cut = None;
    for (file, p) in list(data) {
        let who = Caller {
            project: p.project.as_deref(),
            actor: &p.actor,
            channel: p.channel.as_deref(),
        };
        match remote.call_pending(&who, &p) {
            Err(e) if e == OFFLINE => {
                cut = Some(e);
                break;
            }
            Ok(answer) => {
                let new = answer
                    .split("(m")
                    .nth(1)
                    .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
                    .filter(|n| !n.is_empty());
                up.push(match new {
                    Some(n) => format!("{}→m{n}", p.id),
                    None => p.id.clone(),
                });
                if answer.contains("para revisar") {
                    review.push(p.id.clone());
                }
                std::fs::remove_file(&file).map_err(|e| e.to_string())?;
            }
            Err(why) => {
                refused.push(format!("{}: {why}", p.id));
                let r = d.join(REJECTED);
                crate::platform::private_dir_builder()
                    .recursive(true)
                    .create(&r)
                    .map_err(|e| e.to_string())?;
                if let Some(name) = file.file_name() {
                    std::fs::rename(&file, r.join(name)).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    prune_rejected(data);
    if up.is_empty() && refused.is_empty() {
        return match cut {
            Some(e) => Err(e),
            None => Ok(None),
        };
    }
    let mut line = format!(
        "Al volver la conexión: {} {}",
        up.len(),
        if up.len() == 1 { "subida" } else { "subidas" }
    );
    if !up.is_empty() {
        line.push_str(&format!(" ({})", up.join(", ")));
    }
    if !review.is_empty() {
        line.push_str(&format!(", para revisar: {}", review.join(", ")));
    }
    if !refused.is_empty() {
        line.push_str(&format!(
            ", {} {} ({})",
            refused.len(),
            if refused.len() == 1 {
                "negada"
            } else {
                "negadas"
            },
            refused.join("; ")
        ));
    }
    let report = d.join(REPORT);
    let before = std::fs::read_to_string(&report).unwrap_or_default();
    write_private(&report, &format!("{before}{line}\n"))?;
    Ok(Some(line))
}

/// Refused writes older than 30 days go.
fn prune_rejected(data: &Path) {
    let Ok(read) = std::fs::read_dir(dir(data).join(REJECTED)) else {
        return;
    };
    let old = std::time::Duration::from_secs(KEEP_REJECTED as u64);
    for e in read.flatten() {
        if e.metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > old)
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(text: &str) -> Pending {
        Pending {
            id: String::new(),
            nonce: String::new(),
            tool: "memory_save".into(),
            args: json!({"text": text, "kind": "semantic"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            at: 100,
            project: Some("pruebas".into()),
            actor: "mcp:prueba".into(),
            channel: None,
            hashes: Vec::new(),
        }
    }

    #[test]
    fn ids_never_go_back_and_order_is_kept() {
        let t = tempfile::tempdir().expect("dir");
        assert_eq!(add(t.path(), write("uno")).expect("p1"), "p1");
        assert_eq!(add(t.path(), write("dos")).expect("p2"), "p2");
        drop_one(t.path(), "p2").expect("dropped");
        // a dropped (or uploaded) id is never given again
        assert_eq!(add(t.path(), write("tres")).expect("p3"), "p3");
        let all = list(t.path());
        let ids: Vec<&str> = all.iter().map(|(_, p)| p.id.as_str()).collect();
        assert_eq!(ids, ["p1", "p3"]);
        // one mark for the folder, another folder's is another
        assert_eq!(all[0].1.nonce.len(), 16);
        assert_eq!(all[0].1.nonce, all[1].1.nonce);
        let other = tempfile::tempdir().expect("dir");
        let theirs = add(other.path(), write("uno")).expect("p1");
        let (_, theirs) = list(other.path())
            .into_iter()
            .find(|(_, p)| p.id == theirs)
            .expect("p1");
        assert_ne!(theirs.key(), all[0].1.key());
        assert!(shown(t.path()).is_some_and(|s| s.contains("[p3] memory_save tres")));
        assert!(drop_one(t.path(), "p9").is_err());
    }
}
