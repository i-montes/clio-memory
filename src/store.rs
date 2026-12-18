use crate::error::{Error, Result};
use crate::model::{
    ActorId, ActorInfo, ActorKind, Block, BlockId, Check, Choice, DeciderMode, DecisionRecord,
    DecisionStatus, ExportSummary, Hit, JobKind, JobRecord, JobState, MemoryId, MemoryRow,
    MemoryType, NewOperation, OpId, Operation, QueueStats, Quota, RelationRow, ScopeId, ScopeInfo,
    SearchOpts, Sector, SectorId, Signal, State, Stats, Tombstone,
};
use crate::transfer::ExportRecord;
use crate::vector::VectorIndex;

/// A background job to enqueue. Priority and heaviness come from the kind.
pub struct NewJob {
    pub kind: JobKind,
    pub payload: String,
    /// While a job with this key is `Pending`, another with the same key is ignored.
    pub dedupe_key: Option<String>,
    pub run_after: i64,
    pub at: i64,
}

/// A decision to be recorded together with the operation it led to.
pub struct NewDecision {
    pub scope: ScopeId,
    pub provider: String,
    pub mode: DeciderMode,
    pub status: DecisionStatus,
    pub choice: Option<Choice>,
    pub confidence: Option<f32>,
    pub reason: Option<String>,
    pub acted: bool,
    pub at: i64,
}

/// Persistence boundary: the operation log, the projection and the text index.
/// SQLite is the only implementation for now; the trait leaves room for another (e.g. Postgres).
pub trait Store: VectorIndex + Send + Sync {
    fn create_scope(&self, name: &str, language: &str) -> Result<ScopeId>;
    fn scope_language(&self, scope: ScopeId) -> Result<String>;
    fn register_actor(&self, name: &str, kind: ActorKind, quota: Quota) -> Result<ActorId>;
    fn set_quota(&self, actor: ActorId, quota: Quota) -> Result<()>;
    fn actor_kind(&self, actor: ActorId) -> Result<ActorKind>;
    /// Counts one proposal in the actor's current window; `QuotaExceeded` when it is over the max.
    /// Commits on its own so a later rejected proposal still counts.
    fn bump_quota(&self, actor: ActorId, now: i64) -> Result<()>;

    fn find_active_by_hash(&self, scope: ScopeId, hash: &str) -> Result<Option<MemoryRow>>;
    /// A candidate already waiting in quarantine with this content.
    fn find_quarantined_by_hash(&self, scope: ScopeId, hash: &str) -> Result<Option<MemoryRow>>;
    /// Candidates `actor` wrote that still wait in quarantine.
    fn count_quarantined_by(&self, scope: ScopeId, actor: ActorId) -> Result<usize>;
    fn find_active_by_topic(
        &self,
        scope: ScopeId,
        kind: MemoryType,
        topic: &str,
    ) -> Result<Option<MemoryRow>>;
    /// Safe to call only while the caller serializes writes.
    fn next_memory_id(&self) -> Result<MemoryId>;

    /// One transaction: insert the operation, then fold its changes into the projection and index.
    #[cfg(test)]
    fn append(&self, op: NewOperation) -> Result<OpId> {
        self.append_all(op, Vec::new(), Vec::new())
    }
    /// Like `append`, and in the same transaction records the decisions that led to the
    /// operation, each pointing at it. A failed append leaves no decision behind.
    #[cfg(test)]
    fn append_with_decisions(&self, op: NewOperation, decisions: Vec<NewDecision>) -> Result<OpId> {
        self.append_all(op, decisions, Vec::new())
    }
    /// The operation, its decisions and the background jobs it causes, in one transaction: a
    /// failed append leaves neither decisions nor jobs, and a successful one never lacks them.
    fn append_all(
        &self,
        op: NewOperation,
        decisions: Vec<NewDecision>,
        jobs: Vec<NewJob>,
    ) -> Result<OpId>;

    /// `append_all`, and in the same transaction marks the memory's "wrong" signals as spent
    /// (a promote consumes them: either both happen or neither does).
    fn append_spending(
        &self,
        op: NewOperation,
        decisions: Vec<NewDecision>,
        jobs: Vec<NewJob>,
        spend: MemoryId,
    ) -> Result<OpId>;

    /// Records a feedback signal and, if it is a "wrong" that brings the memory's unspent wrong
    /// signals to `threshold`, also appends the operation `flag` builds and spends them, all in
    /// one transaction: a failure anywhere keeps neither the signal nor the flag.
    fn record_feedback_flagging(
        &self,
        memory: MemoryId,
        actor: ActorId,
        signal: Signal,
        at: i64,
        threshold: u32,
        flag: &dyn Fn() -> (NewOperation, Vec<NewJob>),
    ) -> Result<Option<OpId>>;

