-- The engine's tables (src/sqlite/schema.rs) minus vectors, jobs, quota_counter, usage and the
-- FTS index, plus what the cloud adds: where a row came from (device) and the cloud's own state.
-- No REFERENCES: the small tables are replaced whole, in any order, and D1 enforces foreign keys.
-- Safe to apply again.
CREATE TABLE IF NOT EXISTS scopes(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, language TEXT NOT NULL,
    retention_days INTEGER);
CREATE TABLE IF NOT EXISTS actors(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
    quota_max INTEGER NOT NULL, quota_window INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS operations(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL,
    kind TEXT NOT NULL, memory INTEGER, changes TEXT NOT NULL,
    actor INTEGER NOT NULL, reason TEXT NOT NULL,
    at INTEGER NOT NULL, reverts INTEGER, trace_id TEXT,
    device TEXT, seq INTEGER);
CREATE INDEX IF NOT EXISTS operations_actor ON operations(actor, id);
CREATE TABLE IF NOT EXISTS operation_memories(
    memory INTEGER NOT NULL, op INTEGER NOT NULL,
    PRIMARY KEY(memory, op)) WITHOUT ROWID;
-- The readable copy: each change's `after`, folded in order (src/sqlite/fold.rs).
CREATE TABLE IF NOT EXISTS memories(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL, kind TEXT NOT NULL,
    content TEXT NOT NULL, content_hash TEXT NOT NULL, topic_key TEXT, origin TEXT NOT NULL,
    actor INTEGER NOT NULL, session TEXT, episode TEXT, source TEXT,
    state TEXT NOT NULL, valid_from INTEGER NOT NULL, valid_to INTEGER,
    known_since INTEGER NOT NULL, replaced_by INTEGER, supersedes INTEGER,
    title TEXT, category TEXT,
    device TEXT);
CREATE INDEX IF NOT EXISTS memories_hash ON memories(scope, content_hash);
CREATE INDEX IF NOT EXISTS memories_topic ON memories(scope, kind, topic_key);
CREATE INDEX IF NOT EXISTS memories_episode ON memories(scope, episode);
CREATE TABLE IF NOT EXISTS blocks(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL, name TEXT NOT NULL,
    budget_tokens INTEGER NOT NULL, UNIQUE(scope, name));
CREATE TABLE IF NOT EXISTS block_memories(
    block INTEGER NOT NULL, position INTEGER NOT NULL, memory INTEGER NOT NULL,
    PRIMARY KEY(block, position));
CREATE TABLE IF NOT EXISTS decisions(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL,
    op INTEGER, provider TEXT NOT NULL, mode TEXT NOT NULL,
    status TEXT NOT NULL, choice TEXT, confidence REAL, reason TEXT,
    acted INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS decisions_scope_at ON decisions(scope, at);
CREATE TABLE IF NOT EXISTS feedback(
    id INTEGER PRIMARY KEY, memory INTEGER NOT NULL,
    actor INTEGER NOT NULL, signal TEXT NOT NULL, at INTEGER NOT NULL,
    spent INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS feedback_memory ON feedback(memory);
CREATE TABLE IF NOT EXISTS pins(memory INTEGER PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS reviews(memory INTEGER PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS relations(
    source INTEGER NOT NULL, target INTEGER NOT NULL, relation TEXT NOT NULL,
    by TEXT NOT NULL, confidence REAL NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(source, target)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS relations_target ON relations(target);
-- The machines that upload; the first one is number 0 and the writer.
CREATE TABLE IF NOT EXISTS devices(
    name TEXT PRIMARY KEY, number INTEGER UNIQUE, joined_at INTEGER, writer INTEGER);
-- last_op_hash, and hash:<table> for each small table the engine uploaded.
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
