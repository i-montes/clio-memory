//! clio-memory in the cloud: the local config and the link code that carries it to another machine,
//! and the pass that uploads what the cloud lacks.

mod config;
pub mod http;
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

/// What `wrangler.jsonc` says instead of the id of the person's database.
pub const DATABASE_ID_PLACEHOLDER: &str = "REPLACE-WITH-THE-ID-FROM-wrangler-d1-create";

/// The live memories (purged ones are gone) whose content, title or topic `find_secret` flags
/// today, each with its id and its title (or its first words, when it has none). Nothing when
/// there is no memory yet.
pub fn tainted(data: &Path) -> Result<Vec<(i64, String)>, String> {
    let db = data.join(crate::agent::memory::DB_FILE);
    if !db.exists() {
        return Ok(Vec::new());
    }
    let engine = crate::Engine::open(&db, crate::OpenMode::ReadOnly, Arc::new(crate::SystemClock))
        .map_err(|e| format!("{}: {e}", db.display()))?;
    let mut found = Vec::new();
    for scope in engine.scopes().map_err(|e| e.to_string())? {
        for m in engine
            .list(scope.id, None, None)
            .map_err(|e| e.to_string())?
        {
            let texts = [Some(&m.content), m.title.as_ref(), m.topic_key.as_ref()];
            if texts.into_iter().flatten().any(|t| find_secret(t)) {
                found.push((m.id.0, name(m.title.as_deref(), &m.content)));
            }
        }
    }
    found.sort();
    Ok(found)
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