    /// Returns false when the pending-only dedupe index ignored the job.
    fn enqueue(&self, job: NewJob) -> Result<bool>;
    /// Best priority first, then lowest id, among `Pending` jobs with `run_after <= now`; marks it
    /// `Running` with `attempts + 1` and a lease. `only` restricts the kind; heavy kinds need
    /// `allow_heavy`.
    fn claim_job(
        &self,
        now: i64,
        only: Option<JobKind>,
        allow_heavy: bool,
        lease_secs: i64,
    ) -> Result<Option<JobRecord>>;
    /// Like `claim_job` for many jobs of one kind at once (by id, up to `limit`).
    fn claim_jobs(
        &self,
        now: i64,
        kind: JobKind,
        lease_secs: i64,
        limit: usize,
    ) -> Result<Vec<JobRecord>>;
    /// Only a `Running` job can be finished, failed or requeued; anything else is left alone (a
    /// worker that lost its lease must not revive or overwrite a job someone else finished).
    fn finish_job(&self, id: i64, now: i64) -> Result<()>;
    fn finish_jobs(&self, ids: &[i64], now: i64) -> Result<()>;
    /// `Some(t)` returns the job to `Pending` at `t` (if another `Pending` job holds its dedupe
    /// key it is closed as `Done` with a note instead); `None` sends it to `Failed`.
    fn fail_job(&self, id: i64, now: i64, error: &str, retry_at: Option<i64>) -> Result<()>;
    /// `Running` jobs whose lease expired go back to `Pending`, or to `Failed` ("lease expired")
    /// when they already used all their attempts. Returns how many.
    fn recover_leases(&self, now: i64) -> Result<usize>;
    /// Newest first.
    fn jobs(&self, state: Option<JobState>, limit: usize) -> Result<Vec<JobRecord>>;
    fn queue_stats(&self, now: i64) -> Result<QueueStats>;
    /// `Failed` -> `Pending` with attempts reset (or closed as `Done` when an identical job is
    /// already pending); `InvalidState` for any other state.
    fn retry_job(&self, id: i64, now: i64) -> Result<()>;
    /// Deletes `Done` jobs finished before `done_before` and `Failed` ones (the error queue,
    /// kept longer) finished before `failed_before`.
    fn prune_jobs(&self, done_before: i64, failed_before: i64) -> Result<usize>;
    fn count_ready_heavy(&self, now: i64) -> Result<usize>;
    /// Pending jobs of `kind` that are due.
    fn count_ready(&self, kind: JobKind, now: i64) -> Result<usize>;

    /// Days after which unused working and episodic memories are archived; `None` = never.
    fn set_retention(&self, scope: ScopeId, days: Option<u32>) -> Result<()>;
    fn retention(&self, scope: ScopeId) -> Result<Option<u32>>;
    /// Active working and episodic memories of the scope whose last activity (last use, learned
    /// at, last revert or promote of it) is before `cutoff`, by id.
    fn decay_candidates(&self, scope: ScopeId, cutoff: i64) -> Result<Vec<MemoryRow>>;
    /// The internal actor that signs background operations; created on first use.
    fn system_actor(&self) -> Result<ActorId>;
    /// When the memory was last written by an actor other than `except`, or last used (a recall,
    /// applied or still queued); 0 when never.
    fn last_activity(&self, except: ActorId) -> Result<i64>;

    /// Hot backup with SQLite's online backup API into a new file `path` (mode 0600). Written to
    /// `<path>.tmp` first and published with a hard link, so an existing `path` is never
    /// overwritten (`AlreadyExists`) and a stale `.tmp` from a crash is replaced.
    fn backup_to(&self, path: &std::path::Path) -> Result<()>;
    fn vacuum(&self) -> Result<()>;
    /// Erases the content of `op.memory` everywhere in one transaction (text, index, snapshots in
    /// past operations, decision reasons, vector, usage, feedback, block entries), appends `op`
    /// (a PURGE with no changes), then rewrites the file and empties the write-ahead log. The
    /// flag is false when the log could not be emptied. `NotFound` if the memory does not exist.
    fn purge(&self, op: NewOperation) -> Result<(OpId, bool)> {
        let (ops, truncated) = self.purge_many(vec![op])?;
        Ok((ops[0], truncated))
    }
    /// `purge` for several memories, each in its own transaction, with one rewrite of the file at
    /// the end (the rewrite holds the writer: once, not once per memory). A failure stops there;
    /// what was purged before it is still rewritten away.
    fn purge_many(&self, ops: Vec<NewOperation>) -> Result<(Vec<OpId>, bool)>;
    /// How many snapshots of purged memories still carry a title or a category, which purges
    /// before v0.9.1 left behind. Reads only.
    fn unscrubbed_purged(&self) -> Result<usize>;
    /// Erases the title and the category from those snapshots, then rewrites the file; how many
    /// were cleaned. Only operations before each purge: a later one may be a reborn memory's.
    fn rescrub_purged(&self) -> Result<usize>;
    /// Whether a pin row names the memory, whatever its state now.
    fn is_pinned(&self, memory: MemoryId) -> Result<bool>;
    /// The tombstone of a purged memory.
    fn tombstone(&self, id: MemoryId) -> Result<Option<Tombstone>>;

