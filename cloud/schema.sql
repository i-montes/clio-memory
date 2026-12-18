-- The engine's tables (src/sqlite/schema.rs) minus vectors, jobs, quota_counter, usage and the
-- FTS index, plus what the cloud adds: where a row came from (device), the record each row came
-- in (record: its export line, as the device sent it, which GET /v1/export gives back) and the
-- cloud's own state. No REFERENCES: the small tables are replaced whole, in any order, and D1
-- enforces foreign keys.
-- Times and quotas have no declared type: they hold an integer, or, beyond ±2^53, its digits as
-- TEXT (D1 hands numbers to JavaScript as doubles, which would round them; an INTEGER column
-- would turn the digits back into a number). Ids and links are always safe integers.
-- Safe to apply again.
CREATE TABLE IF NOT EXISTS scopes(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, language TEXT NOT NULL,
    retention_days, record TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS actors(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
    quota_max NOT NULL, quota_window NOT NULL, record TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS operations(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL,
    kind TEXT NOT NULL, memory INTEGER, changes TEXT NOT NULL,
    actor INTEGER NOT NULL, reason TEXT NOT NULL,
    at NOT NULL, reverts INTEGER, trace_id TEXT,
    device TEXT, seq INTEGER, record TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS operations_actor ON operations(actor, id);
CREATE TABLE IF NOT EXISTS operation_memories(
    memory INTEGER NOT NULL, op INTEGER NOT NULL,
    PRIMARY KEY(memory, op)) WITHOUT ROWID;
-- The readable copy: each change's `after`, folded in order (src/sqlite/fold.rs).
CREATE TABLE IF NOT EXISTS memories(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL, kind TEXT NOT NULL,
    content TEXT NOT NULL, content_hash TEXT NOT NULL, topic_key TEXT, origin TEXT NOT NULL,
    actor INTEGER NOT NULL, session TEXT, episode TEXT, source TEXT,
    state TEXT NOT NULL, valid_from NOT NULL, valid_to,
    known_since NOT NULL, replaced_by INTEGER, supersedes INTEGER,
    title TEXT, category TEXT,
    device TEXT);
CREATE INDEX IF NOT EXISTS memories_hash ON memories(scope, content_hash);
CREATE INDEX IF NOT EXISTS memories_topic ON memories(scope, kind, topic_key);
CREATE INDEX IF NOT EXISTS memories_episode ON memories(scope, episode);
CREATE TABLE IF NOT EXISTS blocks(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL, name TEXT NOT NULL,
    budget_tokens NOT NULL, record TEXT NOT NULL, UNIQUE(scope, name));
CREATE TABLE IF NOT EXISTS block_memories(
    block INTEGER NOT NULL, position INTEGER NOT NULL, memory INTEGER NOT NULL,
    record TEXT NOT NULL, PRIMARY KEY(block, position));
CREATE TABLE IF NOT EXISTS decisions(
    id INTEGER PRIMARY KEY, scope INTEGER NOT NULL,
    op INTEGER, provider TEXT NOT NULL, mode TEXT NOT NULL,
    status TEXT NOT NULL, choice TEXT, confidence REAL, reason TEXT,
    acted INTEGER NOT NULL, at NOT NULL, record TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS decisions_scope_at ON decisions(scope, at);
CREATE TABLE IF NOT EXISTS feedback(
    id INTEGER PRIMARY KEY, memory INTEGER NOT NULL,
    actor INTEGER NOT NULL, signal TEXT NOT NULL, at NOT NULL,
    spent INTEGER NOT NULL DEFAULT 0, record TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS feedback_memory ON feedback(memory);
CREATE TABLE IF NOT EXISTS pins(memory INTEGER PRIMARY KEY, at NOT NULL, record TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS reviews(memory INTEGER PRIMARY KEY, at NOT NULL, record TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS relations(
    source INTEGER NOT NULL, target INTEGER NOT NULL, relation TEXT NOT NULL,
    by TEXT NOT NULL, confidence REAL NOT NULL, at NOT NULL, record TEXT NOT NULL,
    PRIMARY KEY(source, target)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sectors(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, color TEXT NOT NULL, at NOT NULL,
    record TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sector_memories(
    sector INTEGER NOT NULL, memory INTEGER NOT NULL, at NOT NULL, record TEXT NOT NULL,
    PRIMARY KEY(sector, memory)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS relations_target ON relations(target);
-- The machines that upload; the first one is number 0 and the writer.
CREATE TABLE IF NOT EXISTS devices(
    name TEXT PRIMARY KEY, number INTEGER UNIQUE, joined_at INTEGER, writer INTEGER);
-- Each device's own key (v0.21.0), besides the Worker's CLIO_TOKEN: only its sha256 (hex), never
-- the key. A device's name is taken once: a second device of that name gets -2, -3…
CREATE TABLE IF NOT EXISTS device_keys(
    hash TEXT PRIMARY KEY, device TEXT NOT NULL UNIQUE, at INTEGER NOT NULL);
-- last_op_hash, hash:<table> for each small table the engine uploaded, and url and
-- worker_version, which every deploy writes (a device that joins through Wrangler reads them).
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
-- A small table too big for one request, piece by piece until its last piece replaces it.
CREATE TABLE IF NOT EXISTS staged(
    tbl TEXT NOT NULL, piece INTEGER NOT NULL, rows TEXT NOT NULL, PRIMARY KEY(tbl, piece));
