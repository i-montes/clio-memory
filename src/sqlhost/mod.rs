//! The engine over SQLite that someone else owns and reaches synchronously: a Durable Object's
//! storage in the hive, rusqlite in the tests. The SQL is the file store's (`crate::sql`).
//!
//! It covers every tool of `crate::tools` (the test `the_tools_answer_over_sql_as_over_the_file`
//! holds it to the file's answers). The rest answers `Error::Unsupported` until a delivery of the
//! hive needs it: the job queue, feedback flags, review and decay sweeps, purge and its scrub,
//! export, restore, stats and `doctor` (the local copy and the dreamer, deliveries 3 and 4).

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use crate::error::{Error, Result};
use crate::model::{
    ActorId, ActorInfo, ActorKind, Block, BlockId, Change, Check, DecisionRecord, ExportSummary,
    Hit, JobKind, JobRecord, JobState, MemoryId, MemoryRow, MemoryType, NewOperation, OpId, OpKind,
    Operation, QueueStats, Quota, RelationRow, ScopeId, ScopeInfo, SearchOpts, Sector, SectorId,
    Signal, State, Stats, Tombstone,
};
use crate::restore::{RestoreTx, restore_record};
use crate::sql::{
    Candidate, DDL, HIVE_TABLES, MEM_COLS, OP_COLS, SECTOR_TABLES, SYSTEM_ACTOR, V2_TABLES,
    V2_TO_V3, VERSION, dec, enc, prefixed, visibility,
};
use crate::stem::{fts_query, stem_text};
use crate::store::{NewDecision, NewJob, Store};
use crate::transfer::{ExportRecord, check_header};
use crate::vector::{VectorIndex, dot_f32, to_blob};

/// A value going into or coming out of SQL.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

/// Synchronous SQL over SQLite owned by someone else. Parameters bind by position (`?1`, or a
/// `:name` by the order it first appears in the statement).
pub trait SqlHost: Send + Sync {
    /// The rows, each with its columns in SELECT order.
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>>;
    /// Rows changed.
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64>;
    /// Several statements without parameters (the schema).
    fn batch(&self, sql: &str) -> Result<()>;
    /// Runs `f` atomically: an `Err` from `f` rolls back everything `f` wrote.
    fn transaction(&self, f: &mut dyn FnMut() -> Result<()>) -> Result<()>;
    /// Rows read and written so far: the free plan of Durable Objects counts both.
    fn rows(&self) -> (u64, u64);
}

macro_rules! from_value {
    ($($t:ty => |$v:ident| $e:expr),* $(,)?) => {
        $(impl From<$t> for SqlValue { fn from($v: $t) -> Self { $e } })*
    };
}

from_value! {
    i64 => |v| Self::Int(v),
    u32 => |v| Self::Int(i64::from(v)),
    bool => |v| Self::Int(i64::from(v)),
    f32 => |v| Self::Real(f64::from(v)),
    f64 => |v| Self::Real(v),
    String => |v| Self::Text(v),
    &str => |v| Self::Text(v.to_owned()),
    &String => |v| Self::Text(v.clone()),
    Vec<u8> => |v| Self::Blob(v),
}

impl From<usize> for SqlValue {
    fn from(v: usize) -> Self {
        Self::Int(i64::try_from(v).unwrap_or(i64::MAX))
    }
}

impl<T: Into<SqlValue>> From<Option<T>> for SqlValue {
    fn from(v: Option<T>) -> Self {
        v.map_or(Self::Null, Into::into)
    }
}

macro_rules! p {
    ($($v:expr),* $(,)?) => { &[$(SqlValue::from($v)),*] };
}

fn bad(col: usize, want: &str, got: &SqlValue) -> Error {
    Error::SqlHost(format!("column {col}: expected {want}, got {got:?}"))
}

/// Reads a row's columns by position, with the types the schema gives them.
struct Cols<'a>(&'a [SqlValue]);

impl Cols<'_> {
    fn at(&self, i: usize) -> Result<&SqlValue> {
        self.0
            .get(i)
            .ok_or_else(|| Error::SqlHost(format!("no column {i}")))
    }
    fn i64(&self, i: usize) -> Result<i64> {
        match self.at(i)? {
            SqlValue::Int(v) => Ok(*v),
            other => Err(bad(i, "an integer", other)),
        }
    }
    fn opt_i64(&self, i: usize) -> Result<Option<i64>> {
        match self.at(i)? {
            SqlValue::Null => Ok(None),
            _ => self.i64(i).map(Some),
        }
    }
    fn f64(&self, i: usize) -> Result<f64> {
        match self.at(i)? {
            SqlValue::Real(v) => Ok(*v),
            #[allow(clippy::cast_precision_loss)] // a REAL column SQLite stored as an integer
            SqlValue::Int(v) => Ok(*v as f64),
            other => Err(bad(i, "a number", other)),
        }
    }
    fn text(&self, i: usize) -> Result<String> {
        match self.at(i)? {
            SqlValue::Text(v) => Ok(v.clone()),
            other => Err(bad(i, "text", other)),
        }
    }
    fn opt_text(&self, i: usize) -> Result<Option<String>> {
        match self.at(i)? {
            SqlValue::Null => Ok(None),
            _ => self.text(i).map(Some),
        }
    }
    fn blob(&self, i: usize) -> Result<&[u8]> {
        match self.at(i)? {
            SqlValue::Blob(v) => Ok(v),
            other => Err(bad(i, "a blob", other)),
        }
    }
    fn u32(&self, i: usize) -> Result<u32> {
        let v = self.i64(i)?;
        u32::try_from(v).map_err(|_| bad(i, "a u32", &SqlValue::Int(v)))
    }
    fn dec<T: serde::de::DeserializeOwned>(&self, i: usize) -> Result<T> {
        Ok(dec(&self.text(i)?)?)
    }
}

fn memory_from(r: &[SqlValue]) -> Result<MemoryRow> {
    let c = Cols(r);
    Ok(MemoryRow {
        id: MemoryId(c.i64(0)?),
        scope: ScopeId(c.i64(1)?),
        kind: c.dec(2)?,
        content: c.text(3)?,
        content_hash: c.text(4)?,
        topic_key: c.opt_text(5)?,
        origin: c.dec(6)?,
        actor: ActorId(c.i64(7)?),
        session: c.opt_text(8)?,
        episode: c.opt_text(9)?,
        source: c.opt_text(10)?,
        state: c.dec(11)?,
        valid_from: c.i64(12)?,
        valid_to: c.opt_i64(13)?,
        known_since: c.i64(14)?,
        replaced_by: c.opt_i64(15)?.map(MemoryId),
        supersedes: c.opt_i64(16)?.map(MemoryId),
        title: c.opt_text(17)?,
        category: c.opt_text(18)?.map(|s| dec(&s)).transpose()?,
        channel: c.opt_text(19)?,
    })
}

fn op_from(r: &[SqlValue]) -> Result<Operation> {
    let c = Cols(r);
    let changes: Vec<Change> = serde_json::from_str(&c.text(4)?)?;
    Ok(Operation {
        id: OpId(c.i64(0)?),
        scope: ScopeId(c.i64(1)?),
        kind: c.dec(2)?,
        memory: c.opt_i64(3)?.map(MemoryId),
        changes,
        actor: ActorId(c.i64(5)?),
        reason: c.text(6)?,
        at: c.i64(7)?,
        reverts: c.opt_i64(8)?.map(OpId),
        trace_id: c.opt_text(9)?,
    })
}

fn block_from(r: &[SqlValue]) -> Result<Block> {
    let c = Cols(r);
    Ok(Block {
        id: BlockId(c.i64(0)?),
        scope: ScopeId(c.i64(1)?),
        name: c.text(2)?,
        budget_tokens: usize::try_from(c.i64(3)?).unwrap_or(usize::MAX),
    })
}