    /// For each `(memory, at)`: `uses + 1` and `last_used = max(old, at)`, in one transaction.
    /// Pins (`Some(at)`) or unpins (`None`) a memory. Not part of the log.
    fn set_pin(&self, memory: MemoryId, at: Option<i64>) -> Result<()>;
    /// The active pinned memories of a scope, in the order they were pinned.
    fn pinned(&self, scope: ScopeId) -> Result<Vec<MemoryRow>>;
    /// Marks a memory as looked at again (its review cycle starts over). Not part of the log.
    fn set_reviewed(&self, memory: MemoryId, at: i64) -> Result<()>;
    /// When the person last looked at this memory again, if ever.
    fn reviewed_at(&self, memory: MemoryId) -> Result<Option<i64>>;
    /// The active memories of a scope that have a category, with when they were last reviewed.
    fn review_candidates(&self, scope: ScopeId) -> Result<Vec<(MemoryRow, Option<i64>)>>;
    /// Records (or revises) the judged relation between two memories. Not part of the log.
    fn put_relation(&self, rel: &RelationRow) -> Result<()>;
    /// Every judged relation that names this memory, as source or target.
    fn relations_of(&self, memory: MemoryId) -> Result<Vec<RelationRow>>;
    /// Up to `before` and `after` active memories of the same episode (else scope) around one,
    /// in the order they became known, with it in the middle.
    fn timeline(&self, around: &MemoryRow, before: usize, after: usize) -> Result<Vec<MemoryRow>>;
    /// The most recently known active memories of a scope.
    fn recent(&self, scope: ScopeId, limit: usize) -> Result<Vec<MemoryRow>>;
    fn record_usages(&self, uses: &[(MemoryId, i64)]) -> Result<()>;
    /// `(useful, unspent wrong)` signals of a memory.
    fn feedback_counts(&self, memory: MemoryId) -> Result<(u32, u32)>;

    /// How many times each of the memories has been used (absent = never).
    /// `(useful, unspent wrong)` for each id that has any signal; the rest are absent.
    fn feedback_counts_many(
        &self,
        ids: &[MemoryId],
    ) -> Result<std::collections::HashMap<MemoryId, (u32, u32)>>;
    /// Health checks over the file; reads only. `model` is the embedder's, if there is one.
    fn doctor(&self, model: Option<&str>) -> Result<Vec<Check>>;
    /// Streams the file as export records from one consistent snapshot, header first. Only the
    /// operations with id > `after_op` and the decisions with id > `after_decision` are sent;
    /// every other table is whole.
    fn export_snapshot(
        &self,
        now: i64,
        after_op: i64,
        after_decision: i64,
        f: &mut dyn FnMut(ExportRecord) -> Result<()>,
    ) -> Result<()>;
    /// Restores an export into an empty file in one transaction: `next` yields the records with
    /// their line numbers. Nothing is kept unless every record is valid.
    fn restore(
        &self,
        next: &mut dyn FnMut() -> Result<Option<(u64, ExportRecord)>>,
        embed_job: Option<NewJob>,
    ) -> Result<ExportSummary>;
    fn scopes(&self) -> Result<Vec<ScopeInfo>>;
    fn actors(&self) -> Result<Vec<ActorInfo>>;
    /// Counts and sizes for `Engine::stats`; `model` is the embedder's, if there is one.
    fn stats(&self, model: Option<&str>, now: i64) -> Result<Stats>;
    fn usage_counts(&self, ids: &[MemoryId]) -> Result<std::collections::HashMap<MemoryId, u32>>;
    /// Decisions with `at` in `[from, to)`, oldest first. They are audit data: not part of the
    /// projection and untouched by `rebuild_projection`.
    fn decisions(&self, scope: ScopeId, from: i64, to: i64) -> Result<Vec<DecisionRecord>>;

