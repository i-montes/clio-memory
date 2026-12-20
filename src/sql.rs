//! SQL shared by the stores: the file (`sqlite`) and any synchronous SQL host (`sqlhost`), so the
//! two can never read or write a memory differently.

use std::cmp::Reverse;

use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(not(target_family = "wasm"))]
use crate::model::MemoryRow;
use crate::model::{MAIN_CHANNEL, MemoryId, SearchOpts};

pub(crate) const MEM_COLS: &str = "id, scope, kind, content, content_hash, topic_key, origin, actor, session, \
    episode, source, state, valid_from, valid_to, known_since, replaced_by, supersedes, title, category, \
    channel";
pub(crate) const OP_COLS: &str =
    "id, scope, kind, memory, changes, actor, reason, at, reverts, trace_id";

/// Enums are stored as their bare variant name.
pub(crate) fn enc<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v)
        .map(|s| s.trim_matches('"').to_owned())
        .unwrap_or_default()
}

pub(crate) fn dec<T: DeserializeOwned>(s: &str) -> std::result::Result<T, serde_json::Error> {
    serde_json::from_str(&format!("\"{s}\""))
}

/// `cols` with every column name prefixed by `alias.`, for queries that join tables.
pub(crate) fn prefixed(cols: &str, alias: &str) -> String {
    cols.split(", ")
        .map(|c| format!("{alias}.{c}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// SQL conditions (over alias `m`, named params `:as_of`, `:known_at`, `:kind`, `:channel`; a
/// memory without a channel is the main channel's)
/// deciding which memories a read may see. Text and vector search share it so they can never
/// disagree. Without `as_of`/`known_at` only active memories match; with either, replaced ones
/// count too (they were true once). Quarantine only with `include_quarantine`.
pub(crate) fn visibility(opts: &SearchOpts) -> String {
    let mut states = vec!["'Active'"];
    if opts.as_of.is_some() || opts.known_at.is_some() {
        states.push("'Replaced'");
    }
    if opts.include_quarantine {
        states.push("'Quarantine'");
    }
    format!(
        "m.state IN ({})
         AND (:as_of IS NULL OR (m.valid_from <= :as_of AND (m.valid_to IS NULL OR m.valid_to > :as_of
              OR (:known_at IS NOT NULL AND m.replaced_by IS NOT NULL
                  AND (SELECT r.known_since FROM memories r WHERE r.id = m.replaced_by) > :known_at))))
         AND (:known_at IS NULL OR m.known_since <= :known_at)
         AND (:kind IS NULL OR m.kind = :kind)
         AND (:channel IS NULL OR m.channel = :channel
              OR (m.channel IS NULL AND :channel = '{MAIN_CHANNEL}'))",
        states.join(", ")
    )
}

#[cfg(not(target_family = "wasm"))]
/// The vector scan. It must be driven from `vectors` (CROSS JOIN fixes the order): walking
/// `memories` by its scope index and jumping to `vectors` row by row is ~8x slower at 50 000
/// memories (578 ms vs 71 ms for a whole `recall`), because every row becomes a random read.
pub(crate) fn nearest_sql(opts: &SearchOpts) -> String {
    format!(
        "SELECT v.memory, v.vec FROM vectors v
         CROSS JOIN memories m ON m.id = v.memory
         WHERE v.model = :model AND v.dim = :dim AND m.scope = :scope AND {}",
        visibility(opts)
    )
}

/// The internal actor that signs background operations; the name prefix is reserved.
pub(crate) const SYSTEM_ACTOR: &str = "clio-memory:system";

/// A scan result ordered by quality: higher score is greater, and between equal scores the
/// lower id is greater (so ties come out in id order).
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Candidate {
    key: u32,
    tie: Reverse<i64>,
    pub(crate) id: MemoryId,
    score_bits: u32,
}

impl Candidate {
    pub(crate) fn new(id: MemoryId, score: f32) -> Self {
        let bits = score.to_bits();
        // maps f32 to an unsigned integer with the same order as the float
        let key = if bits & 0x8000_0000 != 0 {
            !bits
        } else {
            bits | 0x8000_0000
        };
        Self {
            key,
            tie: Reverse(id.0),
            id,
            score_bits: bits,
        }
    }
    pub(crate) fn score(&self) -> f32 {
        f32::from_bits(self.score_bits)
    }
}

#[cfg(not(target_family = "wasm"))]
/// Empties what identifies a memory's content in a snapshot; ids, state, validity and the
/// `replaced_by` / `supersedes` links stay, so the chain around it is not broken.
pub(crate) fn scrub(row: &mut MemoryRow) {
    row.content.clear();
    row.content_hash.clear();
    row.topic_key = None;
    row.session = None;
    row.episode = None;
    row.source = None;
    row.title = None;
    row.category = None;
}

pub(crate) const VERSION: i64 = 3;

pub(crate) const DDL: &str = "
CREATE TABLE scopes(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, language TEXT NOT NULL,
    retention_days INTEGER);
CREATE TABLE actors(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
    quota_max INTEGER NOT NULL, quota_window INTEGER NOT NULL);
CREATE TABLE quota_counter(
    actor INTEGER NOT NULL REFERENCES actors(id), window_start INTEGER NOT NULL,
    count INTEGER NOT NULL, PRIMARY KEY(actor, window_start));
CREATE TABLE operations(
    id INTEGER PRIMARY KEY AUTOINCREMENT, scope INTEGER NOT NULL REFERENCES scopes(id),
    kind TEXT NOT NULL, memory INTEGER, changes TEXT NOT NULL,
    actor INTEGER NOT NULL REFERENCES actors(id), reason TEXT NOT NULL,
    at INTEGER NOT NULL, reverts INTEGER,
    -- The trace that caused the operation; null unless the telemetry feature is on.
    trace_id TEXT);
CREATE INDEX operations_actor ON operations(actor, id);
-- Which operations touched which memory (derived from the log, rebuilt with the projection).
CREATE TABLE operation_memories(
    memory INTEGER NOT NULL, op INTEGER NOT NULL REFERENCES operations(id),
    PRIMARY KEY(memory, op)) WITHOUT ROWID;
CREATE TABLE memories(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL REFERENCES scopes(id), kind TEXT NOT NULL,
    content TEXT NOT NULL, content_hash TEXT NOT NULL, topic_key TEXT, origin TEXT NOT NULL,
    actor INTEGER NOT NULL REFERENCES actors(id), session TEXT, episode TEXT, source TEXT,
    state TEXT NOT NULL, valid_from INTEGER NOT NULL, valid_to INTEGER,
    known_since INTEGER NOT NULL, replaced_by INTEGER, supersedes INTEGER,
    title TEXT, category TEXT);
-- Derived data (embeddings), not part of the log: rebuilt by re-embedding, untouched by rebuild_projection.
CREATE TABLE vectors(
    memory INTEGER NOT NULL, model TEXT NOT NULL, dim INTEGER NOT NULL, vec BLOB NOT NULL,
    PRIMARY KEY(memory, model)) WITHOUT ROWID;
-- Fixed blocks are configuration, like scopes and actors: they are not in the log.
CREATE TABLE blocks(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL REFERENCES scopes(id), name TEXT NOT NULL,
    budget_tokens INTEGER NOT NULL, UNIQUE(scope, name));
CREATE TABLE block_memories(
    block INTEGER NOT NULL REFERENCES blocks(id), position INTEGER NOT NULL, memory INTEGER NOT NULL,
    PRIMARY KEY(block, position));
-- Audit log of what the registered deciders said; written with the operation, untouched by rebuilds.
CREATE TABLE decisions(
    id INTEGER PRIMARY KEY AUTOINCREMENT, scope INTEGER NOT NULL REFERENCES scopes(id),
    op INTEGER REFERENCES operations(id), provider TEXT NOT NULL, mode TEXT NOT NULL,
    status TEXT NOT NULL, choice TEXT, confidence REAL, reason TEXT,
    acted INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE INDEX decisions_scope_at ON decisions(scope, at);
-- Background work. Written with the operation that causes it; untouched by rebuilds.
CREATE TABLE jobs(
    id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, payload TEXT NOT NULL,
    priority INTEGER NOT NULL, state TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 5, run_after INTEGER NOT NULL, lease_until INTEGER,
    dedupe_key TEXT, error TEXT, created_at INTEGER NOT NULL, finished_at INTEGER);
-- How often and when each memory came out of a recall; filled in by Touch jobs.
CREATE TABLE usage(memory INTEGER PRIMARY KEY, uses INTEGER NOT NULL, last_used INTEGER NOT NULL);
-- What actors said about memories (useful / wrong); spent marks wrong signals already
-- consumed by a flag or a promote. Not part of the log or the projection.
CREATE TABLE feedback(
    id INTEGER PRIMARY KEY AUTOINCREMENT, memory INTEGER NOT NULL,
    actor INTEGER NOT NULL REFERENCES actors(id), signal TEXT NOT NULL, at INTEGER NOT NULL,
    spent INTEGER NOT NULL DEFAULT 0);
CREATE INDEX feedback_memory ON feedback(memory);
CREATE UNIQUE INDEX jobs_dedupe ON jobs(dedupe_key) WHERE state = 'Pending' AND dedupe_key IS NOT NULL;
CREATE INDEX jobs_ready ON jobs(state, run_after, priority);
CREATE INDEX memories_hash ON memories(scope, content_hash);
CREATE INDEX memories_topic ON memories(scope, kind, topic_key);
CREATE VIRTUAL TABLE memories_fts USING fts5(text, tokenize='unicode61 remove_diacritics 2');
"; // what schemas 2 and 3 add (V2_TABLES, V2_TO_V3) comes after this, on a fresh file and on an upgrade

/// What schema 2 adds: the person's pins and reviews, and judged relations between memories.
/// Choices and judgments, like feedback: not part of the log, untouched by rebuilds.
pub(crate) const V2_TABLES: &str = "
CREATE TABLE pins(memory INTEGER PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE reviews(memory INTEGER PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE relations(
    source INTEGER NOT NULL, target INTEGER NOT NULL, relation TEXT NOT NULL,
    by TEXT NOT NULL, confidence REAL NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(source, target)) WITHOUT ROWID;
CREATE INDEX relations_target ON relations(target);
CREATE INDEX memories_episode ON memories(scope, episode);
";

/// The person's sectors. No schema version of their own: created if missing on every open for
/// writing, so a file stays at schema 2 and an older engine still opens it (and ignores them).
pub(crate) const SECTOR_TABLES: &str = "
CREATE TABLE IF NOT EXISTS sectors(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE, color TEXT NOT NULL,
    at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sector_memories(
    sector INTEGER NOT NULL, memory INTEGER NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(sector, memory)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS sector_memories_memory ON sector_memories(memory);
";

/// What only the hive's database has: the machine each operation came from. The local file stays
/// at schema 2, which a Clio built against an older engine still opens.
pub(crate) const HIVE_TABLES: &str = "
ALTER TABLE operations ADD COLUMN device TEXT;
";

#[cfg(not(target_family = "wasm"))]
/// From schema 1: the memory gains a title and a category (old rows have neither; the log's
/// snapshots read them as absent), and the tables above appear.
pub(crate) const V1_TO_V2: &str = "
ALTER TABLE memories ADD COLUMN title TEXT;
ALTER TABLE memories ADD COLUMN category TEXT;
";

/// Schema 3: the channel that wrote each memory (old rows have none; the log's snapshots read it
/// as absent). Also on a fresh file, and on a hive that lacks it.
pub(crate) const V2_TO_V3: &str = "
ALTER TABLE memories ADD COLUMN channel TEXT;
CREATE INDEX memories_channel ON memories(scope, channel);
";

/// The operations that touched memory `?1`, oldest first.
pub(crate) fn history_sql() -> String {
    format!(
        "SELECT {} FROM operation_memories m JOIN operations o ON o.id = m.op
         WHERE m.memory = ?1 ORDER BY o.id",
        prefixed(OP_COLS, "o")
    )
}

/// The operations actor `?1` signed, oldest first.
pub(crate) fn by_actor_sql() -> String {
    format!("SELECT {OP_COLS} FROM operations WHERE actor = ?1 ORDER BY id")
}
