//! Restoring an export with its original ids, record by record, for both stores: the file
//! (`sqlite`) and the hive's (`sqlhost`). Every check lives here once, so neither can take in
//! what the other would refuse.

use std::collections::HashSet;

use crate::error::{Error, Result};
use crate::model::{ActorKind, Change, MemoryId, MemoryRow, OpKind, Origin};
use crate::normalize::{content_hash, normalize};
use crate::secrets::find_secret;
use crate::sql::{SYSTEM_ACTOR, dec, enc};
use crate::sqlhost::SqlValue;
use crate::telemetry::acceptable;
use crate::transfer::ExportRecord;

macro_rules! p {
    ($($v:expr),* $(,)?) => { &[$(SqlValue::from(($v).clone())),*] };
}

pub(crate) const DECISION_COLS: &str =
    "id, scope, op, provider, mode, status, choice, confidence, reason, acted, at";

/// What a restore needs of the store's open transaction.
pub(crate) trait RestoreTx {
    fn execute(&mut self, sql: &str, params: &[SqlValue]) -> Result<()>;
    /// The kind (as stored) of an actor already restored, if there is one.
    fn actor_kind(&mut self, id: i64) -> Result<Option<String>>;
    /// The `changes` (JSON) of every operation restored so far.
    fn all_changes(&mut self) -> Result<Vec<String>>;
}

/// Writes one record of an import with its original ids. Everything is checked here, inside the
/// restore transaction, so a bad record aborts the whole thing.
/// Every text a memory snapshot carries (the same set `propose` checks).
pub(crate) fn row_has_secret(m: &MemoryRow) -> bool {
    [
        Some(&m.content),
        m.topic_key.as_ref(),
        m.session.as_ref(),
        m.episode.as_ref(),
        m.source.as_ref(),
        m.title.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|t| find_secret(t))
}

/// Fails when an earlier operation in the file being restored still carries what a PURGE of
/// `memory` is meant to have erased.
fn check_purged_clean(tx: &mut dyn RestoreTx, memory: MemoryId) -> Result<()> {
    for changes in tx.all_changes()? {
        let changes: Vec<Change> = serde_json::from_str(&changes)?;
        let leaks = changes.iter().filter(|c| c.memory == memory).any(|c| {
            let dirty = |m: &MemoryRow| !m.content.is_empty() || !m.content_hash.is_empty();
            dirty(&c.after) || c.before.as_ref().is_some_and(dirty)
        });
        if leaks {
            return Err(Error::BadImport(format!(
                "memory {} was purged but this file still carries its content",
                memory.0
            )));
        }
    }
    Ok(())
}

/// Ids a restore accepts. `next_memory_id` is `max + 1`, and a file with an id at the top of the
/// range would make it wrap in a release build (`INSERT OR REPLACE` would then overwrite a row).
const MAX_RESTORED_ID: i64 = i64::MAX / 2;

/// What `propose` guarantees about a stored memory and a restore must not take on trust: its id is
/// in range, its content is the normalized text its hash says (a blank pair is a purged memory) and
/// user origin was never written by an actor that cannot vouch for it (`effective_origin`).
fn check_restored_row(tx: &mut dyn RestoreTx, m: &MemoryRow) -> Result<()> {
    let bad = |m: &str| Err(Error::BadImport(m.into()));
    if m.id.0 <= 0 || m.id.0 >= MAX_RESTORED_ID {
        return bad("a memory id is out of range");
    }
    let purged = m.content.is_empty() && m.content_hash.is_empty();
    if !purged && (normalize(&m.content) != m.content || content_hash(&m.content) != m.content_hash)
    {
        return bad("a memory's content is not normalized or does not match its hash");
    }
    if m.origin == Origin::User {
        let kind = tx.actor_kind(m.actor.0)?;
        // An actor the file does not have is reported when the projection is rebuilt.
        if let Some(kind) = kind
            && !matches!(
                dec::<ActorKind>(&kind)?,
                ActorKind::Person | ActorKind::Importer
            )
        {
            return bad("a memory claims user origin but its actor cannot vouch for it");
        }
    }
    Ok(())
}