/// A `Store` method the prototype does not need yet (docs/superpowers/plans/2026-12-15-colmena-1-prototipo.md).
// shortcut: prototype, only what save, search and context reach; delivery 2 fills in the rest.
/// A restore over the host's open transaction.
struct HostTx<'a>(&'a dyn SqlHost);

impl RestoreTx for HostTx<'_> {
    fn execute(&mut self, sql: &str, params: &[SqlValue]) -> Result<()> {
        self.0.execute(sql, params).map(drop)
    }

    fn actor_kind(&mut self, id: i64) -> Result<Option<String>> {
        match self
            .0
            .query("SELECT kind FROM actors WHERE id = ?1", p![id])?
            .first()
            .and_then(|r| r.first())
        {
            Some(SqlValue::Text(k)) => Ok(Some(k.clone())),
            _ => Ok(None),
        }
    }

    fn all_changes(&mut self) -> Result<Vec<String>> {
        Ok(self
            .0
            .query("SELECT changes FROM operations", &[])?
            .into_iter()
            .filter_map(|r| match r.into_iter().next() {
                Some(SqlValue::Text(c)) => Some(c),
                _ => None,
            })
            .collect())
    }
}

fn todo(method: &'static str) -> Error {
    Error::Unsupported(method)
}

pub struct SqlHostStore {
    host: Box<dyn SqlHost>,
    cache: SqlCache,
    /// The machine that called (the hive's `device`), written in every operation.
    device: Option<String>,
}

/// What a SQL host store keeps decoded between requests, for the next store over the same
/// database: a Durable Object lives on between requests, and the hive opens a fresh engine for
/// each. Only stores holding this cache may write that database (in the hive, the Durable Object
/// is the only writer): their writes empty what they change, and a failed transaction empties all.
#[derive(Clone, Default)]
pub struct SqlCache(Arc<Caches>);

#[derive(Default)]
struct Caches {
    /// The vectors of one model, decoded. Every write of `vectors` empties it.
    vectors: Mutex<Option<VecCopy>>,
    /// The ids `nearest` may return, per scope and visibility, until a memory changes: a search
    /// asks for the neighbors of each hit, and each would read the whole scope again.
    visible: Mutex<HashMap<String, Vec<i64>>>,
    /// Each scope's language: set when the scope is made, never changed.
    languages: Mutex<HashMap<i64, String>>,
}

