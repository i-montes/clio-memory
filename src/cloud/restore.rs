//! `setup cloud --restore`: the cloud's export, page after page, into an empty memory. What looks
//! like a secret today comes back purged (S-18 is not loosened): its texts emptied and a `Purge`
//! after the log, which the next pass of the device that writes uploads, so the cloud purges it too.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use super::http::Call;
use super::{Config, PROTOCOL, State, state_path};
use crate::agent::memory::{DB_FILE, private_dir};
use crate::restore::row_has_secret;
use crate::secrets::find_secret;
use crate::sqlite::{SYSTEM_ACTOR, scrub};
use crate::transfer::ExportRecord;
use crate::{
    ActorId, ActorKind, Clock, Engine, Error, ExportSummary, MemoryId, MemoryRow, OpId, OpKind,
    OpenMode, Operation, SystemClock,
};

/// What `import` says of a memory that is not empty.
pub const NOT_EMPTY: &str = "the database already has data: import restores into a new, empty file";

/// The reason of the `Purge` a restore adds.
pub const PURGE_REASON: &str = "restore: looked like a secret";

/// Records asked for in one page of `GET /v1/export`.
const PAGE: u32 = 500;

/// How far past the state's `last_op` and `last_decision` the export may go (what the device that
/// writes uploads while the restore reads) before it is taken for a cloud that never ends.
const SLACK: i64 = 10_000;

/// The cloud's memory as it came down.
#[derive(Debug)]
pub struct Fetched {
    /// The export, one JSON record a line, in the engine's order.
    pub lines: Vec<String>,
    /// The memories that look like they carry a secret today: id, and title or first words.
    pub tainted: Vec<(i64, String)>,
    /// Those of them flagged through the reason of an operation: a purge leaves that reason in
    /// the cloud's log (as the engine's does), so it stays there. A decision's reason a purge
    /// empties, here and in the cloud.
    pub in_log: Vec<i64>,
    /// The device that writes to the cloud; `None` when nobody wrote yet.
    pub writer: Option<String>,
    /// The last operation that came down: what the cloud has.
    pub last_op: i64,
}

/// Nothing here yet, as `import` counts it (no scope, no operation, no actor but the system's).
/// Refused with `import`'s own words otherwise.
pub fn check_empty(data: &Path) -> Result<(), String> {
    let db = data.join(DB_FILE);
    if !db.exists() {
        return Ok(());
    }
    let engine = Engine::open(&db, OpenMode::ReadOnly, Arc::new(SystemClock))
        .map_err(|e| format!("{}: {e}", db.display()))?;
    let e = |e: Error| e.to_string();
    let empty = engine.scopes().map_err(e)?.is_empty()
        && engine.last_op().map_err(e)? == 0
        && engine
            .actors()
            .map_err(e)?
            .iter()
            .all(|a| a.kind == ActorKind::System && a.name == SYSTEM_ACTOR);
    if empty { Ok(()) } else { Err(NOT_EMPTY.into()) }
}

/// One GET; the JSON object of a 200.
fn get(cfg: &Config, call: &Call, path: &str) -> Result<Value, String> {
    match call(cfg, "GET", path, None)? {
        (200, body) => serde_json::from_str::<Value>(&body)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| "la nube contestó algo que no se entiende".to_owned()),
        (401, _) => Err("la nube no acepta la clave".into()),
        (s, _) => Err(format!("la nube contestó {s}")),
    }
}