pub(crate) fn restore_record(
    tx: &mut dyn RestoreTx,
    record: &ExportRecord,
    purged: &mut HashSet<i64>,
) -> Result<()> {
    let bad = |m: &str| Err(Error::BadImport(m.into()));
    match record {
        ExportRecord::Header { .. } => {}
        ExportRecord::Scope {
            id,
            name,
            language,
            retention_days,
        } => {
            if find_secret(name) || find_secret(language) {
                return bad("a scope name looks like a secret");
            }
            tx.execute(
                "INSERT INTO scopes(id, name, language, retention_days) VALUES (?1, ?2, ?3, ?4)",
                p![id.0, name, language, retention_days],
            )?;
        }
        ExportRecord::Actor {
            id,
            name,
            kind,
            quota_max,
            quota_window,
        } => {
            // the internal actor and its reserved name go together, in both directions
            if (*kind == ActorKind::System) != (name == SYSTEM_ACTOR)
                || (*kind != ActorKind::System && name.starts_with("clio-memory:"))
            {
                return bad("an actor uses the reserved clio-memory: name or kind wrongly");
            }
            if find_secret(name) {
                return bad("an actor name looks like a secret");
            }
            tx.execute(
                "INSERT INTO actors(id, name, kind, quota_max, quota_window) VALUES (?1,?2,?3,?4,?5)",
                p![id.0, name, enc(kind), quota_max, quota_window],
            )?;
        }
        ExportRecord::Operation(op) => {
            let touched: Vec<MemoryId> = op
                .memory
                .into_iter()
                .chain(op.changes.iter().map(|c| c.memory))
                .collect();
            // the ids an operation names feed `next_memory_id` (through `operation_memories`)
            if touched.iter().any(|m| m.0 <= 0 || m.0 >= MAX_RESTORED_ID) {
                return bad("a memory id is out of range");
            }
            let mut hit: Vec<MemoryId> = touched
                .into_iter()
                .filter(|m| purged.contains(&m.0))
                .collect();
            hit.sort_by_key(|m| m.0);
            hit.dedup();
            // every purged id the operation touches is judged, not only the first
            for m in &hit {
                // v0.9.0 gave a purged id to a new memory: that file is honest. The id is born
                // again only by an operation that creates it: no purge, at least one change on it,
                // and none of them with a `before`.
                let mut on_it = op.changes.iter().filter(|c| c.memory == *m).peekable();
                let reborn = op.kind != OpKind::Purge
                    && on_it.peek().is_some()
                    && on_it.all(|c| c.before.is_none());
                if !reborn {
                    return Err(Error::BadImport(format!(
                        "memory {} was purged; an operation after the purge touches it",
                        m.0
                    )));
                }
            }
            for m in &hit {
                purged.remove(&m.0);
            }
            if op.kind == OpKind::Purge {
                let Some(m) = op.memory.filter(|_| op.changes.is_empty()) else {
                    return bad("a purge must name one memory and carry no changes");
                };
                check_purged_clean(tx, m)?;
                purged.insert(m.0);
            }
            // S-18: nothing that looks like a secret comes back through a restore
            let tainted = find_secret(&op.reason)
                || op.changes.iter().any(|c| {
                    row_has_secret(&c.after) || c.before.as_ref().is_some_and(row_has_secret)
                });
            if tainted {
                return bad("an operation contains something that looks like a secret");
            }
            if op.trace_id.as_deref().is_some_and(|t| !acceptable(t)) {
                return bad("an operation has a trace id that is not a plain identifier");
            }
            for c in &op.changes {
                check_restored_row(tx, &c.after)?;
                if let Some(b) = &c.before {
                    check_restored_row(tx, b)?;
                }
            }
            tx.execute(
                "INSERT INTO operations(id, scope, kind, memory, changes, actor, reason, at, reverts, trace_id)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                p![
                    op.id.0,
                    op.scope.0,
                    enc(&op.kind),
                    op.memory.map(|m| m.0),
                    serde_json::to_string(&op.changes)?,
                    op.actor.0,
                    op.reason,
                    op.at,
                    op.reverts.map(|o| o.0),
                    op.trace_id,
                ],
            )?;
        }
        ExportRecord::Decision(d) => {
            if d.reason.as_deref().is_some_and(find_secret) || find_secret(&d.provider) {
                return bad("a decision contains something that looks like a secret");
            }
            tx.execute(
                &format!("INSERT INTO decisions({DECISION_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)"),
                p![
                    d.id,
                    d.scope.0,
                    d.op.map(|o| o.0),
                    d.provider,
                    enc(&d.mode),
                    enc(&d.status),
                    d.choice.map(|c| enc(&c)),
                    d.confidence,
                    d.reason,
                    d.acted,
                    d.at,
                ],
            )?;
        }
        ExportRecord::Block(b) => {
            if find_secret(&b.name) {
                return bad("a block name looks like a secret");
            }
            tx.execute(
                "INSERT INTO blocks(id, scope, name, budget_tokens) VALUES (?1, ?2, ?3, ?4)",
                p![
                    b.id.0,
                    b.scope.0,
                    b.name,
                    i64::try_from(b.budget_tokens).unwrap_or(i64::MAX)
                ],
            )?;
        }
        ExportRecord::BlockMemory {
            block,
            position,
            memory,
        } => {
            if purged.contains(&memory.0) {
                return bad("a block holds a memory that was purged");
            }
            tx.execute(
                "INSERT INTO block_memories(block, position, memory) VALUES (?1, ?2, ?3)",
                p![block.0, position, memory.0],
            )?;
        }
        ExportRecord::Usage {
            memory,
            uses,
            last_used,
        } => {
            if purged.contains(&memory.0) {
                return bad("usage of a memory that was purged");
            }
            tx.execute(
                "INSERT INTO usage(memory, uses, last_used) VALUES (?1, ?2, ?3)",
                p![memory.0, uses, last_used],
            )?;
        }
        ExportRecord::Feedback {
            id,
            memory,
            actor,
            signal,
            at,
            spent,
        } => {
            if purged.contains(&memory.0) {
                return bad("feedback on a memory that was purged");
            }
            tx.execute(
                "INSERT INTO feedback(id, memory, actor, signal, at, spent) VALUES (?1,?2,?3,?4,?5,?6)",
                p![id, memory.0, actor.0, enc(signal), at, spent],
            )?;
        }
        ExportRecord::Pin { memory, at } | ExportRecord::Review { memory, at } => {
            if purged.contains(&memory.0) {
                return bad("a pin or review of a memory that was purged");
            }
            let table = if matches!(record, ExportRecord::Pin { .. }) {
                "pins"
            } else {
                "reviews"
            };
            tx.execute(
                &format!("INSERT INTO {table}(memory, at) VALUES (?1, ?2)"),
                p![memory.0, at],
            )?;
        }
        ExportRecord::Relation {
            source,
            target,
            relation,
            by,
            confidence,
            at,
        } => {
            if purged.contains(&source.0) || purged.contains(&target.0) {
                return bad("a relation of a memory that was purged");
            }
            if !(0.0..=1.0).contains(confidence) || find_secret(by) {
                return bad("a relation that is not valid");
            }
            tx.execute(
                "INSERT INTO relations(source, target, relation, by, confidence, at) VALUES (?1,?2,?3,?4,?5,?6)",
                p![source.0, target.0, enc(relation), by, f64::from(*confidence), at],
            )?;
        }
        ExportRecord::Sector {
            id,
            name,
            color,
            at,
        } => {
            if let Some(why) = crate::engine::sector_refusal(name, color) {
                return bad(why);
            }
            tx.execute(
                "INSERT INTO sectors(id, name, color, at) VALUES (?1, ?2, ?3, ?4)",
                p![id.0, name, color, at],
            )?;
        }
        ExportRecord::SectorMemory { sector, memory, at } => {
            if purged.contains(&memory.0) {
                return bad("a sector holds a memory that was purged");
            }
            tx.execute(
                "INSERT INTO sector_memories(sector, memory, at) VALUES (?1, ?2, ?3)",
                p![sector.0, memory.0, at],
            )?;
        }
    }
    Ok(())
}