impl SqlCache {
    fn clear(&self) {
        *self
            .0
            .vectors
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.0
            .visible
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.0
            .languages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

struct VecCopy {
    model: String,
    dim: usize,
    by_id: HashMap<i64, Vec<f32>>,
}

impl SqlHostStore {
    /// Creates the schema when the database has none, and adds what a later schema brings to one
    /// made before it. A Durable Object has no `PRAGMA user_version`: what is there says the
    /// schema (the channel's index is made with its column, schema 3).
    pub fn new(host: Box<dyn SqlHost>, cache: SqlCache) -> Result<Self> {
        let store = Self {
            host,
            cache,
            device: None,
        };
        let found = store.rows(
            "SELECT (SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'scopes'),
                    (SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'memories_channel')",
            &[],
        )?;
        let has = |i: usize| found.first().map_or(Ok(0), |r| Cols(r).i64(i));
        let (tables, channel) = (has(0)?, has(1)?);
        if tables == 0 {
            store.tx(|| {
                store.host.batch(DDL)?;
                store.host.batch(V2_TABLES)?;
                store.host.batch(HIVE_TABLES)
            })?;
        }
        if channel == 0 {
            store.tx(|| store.host.batch(V2_TO_V3))?;
        }
        store.host.batch(SECTOR_TABLES)?;
        Ok(store)
    }

    /// The ids `nearest` and `search_covering` may return in `scope`, kept until a memory changes.
    fn visible_ids(&self, scope: ScopeId, opts: &SearchOpts) -> Result<Vec<i64>> {
        let sql = format!(
            "SELECT m.id FROM memories m WHERE m.scope = :scope AND {}",
            visibility(opts)
        );
        let mut params: Vec<SqlValue> = vec![scope.0.into()];
        params.extend(visibility_params(opts));
        let key = format!("{sql}|{params:?}");
        let mut cache = self
            .cache
            .0
            .visible
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(ids) = cache.get(&key) {
            return Ok(ids.clone());
        }
        let ids = self
            .rows(&sql, &params)?
            .iter()
            .map(|r| Cols(r).i64(0))
            .collect::<Result<Vec<_>>>()?;
        cache.insert(key, ids.clone());
        Ok(ids)
    }

    /// `restore` inside its transaction, as `sqlite`'s: the same checks (`restore_record`), then
    /// the log folded into the projection.
    fn restore_in(
        &self,
        next: &mut dyn FnMut() -> Result<Option<(u64, ExportRecord)>>,
    ) -> Result<ExportSummary> {
        let occupied = self.scalar(
            "SELECT (SELECT COUNT(*) FROM scopes) + (SELECT COUNT(*) FROM operations)
                  + (SELECT COUNT(*) FROM actors WHERE NOT (kind = 'System' AND name = ?1))",
            p![SYSTEM_ACTOR],
        )?;
        if occupied > 0 {
            return Err(Error::InvalidState);
        }
        // the internal actor is replaced by the exported one (it may not even be in the file)
        self.host.execute(
            "DELETE FROM quota_counter WHERE actor IN (SELECT id FROM actors WHERE name = ?1)",
            p![SYSTEM_ACTOR],
        )?;
        self.host
            .execute("DELETE FROM actors WHERE name = ?1", p![SYSTEM_ACTOR])?;
        let mut summary = ExportSummary::default();
        let mut seen_header = false;
        let mut purged = HashSet::new();
        while let Some((line, record)) = next()? {
            let at_line = |e: Error| match e {
                Error::BadImport(m) => Error::BadImport(format!("line {line}: {m}")),
                Error::SqlHost(e) => Error::BadImport(format!("line {line}: {e}")),
                other => other,
            };
            match &record {
                ExportRecord::Header {
                    format,
                    format_version,
                    schema_version,
                    ..
                } => {
                    if seen_header {
                        return Err(at_line(Error::BadImport("a second header".into())));
                    }
                    check_header(format, format_version, *schema_version, VERSION)
                        .map_err(at_line)?;
                    seen_header = true;
                }
                _ if !seen_header => {
                    return Err(at_line(Error::BadImport(
                        "the first line must be the header".into(),
                    )));
                }
                _ => restore_record(&mut HostTx(&*self.host), &record, &mut purged)
                    .map_err(at_line)?,
            }
            record.tally(&mut summary);
        }
        if !seen_header {
            return Err(Error::BadImport("the file is empty".into()));
        }
        self.fold_all().map_err(|e| match e {
            Error::SqlHost(e) => Error::BadImport(format!("the file is inconsistent: {e}")),
            other => other,
        })?;
        Ok(summary)
    }

    /// The whole log folded into `memories` (as `sqlite::fold::rebuild_in`).
    fn fold_all(&self) -> Result<()> {
        self.host.batch(
            "DELETE FROM memories; DELETE FROM memories_fts; DELETE FROM operation_memories;",
        )?;
        for op in self.ops(
            &format!("SELECT {OP_COLS} FROM operations ORDER BY id"),
            &[],
        )? {
            for m in op
                .memory
                .into_iter()
                .chain(op.changes.iter().map(|c| c.memory))
            {
                self.host.execute(
                    "INSERT OR IGNORE INTO operation_memories(memory, op) VALUES (?1, ?2)",
                    p![m.0, op.id.0],
                )?;
            }
            for change in &op.changes {
                self.apply_change(&change.after)?;
            }
            if let (OpKind::Purge, Some(m)) = (op.kind, op.memory) {
                self.host
                    .execute("DELETE FROM memories WHERE id = ?1", p![m.0])?;
                self.host
                    .execute("DELETE FROM memories_fts WHERE rowid = ?1", p![m.0])?;
            }
        }
        Ok(())
    }

    /// Every operation it writes says it came from `device`.
    pub(crate) fn for_device(mut self, device: Option<String>) -> Self {
        self.device = device;
        self
    }

    fn tx<T>(&self, mut f: impl FnMut() -> Result<T>) -> Result<T> {
        let mut out = None;
        let done = self.host.transaction(&mut || {
            out = Some(f()?);
            Ok(())
        });
        if done.is_err() {
            // What the transaction read or wrote into the cache never happened.
            self.cache.clear();
        }
        done?;
        out.ok_or_else(|| Error::SqlHost("transaction returned nothing".into()))
    }

    fn rows(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>> {
        self.host.query(sql, params)
    }

    fn first(&self, sql: &str, params: &[SqlValue]) -> Result<Option<Vec<SqlValue>>> {
        Ok(self.rows(sql, params)?.into_iter().next())
    }

    fn scalar(&self, sql: &str, params: &[SqlValue]) -> Result<i64> {
        let row = self
            .first(sql, params)?
            .ok_or_else(|| Error::SqlHost(format!("no row: {sql}")))?;
        Cols(&row).i64(0)
    }

    /// Inserts and returns the new rowid.
    fn insert(&self, sql: &str, params: &[SqlValue]) -> Result<i64> {
        self.scalar(&format!("{sql} RETURNING rowid"), params)
    }

    fn memories(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<MemoryRow>> {
        self.rows(sql, params)?
            .iter()
            .map(|r| memory_from(r))
            .collect()
    }

    fn find_one(&self, sql: &str, params: &[SqlValue]) -> Result<Option<MemoryRow>> {
        self.first(sql, params)?
            .map(|r| memory_from(&r))
            .transpose()
    }

    fn ops(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Operation>> {
        self.rows(sql, params)?.iter().map(|r| op_from(r)).collect()
    }

    fn insert_job(&self, job: &NewJob) -> Result<bool> {
        Ok(self.host.execute(
            "INSERT OR IGNORE INTO jobs(kind, payload, priority, state, run_after, dedupe_key, created_at)
             VALUES (?1, ?2, ?3, 'Pending', ?4, ?5, ?6)",
            p![
                enc(&job.kind),
                &job.payload,
                i64::from(job.kind.priority()),
                job.run_after,
                job.dedupe_key.clone(),
                job.at
            ],
        )? > 0)
    }

    /// The fold of one change (as `sqlite::fold::apply_change`).
    fn apply_change(&self, after: &MemoryRow) -> Result<()> {
        self.cache
            .0
            .visible
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.host.execute(
            "INSERT OR REPLACE INTO memories(id, scope, kind, content, content_hash, topic_key, origin,
                actor, session, episode, source, state, valid_from, valid_to, known_since, replaced_by,
                supersedes, title, category, channel)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
            p![
                after.id.0,
                after.scope.0,
                enc(&after.kind),
                &after.content,
                &after.content_hash,
                after.topic_key.clone(),
                enc(&after.origin),
                after.actor.0,
                after.session.clone(),
                after.episode.clone(),
                after.source.clone(),
                enc(&after.state),
                after.valid_from,
                after.valid_to,
                after.known_since,
                after.replaced_by.map(|m| m.0),
                after.supersedes.map(|m| m.0),
                after.title.clone(),
                after.category.map(|c| enc(&c)),
                after.channel.clone(),
            ],
        )?;
        let searched = match &after.title {
            Some(t) => format!("{t}\n{}", after.content),
            None => after.content.clone(),
        };
        let text = stem_text(&self.scope_language(after.scope)?, &searched);
        self.host
            .execute("DELETE FROM memories_fts WHERE rowid = ?1", p![after.id.0])?;
        self.host.execute(
            "INSERT INTO memories_fts(rowid, text) VALUES (?1, ?2)",
            p![after.id.0, text],
        )?;
        Ok(())
    }

    /// One operation, its decisions and jobs, inside the caller's transaction (as `sqlite::append_in`).
    fn append_in(
        &self,
        op: &NewOperation,
        decisions: &[NewDecision],
        jobs: &[NewJob],
    ) -> Result<OpId> {
        let id = OpId(self.insert(
            "INSERT INTO operations(scope, kind, memory, changes, actor, reason, at, reverts, trace_id, device)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            p![
                op.scope.0,
                enc(&op.kind),
                op.memory.map(|m| m.0),
                serde_json::to_string(&op.changes)?,
                op.actor.0,
                &op.reason,
                op.at,
                op.reverts.map(|o| o.0),
                op.trace_id.clone(),
                self.device.clone(),
            ],
        )?);
        for m in op
            .memory
            .into_iter()
            .chain(op.changes.iter().map(|c| c.memory))
        {
            self.host.execute(
                "INSERT OR IGNORE INTO operation_memories(memory, op) VALUES (?1, ?2)",
                p![m.0, id.0],
            )?;
        }
        for change in &op.changes {
            self.apply_change(&change.after)?;
        }
        if let (OpKind::Purge, Some(m)) = (op.kind, op.memory) {
            self.host
                .execute("DELETE FROM memories WHERE id = ?1", p![m.0])?;
            self.host
                .execute("DELETE FROM memories_fts WHERE rowid = ?1", p![m.0])?;
        }
        for d in decisions {
            self.host.execute(
                "INSERT INTO decisions(scope, op, provider, mode, status, choice, confidence, reason, acted, at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                p![
                    d.scope.0,
                    id.0,
                    &d.provider,
                    enc(&d.mode),
                    enc(&d.status),
                    d.choice.map(|c| enc(&c)),
                    d.confidence,
                    d.reason.clone(),
                    d.acted,
                    d.at,
                ],
            )?;
        }
        for job in jobs {
            self.insert_job(job)?;
        }
        Ok(id)
    }

    fn forget_vectors(&self) {
        *self
            .cache
            .0
            .vectors
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn spend_wrong_in(&self, memory: MemoryId) -> Result<()> {
        self.host.execute(
            "UPDATE feedback SET spent = 1 WHERE memory = ?1 AND signal = 'Wrong' AND spent = 0",
            p![memory.0],
        )?;
        Ok(())
    }
}

/// Ids as a JSON array, for `json_each`.
fn id_list(ids: &[MemoryId]) -> String {
    serde_json::to_string(&ids.iter().map(|m| m.0).collect::<Vec<_>>()).unwrap_or_default()
}

/// Opts bound in the order their names first appear in `visibility`.
fn visibility_params(opts: &SearchOpts) -> [SqlValue; 4] {
    [
        opts.as_of.into(),
        opts.known_at.into(),
        opts.kind.map(|k| enc(&k)).into(),
        opts.channel.clone().into(),
    ]
}

impl VectorIndex for SqlHostStore {
    fn nearest(
        &self,
        scope: ScopeId,
        model: &str,
        query: &[f32],
        opts: &SearchOpts,
        k: usize,
    ) -> Result<Vec<(MemoryId, f32)>> {
        if k == 0 {
            return Ok(Vec::new());
        }
        let dim = query.len();
        let mut copy = self
            .cache
            .0
            .vectors
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !copy
            .as_ref()
            .is_some_and(|c| c.model == model && c.dim == dim)
        {
            let mut by_id = HashMap::new();
            for r in self.rows(
                "SELECT memory, vec FROM vectors WHERE model = ?1 AND dim = ?2",
                p![model, dim],
            )? {
                let c = Cols(&r);
                let blob = c.blob(1)?;
                if blob.len() == dim * 4 {
                    let v = blob
                        .chunks_exact(4)
                        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        .collect();
                    by_id.insert(c.i64(0)?, v);
                }
            }
            *copy = Some(VecCopy {
                model: model.to_owned(),
                dim,
                by_id,
            });
        }
        let Some(copy) = copy.as_ref() else {
            return Ok(Vec::new());
        };
        let visible = self.visible_ids(scope, opts)?;
        let mut best: BinaryHeap<Reverse<Candidate>> = BinaryHeap::new();
        for &id in &visible {
            let Some(v) = copy.by_id.get(&id) else {
                continue;
            };
            let candidate = Candidate::new(MemoryId(id), dot_f32(v, query));
            if best.len() < k {
                best.push(Reverse(candidate));
            } else if best.peek().is_some_and(|worst| candidate > worst.0) {
                best.pop();
                best.push(Reverse(candidate));
            }
        }
        Ok(best
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(c)| (c.id, c.score()))
            .collect())
    }
}

impl Store for SqlHostStore {
    fn create_scope(&self, name: &str, language: &str) -> Result<ScopeId> {
        Ok(ScopeId(self.insert(
            "INSERT INTO scopes(name, language) VALUES (?1, ?2)",
            p![name, language],
        )?))
    }

    fn scope_language(&self, scope: ScopeId) -> Result<String> {
        let languages = &self.cache.0.languages;
        if let Some(l) = languages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&scope.0)
        {
            return Ok(l.clone());
        }
        let language = self
            .first("SELECT language FROM scopes WHERE id = ?1", p![scope.0])?
            .map(|r| Cols(&r).text(0))
            .transpose()?
            .ok_or(Error::UnknownScope)?;
        languages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(scope.0, language.clone());
        Ok(language)
    }

    fn register_actor(&self, name: &str, kind: ActorKind, quota: Quota) -> Result<ActorId> {
        Ok(ActorId(self.insert(
            "INSERT INTO actors(name, kind, quota_max, quota_window) VALUES (?1, ?2, ?3, ?4)",
            p![name, enc(&kind), quota.max, quota.window_secs],
        )?))
    }

    fn set_quota(&self, actor: ActorId, quota: Quota) -> Result<()> {
        // Every call of the hive sets the agent's quota up again: write only when it changed.
        let row = self
            .first(
                "SELECT quota_max, quota_window FROM actors WHERE id = ?1",
                p![actor.0],
            )?
            .ok_or(Error::UnknownActor)?;
        let c = Cols(&row);
        if c.i64(0)? == i64::from(quota.max) && c.i64(1)? == quota.window_secs {
            return Ok(());
        }
        self.host.execute(
            "UPDATE actors SET quota_max = ?2, quota_window = ?3 WHERE id = ?1",
            p![actor.0, quota.max, quota.window_secs],
        )?;
        Ok(())
    }

    fn actor_kind(&self, actor: ActorId) -> Result<ActorKind> {
        let row = self
            .first("SELECT kind FROM actors WHERE id = ?1", p![actor.0])?
            .ok_or(Error::UnknownActor)?;
        Cols(&row).dec(0)
    }

    fn bump_quota(&self, actor: ActorId, now: i64) -> Result<()> {
        self.tx(|| {
            let row = self
                .first(
                    "SELECT quota_max, quota_window FROM actors WHERE id = ?1",
                    p![actor.0],
                )?
                .ok_or(Error::UnknownActor)?;
            let (max, window) = (Cols(&row).i64(0)?, Cols(&row).i64(1)?);
            let start = now - now.rem_euclid(window.max(1));
            let count = match self.first(
                "SELECT count FROM quota_counter WHERE actor = ?1 AND window_start = ?2",
                p![actor.0, start],
            )? {
                Some(r) => Cols(&r).i64(0)?,
                None => 0,
            };
            if count >= max {
                return Err(Error::QuotaExceeded);
            }
            self.host.execute(
                "INSERT OR REPLACE INTO quota_counter(actor, window_start, count) VALUES (?1, ?2, ?3)",
                p![actor.0, start, count + 1],
            )?;
            Ok(())
        })
    }

    fn find_active_by_hash(&self, scope: ScopeId, hash: &str) -> Result<Option<MemoryRow>> {
        self.find_one(
            &format!("SELECT {MEM_COLS} FROM memories WHERE scope = ?1 AND content_hash = ?2 AND state = 'Active'"),
            p![scope.0, hash],
        )
    }

    fn find_quarantined_by_hash(&self, scope: ScopeId, hash: &str) -> Result<Option<MemoryRow>> {
        self.find_one(
            &format!("SELECT {MEM_COLS} FROM memories WHERE scope = ?1 AND content_hash = ?2 AND state = 'Quarantine' ORDER BY id LIMIT 1"),
            p![scope.0, hash],
        )
    }

    fn count_quarantined_by(&self, scope: ScopeId, actor: ActorId) -> Result<usize> {
        let n = self.scalar(
            "SELECT COUNT(*) FROM memories m WHERE scope = ?1 AND actor = ?2 AND state = 'Quarantine'
             AND NOT EXISTS (SELECT 1 FROM operations o JOIN actors a ON a.id = o.actor
                 WHERE o.id = (SELECT MAX(op) FROM operation_memories WHERE memory = m.id)
                 AND a.kind = 'System' AND o.kind = 'Forget')",
            p![scope.0, actor.0],
        )?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }

    fn find_active_by_topic(
        &self,
        scope: ScopeId,
        kind: MemoryType,
        topic: &str,
    ) -> Result<Option<MemoryRow>> {
        self.find_one(
            &format!("SELECT {MEM_COLS} FROM memories WHERE scope = ?1 AND kind = ?2 AND topic_key = ?3 AND state = 'Active'"),
            p![scope.0, enc(&kind), topic],
        )
    }

    fn next_memory_id(&self) -> Result<MemoryId> {
        let max = self.scalar(
            "SELECT MAX(m) FROM (
               SELECT COALESCE(MAX(id), 0) AS m FROM memories
               UNION ALL SELECT COALESCE(MAX(memory), 0) FROM operation_memories)",
            &[],
        )?;
        Ok(MemoryId(max + 1))
    }