/// The cloud's whole export (every page of `GET /v1/export`, following `next`), and what in it
/// looks like a secret.
pub fn fetch(cfg: &Config, call: &Call) -> Result<Fetched, String> {
    let state = get(cfg, call, "/v1/state")?;
    if state["protocol"].as_u64() != Some(u64::from(PROTOCOL)) {
        return Err(format!(
            "la nube habla otro protocolo ({}): actualiza clio-memory",
            state["protocol"]
        ));
    }
    let int = |k: &str| state[k].as_i64().filter(|n| *n >= 0);
    let (Some(last_op), Some(last_decision)) = (int("last_op"), int("last_decision")) else {
        return Err("la nube contestó algo que no se entiende".into());
    };
    let (mut lines, mut records) = (Vec::new(), Vec::new());
    let mut at = (0, 0);
    let mut log = 0;
    loop {
        let page = get(
            cfg,
            call,
            &format!("/v1/export?op={}&decision={}&limit={PAGE}", at.0, at.1),
        )?;
        let odd = || "la nube mandó una página que no se entiende".to_owned();
        let before = log;
        for r in page["records"].as_array().ok_or_else(odd)? {
            let record: ExportRecord = serde_json::from_value(r.clone())
                .map_err(|e| format!("la nube mandó un registro que no se entiende: {e}"))?;
            if matches!(
                record,
                ExportRecord::Operation(_) | ExportRecord::Decision(_)
            ) {
                log += 1;
            }
            records.push(record);
            lines.push(r.to_string());
        }
        if page["next"].is_null() {
            break;
        }
        match (
            page["next"]["op"].as_i64(),
            page["next"]["decision"].as_i64(),
        ) {
            // A cursor that does not move on would ask for the same page forever, and one that
            // goes past what the cloud said it has, or a log longer than that, never ends.
            // a page is cut only once it is full: one with no log record has no next
            (Some(op), Some(d))
                if log > before
                    && op >= at.0
                    && d >= at.1
                    && (op, d) != at
                    && op <= last_op.saturating_add(SLACK)
                    && d <= last_decision.saturating_add(SLACK)
                    && log <= last_op.saturating_add(last_decision).saturating_add(SLACK) =>
            {
                at = (op, d)
            }
            _ => return Err(odd()),
        }
    }
    let last_op = records
        .iter()
        .filter_map(|r| match r {
            ExportRecord::Operation(op) => Some(op.id.0),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let (tainted, in_log) = tainted_in(&records);
    Ok(Fetched {
        tainted,
        in_log,
        lines,
        writer: state["writer"].as_str().map(str::to_owned),
        last_op,
    })
}

/// The memories `import` would refuse for S-18: a snapshot of theirs, the reason of an operation
/// that touched them, or the reason of that operation's decision looks like a secret. Also those
/// of them flagged through an operation's reason.
pub(super) fn tainted_in(records: &[ExportRecord]) -> super::Tainted {
    let mut touched: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut latest: HashMap<i64, &MemoryRow> = HashMap::new();
    let (mut found, mut in_log) = (BTreeSet::new(), BTreeSet::new());
    for r in records {
        let ExportRecord::Operation(op) = r else {
            continue;
        };
        let memories = memories_of(op);
        if find_secret(&op.reason) {
            in_log.extend(memories.iter().map(|m| m.0));
        }
        for c in &op.changes {
            if row_has_secret(&c.after) || c.before.as_ref().is_some_and(row_has_secret) {
                found.insert(c.memory.0);
            }
            latest.insert(c.memory.0, &c.after);
        }
        touched.insert(op.id.0, memories.iter().map(|m| m.0).collect());
    }
    for r in records {
        if let ExportRecord::Decision(d) = r
            && d.reason.as_deref().is_some_and(find_secret)
        {
            found.extend(d.op.and_then(|o| touched.get(&o.0)).into_iter().flatten());
        }
    }
    found.extend(&in_log);
    let named = found
        .into_iter()
        .map(|m| {
            let name = latest
                .get(&m)
                .map(|row| super::name(row.title.as_deref(), &row.content))
                .unwrap_or_default();
            (m, name)
        })
        .collect();
    (named, in_log.into_iter().collect())
}

fn memories_of(op: &Operation) -> Vec<MemoryId> {
    op.memory
        .into_iter()
        .chain(op.changes.iter().map(|c| c.memory))
        .collect()
}

/// The export with each tainted memory as a purged one, as `purge` leaves it: its snapshots
/// scrubbed, the reasons of its decisions gone, a tainted reason of its operations emptied, its
/// pins, reviews, relations, feedback and places in blocks dropped, and one `Purge` per memory
/// (by the system actor, added when the cloud has none; `now`) after the last operation.
/// Unchanged without tainted memories.
pub fn without(fetched: Fetched, now: i64) -> Result<Vec<String>, String> {
    let gone: HashSet<i64> = fetched.tainted.iter().map(|(m, _)| *m).collect();
    if gone.is_empty() {
        return Ok(fetched.lines);
    }
    let hit = |m: &MemoryId| gone.contains(&m.0);
    let mut records = fetched
        .lines
        .iter()
        .map(|l| serde_json::from_str::<ExportRecord>(l).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let actors = records.iter().filter_map(|r| match r {
        ExportRecord::Actor { id, name, .. } => Some((*id, name == SYSTEM_ACTOR)),
        _ => None,
    });
    let system = match actors.clone().find(|(_, system)| *system) {
        Some((id, _)) => id,
        // the engine makes it on its first own operation: one that never made one has none
        None => {
            let id = ActorId(actors.map(|(id, _)| id.0).max().unwrap_or(0) + 1);
            let at = records
                .iter()
                .rposition(|r| matches!(r, ExportRecord::Actor { .. }))
                .map_or(1, |i| i + 1);
            records.insert(
                at,
                ExportRecord::Actor {
                    id,
                    name: SYSTEM_ACTOR.into(),
                    kind: ActorKind::System,
                    quota_max: u32::MAX,
                    quota_window: 3600,
                },
            );
            id
        }
    };
    records.retain(|r| match r {
        ExportRecord::Pin { memory, .. }
        | ExportRecord::Review { memory, .. }
        | ExportRecord::Feedback { memory, .. }
        | ExportRecord::BlockMemory { memory, .. }
        | ExportRecord::SectorMemory { memory, .. } => !hit(memory),
        ExportRecord::Relation { source, target, .. } => !hit(source) && !hit(target),
        _ => true,
    });

    let mut scope_of = HashMap::new();
    // already purged in the cloud (a reason was what looked like a secret): no second purge
    let mut purged = HashSet::new();
    let mut theirs: HashSet<OpId> = HashSet::new();
    let (mut last, mut next) = (0, 1);
    for (i, r) in records.iter_mut().enumerate() {
        let ExportRecord::Operation(op) = r else {
            continue;
        };
        (last, next) = (i, next.max(op.id.0 + 1));
        if !memories_of(op).iter().any(hit) {
            continue;
        }
        theirs.insert(op.id);
        if find_secret(&op.reason) {
            op.reason.clear();
        }
        if let Some(m) = op.memory.filter(hit) {
            scope_of.entry(m.0).or_insert(op.scope);
        }
        for c in op.changes.iter_mut().filter(|c| hit(&c.memory)) {
            scope_of.insert(c.memory.0, c.after.scope);
            scrub(&mut c.after);
            if let Some(b) = c.before.as_mut() {
                scrub(b);
            }
            purged.remove(&c.memory.0);
        }
        if op.kind == OpKind::Purge {
            purged.extend(op.memory.map(|m| m.0));
        }
    }
    for r in &mut records {
        if let ExportRecord::Decision(d) = r
            && d.op.is_some_and(|o| theirs.contains(&o))
        {
            d.reason = None;
        }
    }
    let mut purges = Vec::new();
    for &(m, _) in fetched.tainted.iter().filter(|(m, _)| !purged.contains(m)) {
        let scope = *scope_of
            .get(&m)
            .ok_or_else(|| format!("m{m} no tiene lugar en la nube"))?;
        purges.push(ExportRecord::Operation(Operation {
            id: OpId(next),
            scope,
            kind: OpKind::Purge,
            memory: Some(MemoryId(m)),
            changes: Vec::new(),
            actor: system,
            reason: PURGE_REASON.into(),
            at: now,
            reverts: None,
            trace_id: None,
        }));
        next += 1;
    }
    records.splice(last + 1..last + 1, purges);
    records
        .iter()
        .map(|r| serde_json::to_string(r).map_err(|e| e.to_string()))
        .collect()
}

/// `lines` into `<data>/memory.db` with `Engine::import`: all or nothing, into an empty memory.
/// The vectors are recomputed later (`import` queues them when there is an embedder).
pub fn restore(
    data: &Path,
    lines: &[String],
    clock: Arc<dyn Clock>,
) -> Result<ExportSummary, String> {
    private_dir(data)?;
    let engine =
        Engine::open(&data.join(DB_FILE), OpenMode::ReadWrite, clock).map_err(|e| e.to_string())?;
    engine
        .import(&mut lines.join("\n").as_bytes())
        .map_err(|e| match e {
            Error::InvalidState => NOT_EMPTY.to_owned(),
            other => other.to_string(),
        })
}

/// After a restore the cloud has every operation up to `uploaded_op`; what comes after it here
/// (the purges `without` added) is what the next pass uploads.
pub fn note_restored(data: &Path, uploaded_op: i64) -> Result<(), String> {
    let st = State {
        uploaded_op,
        ..State::default()
    };
    let value = serde_json::to_value(&st).map_err(|e| e.to_string())?;
    crate::temis::write_private(data, &state_path(data), &value)
}

/// `POST /v1/writer`: this device becomes the one that writes; the one that did is displaced.
pub fn take_over(cfg: &Config, call: &Call) -> Result<(), String> {
    writer(cfg, call, false).map(drop)
}

/// `POST /v1/writer` only if nobody writes yet or this device already does: `Ok(None)` once it
/// writes, `Ok(Some(writer))` when another device does (the cloud's word, not cleaned).
pub fn claim(cfg: &Config, call: &Call) -> Result<Option<String>, String> {
    writer(cfg, call, true)
}

fn writer(cfg: &Config, call: &Call, only_if_free: bool) -> Result<Option<String>, String> {
    let body = json!({ "device": cfg.device, "only_if_free": only_if_free }).to_string();
    match call(cfg, "POST", "/v1/writer", Some(&body))? {
        (200, _) => Ok(None),
        (409, said) => serde_json::from_str::<Value>(&said)
            .ok()
            .and_then(|v| v["writer"].as_str().map(str::to_owned))
            .map(Some)
            .ok_or_else(|| "la nube contestó 409".to_owned()),
        (401, _) => Err("la nube no acepta la clave".into()),
        (s, _) => Err(format!("la nube contestó {s}")),
    }
}
