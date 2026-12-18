//! clio-memory in the cloud: the local config and the link code that carries it to another machine,
//! and the pass that uploads what the cloud lacks.

mod config;
pub mod copy;
pub mod http;
pub mod join;
pub mod offline;
pub mod pending;
pub mod remote;
pub mod restore;
mod sync;

use std::path::Path;
use std::sync::Arc;

use crate::secrets::find_secret;

pub use config::*;
pub use sync::*;

/// The Worker as `setup cloud` deploys it into the person's own account: nothing of any account is
/// in them (`wrangler.jsonc` carries `DATABASE_ID_PLACEHOLDER` where the database's id goes).
pub const WORKER_FILES: [(&str, &str); 3] = [
    ("worker.js", include_str!("../../cloud/worker.js")),
    ("schema.sql", include_str!("../../cloud/schema.sql")),
    ("wrangler.jsonc", include_str!("../../cloud/wrangler.jsonc")),
];

/// The hive (delivery 2) as `setup cloud` deploys it with CLIO_HIVE=1, by path in the folder
/// Wrangler runs in; `None` in a binary built without it (see `hive-worker` in Cargo.toml).
#[cfg(feature = "hive-worker")]
pub const HIVE_FILES: Option<[(&str, &[u8]); 4]> = Some([
    (
        "wrangler.jsonc",
        include_bytes!("../../cloud/hive/deploy.jsonc"),
    ),
    ("schema.sql", include_bytes!("../../cloud/schema.sql")),
    (
        "worker/worker.js",
        include_bytes!("../../cloud/hive/dist/worker.js"),
    ),
    (
        "worker/hive.wasm",
        include_bytes!("../../cloud/hive/dist/hive.wasm"),
    ),
]);
#[cfg(not(feature = "hive-worker"))]
pub const HIVE_FILES: Option<[(&str, &[u8]); 4]> = None;

/// What `wrangler.jsonc` says instead of the id of the person's database.
pub const DATABASE_ID_PLACEHOLDER: &str = "REPLACE-WITH-THE-ID-FROM-wrangler-d1-create";

/// Memories that look like they carry a secret (id, and title or first words), and the ids of
/// those of them flagged through an operation's reason.
pub type Tainted = (Vec<(i64, String)>, Vec<i64>);

/// The memories whose texts in what goes up (the whole log: every snapshot, the reasons of the
/// operations and decisions that touched them) `find_secret` flags today, each with its id and
/// its title (or its first words), by the rule a restore uses; and those of them flagged through
/// an operation's reason, which a purge does not empty. Nothing when there is no memory yet.
pub fn tainted(data: &Path) -> Result<Tainted, String> {
    let db = data.join(crate::agent::memory::DB_FILE);
    if !db.exists() {
        return Ok(Default::default());
    }
    let engine = crate::Engine::open(&db, crate::OpenMode::ReadOnly, Arc::new(crate::SystemClock))
        .map_err(|e| format!("{}: {e}", db.display()))?;
    let mut out = Vec::new();
    engine.export(&mut out).map_err(|e| e.to_string())?;
    let records = String::from_utf8_lossy(&out)
        .lines()
        .map(|l| serde_json::from_str(l).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(restore::tainted_in(&records))
}

/// How a memory that looks like it carries a secret is named: its title, or its first words, and
/// never the part that looks like a secret.
fn name(title: Option<&str>, content: &str) -> String {
    let words = |s: &str| {
        s.split_whitespace()
            .take_while(|w| !find_secret(w))
            .take(6)
            .collect::<Vec<_>>()
            .join(" ")
    };
    match title {
        Some(t) if !find_secret(t) => t.to_owned(),
        Some(t) => words(t),
        None => words(content),
    }
}