    fn append_all(
        &self,
        op: NewOperation,
        decisions: Vec<NewDecision>,
        jobs: Vec<NewJob>,
    ) -> Result<OpId> {
        self.tx(|| self.append_in(&op, &decisions, &jobs))
    }

    fn append_spending(
        &self,
        op: NewOperation,
        decisions: Vec<NewDecision>,
        jobs: Vec<NewJob>,
        spend: MemoryId,
    ) -> Result<OpId> {
        self.tx(|| {
            let id = self.append_in(&op, &decisions, &jobs)?;
            self.spend_wrong_in(spend)?;
            Ok(id)
        })
    }

    fn record_feedback_flagging(
        &self,
        _memory: MemoryId,
        _actor: ActorId,
        _signal: Signal,
        _at: i64,
        _threshold: u32,
        _flag: &dyn Fn() -> (NewOperation, Vec<NewJob>),
    ) -> Result<Option<OpId>> {
        Err(todo("record_feedback_flagging"))
    }

    fn enqueue(&self, job: NewJob) -> Result<bool> {
        self.insert_job(&job)
    }

    fn claim_job(
        &self,
        _now: i64,
        _only: Option<JobKind>,
        _allow_heavy: bool,
        _lease_secs: i64,
    ) -> Result<Option<JobRecord>> {
        Err(todo("claim_job"))
    }

    fn claim_jobs(
        &self,
        _now: i64,
        _kind: JobKind,
        _lease_secs: i64,
        _limit: usize,
    ) -> Result<Vec<JobRecord>> {
        Err(todo("claim_jobs"))
    }

    fn finish_job(&self, _id: i64, _now: i64) -> Result<()> {
        Err(todo("finish_job"))
    }

    fn finish_jobs(&self, _ids: &[i64], _now: i64) -> Result<()> {
        Err(todo("finish_jobs"))
    }

