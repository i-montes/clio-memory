//! Joining the hive (delivery 2, Task 8): this machine's own memory goes up once, and then its
//! file is set aside. The first machine brings its whole log into the empty hive (ids, history,
//! pins, the person's blocks): the copy in D1 goes on from it. A later machine's memory is not
//! the hive's, so each of its active memories goes up as a new save, through the same rules as
//! any agent's (`shortcut: they take the date they go up, not the one they were saved; keep the
//! original once the engine can be told it`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::remote::{Caller, Remote};
use crate::agent::memory::DB_FILE;
use crate::model::{ActorKind, MemoryType, State};
use crate::{Embedder, Engine, OpenMode, SystemClock};

/// What the memory file becomes once it is in the hive (kept, never deleted).
pub const SET_ASIDE: &str = "memory.db.antes-de-la-colmena";
/// Who signs what goes up when its own author cannot (a person, an importer).
const STAND_IN: &str = "agente";

#[derive(Debug, PartialEq)]
pub enum Brought {
    /// No memory on this machine.
    Nothing,
    /// The whole log, into an empty hive: its operations.
    Restored(u64),
    /// Each active memory as a new save. `left` are those the hive refused, with why.
    Saved { saved: usize, left: Vec<String> },
}

/// This machine's memory into the hive, then the vectors the hive lacks (with `embedder`, the
/// hive's model). The file is set aside only when everything went up but what looks like a
/// secret: a run again saves nothing twice (the same text is already known).
pub fn bring(
    remote: &Remote,
    data: &Path,
    embedder: Option<&dyn Embedder>,
) -> Result<(Brought, usize), String> {
    let db = data.join(DB_FILE);
    if !db.exists() {
        return Ok((Brought::Nothing, 0));
    }
    let aside = data.join(SET_ASIDE);
    if aside.exists() {
        return Err(format!(
            "{} ya existe: muévelo a otro lado y vuelve a correrlo",
            aside.display()
        ));
    }
    let engine = Engine::open(&db, OpenMode::ReadOnly, Arc::new(SystemClock))
        .map_err(|e| format!("{}: {e}", db.display()))?;
    let seq = remote.state()?["seq"]
        .as_i64()
        .ok_or("la colmena contestó algo que no se entiende")?;
    let brought = if seq == 0 {
        let mut out = Vec::new();
        engine.export(&mut out).map_err(|e| e.to_string())?;
        Brought::Restored(remote.import(&String::from_utf8_lossy(&out))?)
    } else {
        save_each(remote, &engine)?
    };
    drop(engine);
    let vectors = match embedder {
        // best effort: what is left waits for the next write
        Some(e) => remote
            .fill_vectors(
                &Caller {
                    project: None,
                    actor: STAND_IN,
                    channel: None,
                },
                e,
            )
            .unwrap_or(0),
        None => 0,
    };
    let done = match &brought {
        Brought::Saved { left, .. } => left.iter().all(|why| why.contains("secreto")),
        _ => true,
    };
    if done {
        for suffix in ["", "-wal", "-shm"] {
            let from = data.join(format!("{DB_FILE}{suffix}"));
            if from.exists() {
                std::fs::rename(&from, data.join(format!("{SET_ASIDE}{suffix}")))
                    .map_err(|e| format!("{}: {e}", from.display()))?;
            }
        }
    }
    Ok((brought, vectors))
}

/// Every active memory of the file as a `memory_save`, in the project it was saved in, signed
/// by the agent that saved it. A refusal (a secret, a quota) is noted and the rest go on; the
/// hive out of reach stops it.
fn save_each(remote: &Remote, engine: &Engine) -> Result<Brought, String> {
    let actors: HashMap<_, _> = engine
        .actors()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|a| (a.id, a))
        .collect();
    let (mut saved, mut left) = (0, Vec::new());
    for scope in engine.scopes().map_err(|e| e.to_string())? {
        let project = scope.name.strip_prefix("proyecto:");
        let memories = engine
            .list(scope.id, Some(State::Active), None)
            .map_err(|e| e.to_string())?;
        for m in memories {
            let actor = match actors.get(&m.actor) {
                Some(a) if a.kind == ActorKind::Agent => a.name.as_str(),
                _ => STAND_IN,
            };
            let mut args = Map::new();
            args.insert("text".into(), json!(m.content));
            let kind = if m.kind == MemoryType::Procedural {
                "procedural"
            } else {
                "semantic"
            };
            args.insert("kind".into(), json!(kind));
            if let Some(t) = &m.title {
                args.insert("title".into(), json!(t));
            }
            if let Some(Value::String(c)) = m.category.map(|c| json!(c)) {
                args.insert("category".into(), json!(c.to_lowercase()));
            }
            let who = Caller {
                project,
                actor,
                channel: m.channel.as_deref(),
            };
            match remote.call(&who, None, "memory_save", &args, None) {
                Ok(_) => saved += 1,
                Err(why) if why == super::remote::OFFLINE || why.starts_with("la colmena") => {
                    return Err(why);
                }
                Err(why) => left.push(format!("m{}: {why}", m.id.0)),
            }
        }
    }
    Ok(Brought::Saved { saved, left })
}