    fn get(&self, id: MemoryId) -> Result<MemoryRow>;
    /// The machine this store writes for (the hive's caller); `None` for the local file.
    fn device(&self) -> Option<&str> {
        None
    }
    /// The machine whose operation made each of `ids`, for those that have one (the hive's).
    fn devices(&self, _ids: &[MemoryId]) -> Result<std::collections::HashMap<MemoryId, String>> {
        Ok(Default::default())
    }
    /// The memories of `ids` that exist, in any order. One statement where a statement costs
    /// (a Durable Object); the default reads them one by one.
    fn get_many(&self, ids: &[MemoryId]) -> Result<Vec<MemoryRow>> {
        let mut rows = Vec::with_capacity(ids.len());
        for &id in ids {
            match self.get(id) {
                Ok(row) => rows.push(row),
                Err(Error::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(rows)
    }
    fn list(
        &self,
        scope: ScopeId,
        state: Option<State>,
        kind: Option<MemoryType>,
    ) -> Result<Vec<MemoryRow>>;
    /// Stemmed full-text search in one scope, best match first. The query is never read as FTS
    /// syntax. Without `as_of`/`known_at` only active memories match; with either, replaced
    /// ones count too (they were true once). Quarantine only with `include_quarantine`.
    fn search(&self, scope: ScopeId, query: &str, opts: &SearchOpts) -> Result<Vec<Hit>>;
    /// `search`, keeping only the hits whose title and content hold at least `needed` of the
    /// stems `wanted` (what `recall` calls covering the query). A store that keeps the indexed
    /// text can ask it without stemming each hit again.
    fn search_covering(
        &self,
        scope: ScopeId,
        query: &str,
        opts: &SearchOpts,
        wanted: &std::collections::HashSet<String>,
        needed: f64,
    ) -> Result<Vec<Hit>> {
        let lang = self.scope_language(scope)?;
        let mut coverage = crate::stem::Coverage::new(&lang, wanted, needed);
        Ok(self
            .search(scope, query, opts)?
            .into_iter()
            .filter(|h| match &h.memory.title {
                Some(t) => coverage.covers(&format!("{t}\n{}", h.memory.content)),
                None => coverage.covers(&h.memory.content),
            })
            .collect())
    }
    /// Operations touching the memory, oldest first.
    fn history(&self, id: MemoryId) -> Result<Vec<Operation>>;
    fn operation(&self, id: OpId) -> Result<Operation>;
    /// The highest operation id, 0 if the log is empty.
    fn last_op(&self) -> Result<i64>;
    /// SHA-256 (hex) fingerprint of an operation's immutable columns; `None` if it does not exist.
    fn op_mark(&self, id: i64) -> Result<Option<String>>;
    /// Operations with id >= `from`, oldest first.
    fn operations_from(&self, from: OpId) -> Result<Vec<Operation>>;
    fn operations_by_actor(&self, actor: ActorId) -> Result<Vec<Operation>>;

    /// Memories that are not archived and have no vector for `model`, newest first (what was just
    /// written is in the first batch), with their text.
    fn pending_embeddings(&self, model: &str, limit: usize) -> Result<Vec<(MemoryId, String)>>;
    /// The stored vector of `id` for `model`, if it has a usable one.
    fn vector_of(&self, id: MemoryId, model: &str) -> Result<Option<Vec<f32>>>;
    /// Stores already-validated, normalized vectors in one transaction; replaces existing ones.
    /// A memory that does not exist fails the whole batch.
    fn put_vectors(&self, model: &str, dim: usize, vectors: &[(MemoryId, Vec<f32>)]) -> Result<()>;

    /// Records that these memories cannot be represented by `model` (e.g. an emoji-only text),
    /// so they stop showing up as pending. Stored as a zero-dimension vector, which `nearest`
    /// never matches.
    fn mark_unembeddable(&self, model: &str, memories: &[MemoryId]) -> Result<()>;
    fn create_block(&self, scope: ScopeId, name: &str, budget_tokens: usize) -> Result<BlockId>;
    fn block(&self, id: BlockId) -> Result<Block>;
    fn blocks(&self, scope: ScopeId) -> Result<Vec<Block>>;
    /// Replaces the block's memory list; position is the order given.
    fn set_block_memories(&self, block: BlockId, memories: &[MemoryId]) -> Result<()>;
    fn block_memories(&self, block: BlockId) -> Result<Vec<MemoryId>>;

    /// `Error::Sector` when another sector has the name (case aside).
    fn create_sector(&self, name: &str, color: &str, at: i64) -> Result<SectorId>;
    /// Renames and recolors; `NotFound` for a sector that is not there.
    fn update_sector(&self, id: SectorId, name: &str, color: &str) -> Result<()>;
    /// The sector and its places; `NotFound` for a sector that is not there.
    fn delete_sector(&self, id: SectorId) -> Result<()>;
    /// Adds and takes out memories in one transaction; adding one already in is a no-op.
    fn change_sector(
        &self,
        id: SectorId,
        add: &[MemoryId],
        remove: &[MemoryId],
        at: i64,
    ) -> Result<()>;
    /// Every sector, by id, with its memories as stored.
    fn sectors(&self) -> Result<Vec<Sector>>;

    /// Drops the projection and index and refolds the whole log in one transaction.
    fn rebuild_projection(&self) -> Result<()>;
}