    fn fail_job(&self, _id: i64, _now: i64, _error: &str, _retry_at: Option<i64>) -> Result<()> {
        Err(todo("fail_job"))
    }

    fn recover_leases(&self, _now: i64) -> Result<usize> {
        Err(todo("recover_leases"))
    }

    fn jobs(&self, _state: Option<JobState>, _limit: usize) -> Result<Vec<JobRecord>> {
        Err(todo("jobs"))
    }

    fn queue_stats(&self, _now: i64) -> Result<QueueStats> {
        Err(todo("queue_stats"))
    }

    fn retry_job(&self, _id: i64, _now: i64) -> Result<()> {
        Err(todo("retry_job"))
    }

    fn prune_jobs(&self, _done_before: i64, _failed_before: i64) -> Result<usize> {
        Err(todo("prune_jobs"))
    }

    fn count_ready_heavy(&self, _now: i64) -> Result<usize> {
        Err(todo("count_ready_heavy"))
    }

    fn count_ready(&self, _kind: JobKind, _now: i64) -> Result<usize> {
        Err(todo("count_ready"))
    }

    fn set_retention(&self, _scope: ScopeId, _days: Option<u32>) -> Result<()> {
        Err(todo("set_retention"))
    }

    fn retention(&self, scope: ScopeId) -> Result<Option<u32>> {
        let row = self
            .first(
                "SELECT retention_days FROM scopes WHERE id = ?1",
                p![scope.0],
            )?
            .ok_or(Error::UnknownScope)?;
        Cols(&row)
            .opt_i64(0)
            .map(|d| d.and_then(|d| u32::try_from(d).ok()))
    }

    fn decay_candidates(&self, _scope: ScopeId, _cutoff: i64) -> Result<Vec<MemoryRow>> {
        Err(todo("decay_candidates"))
    }

    fn system_actor(&self) -> Result<ActorId> {
        if let Some(r) = self.first(
            "SELECT id FROM actors WHERE name = ?1 AND kind = 'System'",
            p![SYSTEM_ACTOR],
        )? {
            return Ok(ActorId(Cols(&r).i64(0)?));
        }
        Ok(ActorId(self.insert(
            "INSERT INTO actors(name, kind, quota_max, quota_window) VALUES (?1, ?2, ?3, 3600)",
            p![SYSTEM_ACTOR, enc(&ActorKind::System), i64::from(u32::MAX)],
        )?))
    }

    fn last_activity(&self, except: ActorId) -> Result<i64> {
        self.scalar(
            "SELECT MAX(COALESCE((SELECT MAX(at) FROM operations WHERE actor != ?1), 0),
                        COALESCE((SELECT MAX(last_used) FROM usage), 0),
                        COALESCE((SELECT MAX(created_at) FROM jobs WHERE kind = ?2), 0))",
            p![except.0, enc(&JobKind::Touch)],
        )
    }

    fn backup_to(&self, _path: &std::path::Path) -> Result<()> {
        Err(Error::Unsupported(
            "backup_to: a Durable Object has no file",
        ))
    }

    fn vacuum(&self) -> Result<()> {
        Err(Error::Unsupported("vacuum"))
    }

    fn purge_many(&self, _ops: Vec<NewOperation>) -> Result<(Vec<OpId>, bool)> {
        Err(todo("purge_many"))
    }

    fn unscrubbed_purged(&self) -> Result<usize> {
        Err(todo("unscrubbed_purged"))
    }

    fn rescrub_purged(&self) -> Result<usize> {
        Err(todo("rescrub_purged"))
    }

    fn is_pinned(&self, memory: MemoryId) -> Result<bool> {
        Ok(self.scalar(
            "SELECT EXISTS(SELECT 1 FROM pins WHERE memory = ?1)",
            p![memory.0],
        )? != 0)
    }

    fn tombstone(&self, _id: MemoryId) -> Result<Option<Tombstone>> {
        Err(todo("tombstone"))
    }

    fn set_pin(&self, memory: MemoryId, at: Option<i64>) -> Result<()> {
        match at {
            Some(at) => self.host.execute(
                "INSERT INTO pins(memory, at) SELECT ?1, ?2 WHERE EXISTS(SELECT 1 FROM memories WHERE id = ?1)
                 ON CONFLICT(memory) DO NOTHING",
                p![memory.0, at],
            )?,
            None => self
                .host
                .execute("DELETE FROM pins WHERE memory = ?1", p![memory.0])?,
        };
        Ok(())
    }

    fn pinned(&self, scope: ScopeId) -> Result<Vec<MemoryRow>> {
        let cols = prefixed(MEM_COLS, "m");
        self.memories(
            &format!(
                "SELECT {cols} FROM pins p JOIN memories m ON m.id = p.memory
                 WHERE m.scope = ?1 AND m.state = 'Active' ORDER BY p.at, m.id"
            ),
            p![scope.0],
        )
    }

    fn set_reviewed(&self, memory: MemoryId, at: i64) -> Result<()> {
        self.host.execute(
            "INSERT INTO reviews(memory, at) SELECT ?1, ?2 WHERE EXISTS(SELECT 1 FROM memories WHERE id = ?1)
             ON CONFLICT(memory) DO UPDATE SET at = MAX(at, ?2)",
            p![memory.0, at],
        )?;
        Ok(())
    }

    fn reviewed_at(&self, memory: MemoryId) -> Result<Option<i64>> {
        self.first("SELECT at FROM reviews WHERE memory = ?1", p![memory.0])?
            .map(|r| Cols(&r).i64(0))
            .transpose()
    }

    fn review_candidates(&self, scope: ScopeId) -> Result<Vec<(MemoryRow, Option<i64>)>> {
        let cols = prefixed(MEM_COLS, "m");
        self.rows(
            &format!(
                "SELECT {cols}, r.at FROM memories m LEFT JOIN reviews r ON r.memory = m.id
                 WHERE m.scope = ?1 AND m.state = 'Active' AND m.category IS NOT NULL ORDER BY m.id"
            ),
            p![scope.0],
        )?
        .iter()
        .map(|r| Ok((memory_from(r)?, Cols(r).opt_i64(20)?)))
        .collect()
    }

    fn put_relation(&self, rel: &RelationRow) -> Result<()> {
        self.host.execute(
            "INSERT INTO relations(source, target, relation, by, confidence, at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6
             WHERE EXISTS(SELECT 1 FROM memories WHERE id = ?1) AND EXISTS(SELECT 1 FROM memories WHERE id = ?2)
             ON CONFLICT(source, target) DO UPDATE SET relation = ?3, by = ?4, confidence = ?5, at = ?6",
            p![
                rel.source.0,
                rel.target.0,
                enc(&rel.relation),
                rel.by.as_str(),
                f64::from(rel.confidence),
                rel.at
            ],
        )?;
        Ok(())
    }

    fn relations_of(&self, memory: MemoryId) -> Result<Vec<RelationRow>> {
        self.rows(
            "SELECT source, target, relation, by, confidence, at FROM relations
             WHERE source = ?1 OR target = ?1 ORDER BY at DESC, source, target",
            p![memory.0],
        )?
        .iter()
        .map(|r| {
            let c = Cols(r);
            #[allow(clippy::cast_possible_truncation)] // stored from an f32
            Ok(RelationRow {
                source: MemoryId(c.i64(0)?),
                target: MemoryId(c.i64(1)?),
                relation: c.dec(2)?,
                by: c.text(3)?,
                confidence: c.f64(4)? as f32,
                at: c.i64(5)?,
            })
        })
        .collect()
    }

    fn timeline(&self, around: &MemoryRow, before: usize, after: usize) -> Result<Vec<MemoryRow>> {
        // The same episode (a session) when there is one, else the whole scope; active only, in
        // the order they became known. `?5 IS NULL` stands for «no episode».
        let filter = "m.scope = ?1 AND (?5 IS NULL OR m.episode = ?5) AND m.state = 'Active'";
        let cols = prefixed(MEM_COLS, "m");
        let older = format!(
            "SELECT {cols} FROM memories m WHERE {filter}
             AND (m.known_since < ?2 OR (m.known_since = ?2 AND m.id < ?3))
             ORDER BY m.known_since DESC, m.id DESC LIMIT ?4"
        );
        let newer = format!(
            "SELECT {cols} FROM memories m WHERE {filter}
             AND (m.known_since > ?2 OR (m.known_since = ?2 AND m.id > ?3))
             ORDER BY m.known_since, m.id LIMIT ?4"
        );
        let run = |sql: &str, n: usize| {
            self.memories(
                sql,
                p![
                    around.scope.0,
                    around.known_since,
                    around.id.0,
                    n,
                    around.episode.as_deref()
                ],
            )
        };
        let mut out = run(&older, before)?;
        out.reverse();
        out.push(around.clone());
        out.extend(run(&newer, after)?);
        Ok(out)
    }

    fn recent(&self, scope: ScopeId, limit: usize) -> Result<Vec<MemoryRow>> {
        self.memories(
            &format!(
                "SELECT {MEM_COLS} FROM memories WHERE scope = ?1 AND state = 'Active'
                 ORDER BY known_since DESC, id DESC LIMIT ?2"
            ),
            p![scope.0, limit],
        )
    }

    fn record_usages(&self, uses: &[(MemoryId, i64)]) -> Result<()> {
        // One statement for all of them: [[id, at]…], each counted once per time it is named.
        let pairs: Vec<[i64; 2]> = uses.iter().map(|(id, at)| [id.0, *at]).collect();
        let pairs = serde_json::to_string(&pairs).unwrap_or_default();
        self.tx(|| {
            self.host.execute(
                "INSERT INTO usage(memory, uses, last_used)
                 SELECT json_extract(value, '$[0]'), 1, json_extract(value, '$[1]') FROM json_each(?1)
                 WHERE EXISTS(SELECT 1 FROM memories WHERE id = json_extract(value, '$[0]'))
                 ON CONFLICT(memory) DO UPDATE SET uses = uses + 1,
                     last_used = MAX(last_used, excluded.last_used)",
                p![pairs.as_str()],
            )?;
            Ok(())
        })
    }

    fn feedback_counts(&self, memory: MemoryId) -> Result<(u32, u32)> {
        Ok(self
            .feedback_counts_many(&[memory])?
            .remove(&memory)
            .unwrap_or((0, 0)))
    }

    // One statement for the whole batch: each statement crosses into the host, and a recall
    // asks this for every candidate.
    fn feedback_counts_many(&self, ids: &[MemoryId]) -> Result<HashMap<MemoryId, (u32, u32)>> {
        let mut out = HashMap::new();
        for r in self.rows(
            "SELECT memory, SUM(signal = 'Useful'), SUM(signal = 'Wrong' AND spent = 0)
             FROM feedback WHERE memory IN (SELECT value FROM json_each(?1)) GROUP BY memory",
            p![id_list(ids)],
        )? {
            let c = Cols(&r);
            let (useful, wrong) = (c.u32(1)?, c.u32(2)?);
            if useful + wrong > 0 {
                out.insert(MemoryId(c.i64(0)?), (useful, wrong));
            }
        }
        Ok(out)
    }

    fn doctor(&self, _model: Option<&str>) -> Result<Vec<Check>> {
        Err(todo("doctor"))
    }

    // The file's `export_all`, read in one transaction. No decisions: the hive registers no
    // deciders, so it never writes one.
    fn export_snapshot(
        &self,
        now: i64,
        after_op: i64,
        _after_decision: i64,
        f: &mut dyn FnMut(ExportRecord) -> Result<()>,
    ) -> Result<()> {
        self.tx(|| {
            f(ExportRecord::Header {
                format: crate::transfer::EXPORT_FORMAT.into(),
                format_version: crate::transfer::EXPORT_FORMAT_VERSION.into(),
                schema_version: crate::sql::VERSION,
                exported_at: now,
            })?;
            let each = |sql: &str,
                        params: &[SqlValue],
                        make: &dyn Fn(Cols) -> Result<ExportRecord>,
                        f: &mut dyn FnMut(ExportRecord) -> Result<()>|
             -> Result<()> {
                for r in self.rows(sql, params)? {
                    f(make(Cols(&r))?)?;
                }
                Ok(())
            };
            each(
                "SELECT id, name, language, retention_days FROM scopes ORDER BY id",
                &[],
                &|c| {
                    Ok(ExportRecord::Scope {
                        id: ScopeId(c.i64(0)?),
                        name: c.text(1)?,
                        language: c.text(2)?,
                        retention_days: c.opt_i64(3)?.and_then(|d| u32::try_from(d).ok()),
                    })
                },
                f,
            )?;
            each(
                "SELECT id, name, kind, quota_max, quota_window FROM actors ORDER BY id",
                &[],
                &|c| {
                    Ok(ExportRecord::Actor {
                        id: ActorId(c.i64(0)?),
                        name: c.text(1)?,
                        kind: c.dec(2)?,
                        quota_max: c.u32(3)?,
                        quota_window: c.i64(4)?,
                    })
                },
                f,
            )?;
            for r in self.rows(
                &format!("SELECT {OP_COLS} FROM operations WHERE id > ?1 ORDER BY id"),
                p![after_op],
            )? {
                f(ExportRecord::Operation(op_from(&r)?))?;
            }
            for r in self.rows(
                "SELECT id, scope, name, budget_tokens FROM blocks ORDER BY id",
                &[],
            )? {
                f(ExportRecord::Block(block_from(&r)?))?;
            }
            each(
                "SELECT block, position, memory FROM block_memories ORDER BY block, position",
                &[],
                &|c| {
                    Ok(ExportRecord::BlockMemory {
                        block: BlockId(c.i64(0)?),
                        position: c.i64(1)?,
                        memory: MemoryId(c.i64(2)?),
                    })
                },
                f,
            )?;
            each(
                "SELECT memory, uses, last_used FROM usage ORDER BY memory",
                &[],
                &|c| {
                    Ok(ExportRecord::Usage {
                        memory: MemoryId(c.i64(0)?),
                        uses: c.u32(1)?,
                        last_used: c.i64(2)?,
                    })
                },
                f,
            )?;
            each(
                "SELECT id, memory, actor, signal, at, spent FROM feedback ORDER BY id",
                &[],
                &|c| {
                    Ok(ExportRecord::Feedback {
                        id: c.i64(0)?,
                        memory: MemoryId(c.i64(1)?),
                        actor: ActorId(c.i64(2)?),
                        signal: c.dec(3)?,
                        at: c.i64(4)?,
                        spent: c.i64(5)? != 0,
                    })
                },
                f,
            )?;
            for (table, pin) in [("pins", true), ("reviews", false)] {
                each(
                    &format!("SELECT memory, at FROM {table} ORDER BY memory"),
                    &[],
                    &|c| {
                        let (memory, at) = (MemoryId(c.i64(0)?), c.i64(1)?);
                        Ok(if pin {
                            ExportRecord::Pin { memory, at }
                        } else {
                            ExportRecord::Review { memory, at }
                        })
                    },
                    f,
                )?;
            }
            each(
                "SELECT source, target, relation, by, confidence, at FROM relations ORDER BY source, target",
                &[],
                &|c| {
                    #[allow(clippy::cast_possible_truncation)] // stored from an f32
                    Ok(ExportRecord::Relation {
                        source: MemoryId(c.i64(0)?),
                        target: MemoryId(c.i64(1)?),
                        relation: c.dec(2)?,
                        by: c.text(3)?,
                        confidence: c.f64(4)? as f32,
                        at: c.i64(5)?,
                    })
                },
                f,
            )?;
            for r in self.rows("SELECT id, name, color, at FROM sectors ORDER BY id", &[])? {
                let c = Cols(&r);
                f(ExportRecord::Sector {
                    id: SectorId(c.i64(0)?),
                    name: c.text(1)?,
                    color: c.text(2)?,
                    at: c.i64(3)?,
                })?;
            }
            each(
                "SELECT sector, memory, at FROM sector_memories ORDER BY sector, at, memory",
                &[],
                &|c| {
                    Ok(ExportRecord::SectorMemory {
                        sector: SectorId(c.i64(0)?),
                        memory: MemoryId(c.i64(1)?),
                        at: c.i64(2)?,
                    })
                },
                f,
            )
        })
    }

    // No embed job: the hive asks the machines for the vectors it lacks (`waiting_for_vectors`).
    fn restore(
        &self,
        next: &mut dyn FnMut() -> Result<Option<(u64, ExportRecord)>>,
        _embed_job: Option<NewJob>,
    ) -> Result<ExportSummary> {
        let out = self.tx(|| self.restore_in(&mut *next));
        self.cache.clear();
        out
    }

    fn scopes(&self) -> Result<Vec<ScopeInfo>> {
        self.rows(
            "SELECT id, name, language, retention_days FROM scopes ORDER BY id",
            &[],
        )?
        .iter()
        .map(|r| {
            let c = Cols(r);
            Ok(ScopeInfo {
                id: ScopeId(c.i64(0)?),
                name: c.text(1)?,
                language: c.text(2)?,
                retention_days: c.opt_i64(3)?.and_then(|d| u32::try_from(d).ok()),
            })
        })
        .collect()
    }

    fn actors(&self) -> Result<Vec<ActorInfo>> {
        self.rows("SELECT id, name, kind FROM actors ORDER BY id", &[])?
            .iter()
            .map(|r| {
                let c = Cols(r);
                Ok(ActorInfo {
                    id: ActorId(c.i64(0)?),
                    name: c.text(1)?,
                    kind: c.dec(2)?,
                })
            })
            .collect()
    }

    fn stats(&self, _model: Option<&str>, _now: i64) -> Result<Stats> {
        Err(todo("stats"))
    }

    fn usage_counts(&self, ids: &[MemoryId]) -> Result<HashMap<MemoryId, u32>> {
        self.rows(
            "SELECT memory, uses FROM usage WHERE memory IN (SELECT value FROM json_each(?1))",
            p![id_list(ids)],
        )?
        .iter()
        .map(|r| Ok((MemoryId(Cols(r).i64(0)?), Cols(r).u32(1)?)))
        .collect()
    }

    fn decisions(&self, _scope: ScopeId, _from: i64, _to: i64) -> Result<Vec<DecisionRecord>> {
        Err(todo("decisions"))
    }

    fn get(&self, id: MemoryId) -> Result<MemoryRow> {
        self.find_one(
            &format!("SELECT {MEM_COLS} FROM memories WHERE id = ?1"),
            p![id.0],
        )?
        .ok_or(Error::NotFound)
    }

    fn device(&self) -> Option<&str> {
        self.device.as_deref()
    }

    fn devices(&self, ids: &[MemoryId]) -> Result<HashMap<MemoryId, String>> {
        // The first operation that touched each memory made it (SQLite takes the bare column
        // from the row of the MIN).
        self.rows(
            "SELECT om.memory, o.device, MIN(o.id) FROM operation_memories om
             JOIN operations o ON o.id = om.op
             WHERE om.memory IN (SELECT value FROM json_each(?1)) GROUP BY om.memory",
            p![id_list(ids)],
        )?
        .iter()
        .filter_map(|r| {
            let c = Cols(r);
            match (c.i64(0), c.opt_text(1)) {
                (Ok(id), Ok(Some(d))) => Some(Ok((MemoryId(id), d))),
                (Err(e), _) | (_, Err(e)) => Some(Err(e)),
                _ => None,
            }
        })
        .collect()
    }

    fn get_many(&self, ids: &[MemoryId]) -> Result<Vec<MemoryRow>> {
        self.memories(
            &format!(
                "SELECT {MEM_COLS} FROM memories WHERE id IN (SELECT value FROM json_each(?1))"
            ),
            p![id_list(ids)],
        )
    }

    fn list(
        &self,
        scope: ScopeId,
        state: Option<State>,
        kind: Option<MemoryType>,
    ) -> Result<Vec<MemoryRow>> {
        self.memories(
            &format!(
                "SELECT {MEM_COLS} FROM memories WHERE scope = ?1
                 AND (?2 IS NULL OR state = ?2) AND (?3 IS NULL OR kind = ?3) ORDER BY id"
            ),
            p![scope.0, state.map(|s| enc(&s)), kind.map(|k| enc(&k))],
        )
    }

    fn search(&self, scope: ScopeId, query: &str, opts: &SearchOpts) -> Result<Vec<Hit>> {
        let Some(q) = fts_query(&self.scope_language(scope)?, query) else {
            return Ok(Vec::new());
        };
        let cols = prefixed(MEM_COLS, "m");
        let mut params: Vec<SqlValue> = vec![q.into(), scope.0.into()];
        params.extend(visibility_params(opts));
        params.push(opts.limit.into());
        self.rows(
            &format!(
                "SELECT {cols}, -bm25(memories_fts) AS score
                 FROM memories_fts JOIN memories m ON m.id = memories_fts.rowid
                 WHERE memories_fts MATCH :q AND m.scope = :scope AND {}
                 ORDER BY score DESC, m.id LIMIT :limit",
                visibility(opts)
            ),
            &params,
        )?
        .iter()
        .map(|r| {
            Ok(Hit {
                memory: memory_from(r)?,
                score: Cols(r).f64(20)?,
            })
        })
        .collect()
    }

    fn history(&self, id: MemoryId) -> Result<Vec<Operation>> {
        self.ops(&crate::sql::history_sql(), p![id.0])
    }

    // A scope with nothing visible answers without the full-text scan: `MATCH` reads the index of
    // every scope before the join drops the others'.
    // In SQL, on the indexed text (`stem_text` of title and content, the stems `Coverage` would
    // find): nothing is stemmed again here, and only the hits that cover cross into the host.
    // The coverage is counted on the `search` page itself, so the answer is the default's.
    fn search_covering(
        &self,
        scope: ScopeId,
        query: &str,
        opts: &SearchOpts,
        wanted: &HashSet<String>,
        needed: f64,
    ) -> Result<Vec<Hit>> {
        let Some(q) = fts_query(&self.scope_language(scope)?, query) else {
            return Ok(Vec::new());
        };
        if self.visible_ids(scope, opts)?.is_empty() {
            return Ok(Vec::new());
        }
        let cols = prefixed(MEM_COLS, "m");
        let mut params: Vec<SqlValue> = vec![q.into(), scope.0.into()];
        params.extend(visibility_params(opts));
        params.push(opts.limit.into());
        let mut found = Vec::new();
        for (i, w) in wanted.iter().enumerate() {
            found.push(format!(
                "(instr(' ' || indexed || ' ', ' ' || :w{i} || ' ') > 0)"
            ));
            params.push(w.as_str().into());
        }
        let found = if found.is_empty() {
            "0".to_owned()
        } else {
            found.join(" + ")
        };
        params.push(needed.into());
        let rows = self.rows(
            &format!(
                "SELECT * FROM (
                     SELECT {cols}, -bm25(memories_fts) AS score, memories_fts.text AS indexed
                     FROM memories_fts JOIN memories m ON m.id = memories_fts.rowid
                     WHERE memories_fts MATCH :q AND m.scope = :scope AND {}
                     ORDER BY score DESC, m.id LIMIT :limit)
                 WHERE {found} >= :needed ORDER BY score DESC, id",
                visibility(opts)
            ),
            &params,
        )?;
        rows.iter()
            .map(|r| {
                Ok(Hit {
                    memory: memory_from(r)?,
                    score: Cols(r).f64(20)?,
                })
            })
            .collect()
    }

    fn operation(&self, id: OpId) -> Result<Operation> {
        self.ops(
            &format!("SELECT {OP_COLS} FROM operations WHERE id = ?1"),
            p![id.0],
        )?
        .pop()
        .ok_or(Error::NotFound)
    }

    fn last_op(&self) -> Result<i64> {
        self.scalar("SELECT COALESCE(MAX(id), 0) FROM operations", &[])
    }

    fn op_mark(&self, _id: i64) -> Result<Option<String>> {
        Err(todo("op_mark"))
    }

    fn operations_from(&self, from: OpId) -> Result<Vec<Operation>> {
        self.ops(
            &format!("SELECT {OP_COLS} FROM operations WHERE id >= ?1 ORDER BY id"),
            p![from.0],
        )
    }

    fn operations_by_actor(&self, actor: ActorId) -> Result<Vec<Operation>> {
        self.ops(&crate::sql::by_actor_sql(), p![actor.0])
    }

    fn pending_embeddings(&self, model: &str, limit: usize) -> Result<Vec<(MemoryId, String)>> {
        self.rows(
            "SELECT m.id, m.content FROM memories m
             WHERE m.state != 'Archived'
               AND NOT EXISTS (SELECT 1 FROM vectors v WHERE v.memory = m.id AND v.model = ?1)
             ORDER BY m.id DESC LIMIT ?2",
            p![model, limit],
        )?
        .iter()
        .map(|r| Ok((MemoryId(Cols(r).i64(0)?), Cols(r).text(1)?)))
        .collect()
    }

    fn vector_of(&self, id: MemoryId, model: &str) -> Result<Option<Vec<f32>>> {
        let Some(r) = self.first(
            "SELECT vec FROM vectors WHERE memory = ?1 AND model = ?2 AND dim > 0",
            p![id.0, model],
        )?
        else {
            return Ok(None);
        };
        Ok(Some(
            Cols(&r)
                .blob(0)?
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect(),
        ))
    }

    fn put_vectors(&self, model: &str, dim: usize, vectors: &[(MemoryId, Vec<f32>)]) -> Result<()> {
        self.forget_vectors();
        self.tx(|| {
            for (id, v) in vectors {
                let changed = self.host.execute(
                    "INSERT OR REPLACE INTO vectors(memory, model, dim, vec)
                     SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM memories WHERE id = ?1)",
                    p![id.0, model, dim, to_blob(v)],
                )?;
                if changed == 0 {
                    return Err(Error::NotFound);
                }
            }
            Ok(())
        })
    }

    fn mark_unembeddable(&self, model: &str, memories: &[MemoryId]) -> Result<()> {
        self.forget_vectors();
        self.tx(|| {
            for id in memories {
                self.host.execute(
                    "INSERT OR REPLACE INTO vectors(memory, model, dim, vec)
                     SELECT ?1, ?2, 0, x'' WHERE EXISTS (SELECT 1 FROM memories WHERE id = ?1)",
                    p![id.0, model],
                )?;
            }
            Ok(())
        })
    }

    fn create_block(&self, scope: ScopeId, name: &str, budget_tokens: usize) -> Result<BlockId> {
        Ok(BlockId(self.insert(
            "INSERT INTO blocks(scope, name, budget_tokens) VALUES (?1, ?2, ?3)",
            p![scope.0, name, budget_tokens],
        )?))
    }

    fn block(&self, id: BlockId) -> Result<Block> {
        self.first(
            "SELECT id, scope, name, budget_tokens FROM blocks WHERE id = ?1",
            p![id.0],
        )?
        .map(|r| block_from(&r))
        .transpose()?
        .ok_or(Error::NotFound)
    }

    fn blocks(&self, scope: ScopeId) -> Result<Vec<Block>> {
        self.rows(
            "SELECT id, scope, name, budget_tokens FROM blocks WHERE scope = ?1 ORDER BY id",
            p![scope.0],
        )?
        .iter()
        .map(|r| block_from(r))
        .collect()
    }

    fn set_block_memories(&self, block: BlockId, memories: &[MemoryId]) -> Result<()> {
        self.tx(|| {
            self.host
                .execute("DELETE FROM block_memories WHERE block = ?1", p![block.0])?;
            for (position, m) in memories.iter().enumerate() {
                self.host.execute(
                    "INSERT INTO block_memories(block, position, memory) VALUES (?1, ?2, ?3)",
                    p![block.0, position, m.0],
                )?;
            }
            Ok(())
        })
    }

    fn block_memories(&self, block: BlockId) -> Result<Vec<MemoryId>> {
        self.rows(
            "SELECT memory FROM block_memories WHERE block = ?1 ORDER BY position",
            p![block.0],
        )?
        .iter()
        .map(|r| Ok(MemoryId(Cols(r).i64(0)?)))
        .collect()
    }

    fn create_sector(&self, name: &str, color: &str, at: i64) -> Result<SectorId> {
        self.insert(
            "INSERT INTO sectors(name, color, at) VALUES (?1, ?2, ?3)",
            p![name, color, at],
        )
        .map(SectorId)
        .map_err(name_taken)
    }

    fn update_sector(&self, id: SectorId, name: &str, color: &str) -> Result<()> {
        let n = self
            .host
            .execute(
                "UPDATE sectors SET name = ?2, color = ?3 WHERE id = ?1",
                p![id.0, name, color],
            )
            .map_err(name_taken)?;
        if n == 0 { Err(Error::NotFound) } else { Ok(()) }
    }

    fn delete_sector(&self, id: SectorId) -> Result<()> {
        self.tx(|| {
            self.host
                .execute("DELETE FROM sector_memories WHERE sector = ?1", p![id.0])?;
            match self
                .host
                .execute("DELETE FROM sectors WHERE id = ?1", p![id.0])?
            {
                0 => Err(Error::NotFound),
                _ => Ok(()),
            }
        })
    }

    fn change_sector(
        &self,
        id: SectorId,
        add: &[MemoryId],
        remove: &[MemoryId],
        at: i64,
    ) -> Result<()> {
        self.tx(|| {
            for m in add {
                self.host.execute(
                    "INSERT OR IGNORE INTO sector_memories(sector, memory, at) VALUES (?1, ?2, ?3)",
                    p![id.0, m.0, at],
                )?;
            }
            for m in remove {
                self.host.execute(
                    "DELETE FROM sector_memories WHERE sector = ?1 AND memory = ?2",
                    p![id.0, m.0],
                )?;
            }
            Ok(())
        })
    }

    fn sectors(&self) -> Result<Vec<Sector>> {
        let mut out = self
            .rows("SELECT id, name, color, at FROM sectors ORDER BY id", &[])?
            .iter()
            .map(|r| {
                let c = Cols(r);
                Ok(Sector {
                    id: SectorId(c.i64(0)?),
                    name: c.text(1)?,
                    color: c.text(2)?,
                    at: c.i64(3)?,
                    members: Vec::new(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        for r in self.rows(
            "SELECT sector, memory FROM sector_memories ORDER BY sector, at, memory",
            &[],
        )? {
            let (sector, memory) = (Cols(&r).i64(0)?, MemoryId(Cols(&r).i64(1)?));
            if let Some(s) = out.iter_mut().find(|s| s.id.0 == sector) {
                s.members.push(memory);
            }
        }
        Ok(out)
    }

    fn rebuild_projection(&self) -> Result<()> {
        Err(todo("rebuild_projection"))
    }
}

/// A sector name that another sector has (the host says so in its own words).
fn name_taken(e: Error) -> Error {
    match e {
        Error::SqlHost(m) if m.contains("UNIQUE") => Error::Sector("another sector has that name"),
        e => e,
    }
}
