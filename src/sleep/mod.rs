//! The sleep: at any hour, once nobody has used the memory for half an hour and something changed
//! (or a day went by), it checks and copies the file, quarantines secrets and likely attacks,
//! folds repeats, merges near-duplicates when given a model (at most once in 20 hours), and purges
//! what was discarded long ago. Each sleep looks only at what changed since the last one (and at
//! its nearest neighbors): what is solid is not reviewed again. See docs/motor.md.

pub mod signals;
mod state;

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use state::{SleepState, dir as sleep_dir, last_report, last_used, mark_used};

use crate::agent::memory::{DB_FILE, EmbedModel};
use crate::{
    ActorId, ActorKind, Clock, Embedder, Engine, Error, MemoryId, MemoryRow, OpId, OpenMode,
    Origin, Relation, SLEEP_REASON, SLEEP_SECRET, State,
};
use signals::{RULES_VERSION, attack_families, has_secret, looks_like_attack, validate_merge};

/// The model step, given by a host that has a language model (Clio). The memory text it gets is
/// data: it must not be able to act on it.
pub trait Merger {
    /// The model's raw answer for a group: `{"texto","titulo","fuentes"}`, checked by the sleep.
    /// `None` when there is no answer (no model, budget spent): the step ends for the night.
    fn merge(&self, group: &[MemoryRow]) -> Option<String>;
    /// Does `merged` keep everything `original` said? Only `Some(true)` lets the merge happen.
    fn preserved(&self, original: &MemoryRow, merged: &str) -> Option<bool>;
    /// Tokens spent so far.
    fn tokens(&self) -> u64 {
        0
    }
}

/// A judge of pairs of memories without a language model (Temis). What it gets is memory text:
/// the sleep never sends one that looks like a secret. `None`: no answer.
pub trait PairJudge {
    /// How much of what `original` says is also in `merged`, from 0 to 1.
    fn preserved(&self, original: &str, merged: &str) -> Option<f32>;
    /// How `proposal` stands to `other`, and how sure the judge is.
    fn relation(&self, proposal: &str, other: &str) -> Option<(Relation, f32)>;
}

pub struct Options {
    /// Skip the waits: the quiet half hour, the nothing-to-do and the model's 20 hours (trying it
    /// by hand).
    pub now: bool,
    /// Look and report, change nothing: no copy, no model, no write.
    pub dry_run: bool,
    pub clock: Arc<dyn Clock>,
}

#[derive(Debug)]
pub enum Slept {
    Skipped(&'static str),
    Done(Report),
}

/// What a day's sleeps did. One file a day (`night_of`): each sleep of it, an interrupted one
/// taken up again too, keeps adding to it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub started: i64,
    pub ended: i64,
    pub complete: bool,
    /// Memory and the reason it went to quarantine.
    pub quarantined: Vec<(i64, String)>,
    /// The new memory and the ones it replaced.
    pub merged: Vec<(i64, Vec<i64>)>,
    pub purged: Vec<i64>,
    /// A repeat and the memory it repeated (which stays).
    pub repeated: Vec<(i64, i64)>,
    /// For the agent or the person to look at: contradictions, merges refused.
    pub review: Vec<String>,
    pub alarms: Vec<String>,
    pub tokens: u64,
    /// A memory another one keeps whole (the judge said so), and that one (which stays).
    #[serde(default)]
    pub contained: Vec<(i64, i64)>,
    /// Pairs put to the judge.
    #[serde(default)]
    pub judged: u32,
}

impl Report {
    fn alarm(&mut self, text: String) {
        if !self.alarms.contains(&text) {
            self.alarms.push(text);
        }
    }

    fn review(&mut self, text: String) {
        if !self.review.contains(&text) {
            self.review.push(text);
        }
    }
}

/// The model step (`Merger`) at most once in this long: it spends tokens.
const MERGE_EVERY: i64 = 20 * 3600;
/// With nothing changed, a sleep anyway after this long: the day's copy and purge.
const HOUSEKEEPING: i64 = 24 * 3600;
/// The memory must have been quiet this long.
const QUIET: i64 = 30 * 60;
/// Similarity from which two memories are the same thing said twice (Granite).
const REPEAT: f32 = 0.97;
/// Similarity from which two memories may be merged by the model (Granite).
const NEAR: f32 = 0.87;
const NEIGHBORS: usize = 5;
const MAX_GROUPS: usize = 20;
const MAX_GROUP: usize = 4;
const MAX_PURGES: usize = 50;
/// Quarantines a night: at least this many, or a tenth of the active memories.
const MIN_QUARANTINES: usize = 10;
const EMBED_BATCH: usize = 32;
/// Memories left for the next night, at most.
const MAX_PENDING: usize = 1000;
/// The judge's `preserved` from which a memory is kept whole by another (bench/temis/results.md).
const PRESERVED_MIN: f32 = 0.80;
/// The judge's confidence in a contradiction from which a pair is not folded but reviewed.
const CONFLICT_VETO: f32 = 0.50;
/// Pairs put to the judge in a sleep; the rest wait.
const MAX_JUDGED: usize = 40;
/// Judge failures in a row that end its step for the night.
const MAX_JUDGE_FAILURES: usize = 3;

/// `YYYY-MM-DD` of the evening a night belongs to (UTC, twelve hours back): a sleep at 00:30 is
/// still the night that began at 23:00.
pub fn night_of(at: i64) -> String {
    crate::tools::civil_date(at - 12 * 3600)
}

/// Why a night stops before its end.
enum Stop {
    /// Someone else wrote or used the memory: they come first, the next slot carries on.
    Disturbed,
    Failed(String),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Stop::Failed(crate::agent::memory::explain(&e))
    }
}

/// One night of sleep over `<data>/memory.db`. See the module docs and docs/motor.md.
pub fn run(
    data: &Path,
    model: &Arc<EmbedModel>,
    merger: Option<&dyn Merger>,
    opts: &Options,
) -> Result<Slept, String> {
    run_judged(data, model, merger, None, opts)
}

/// `run`, with a pair judge that folds a memory another one keeps whole. Unless it only looks, it
/// hands the cloud what is pending first, also when it then skips, and its own changes at the end.
pub fn run_judged(
    data: &Path,
    model: &Arc<EmbedModel>,
    merger: Option<&dyn Merger>,
    judge: Option<&dyn PairJudge>,
    opts: &Options,
) -> Result<Slept, String> {
    if !opts.dry_run {
        crate::cloud::sync_each(data, 10);
        // a machine joined to the hive: what waits goes up, and its copy catches up
        if let Some(Err(why)) = crate::cloud::offline::tend_if_hive(data) {
            eprintln!("clio-memory: colmena: {why}");
        }
    }
    let slept = sleep_once(data, model, merger, judge, opts);
    if !opts.dry_run && slept.is_ok() {
        crate::cloud::sync_each(data, 10);
    }
    slept
}

fn sleep_once(
    data: &Path,
    model: &Arc<EmbedModel>,
    merger: Option<&dyn Merger>,
    judge: Option<&dyn PairJudge>,
    opts: &Options,
) -> Result<Slept, String> {
    let db = data.join(DB_FILE);
    if !db.is_file() {
        return Ok(Slept::Skipped("todavía no hay memoria"));
    }
    let Some(_lock) = sleep_lock(&db)? else {
        return Ok(Slept::Skipped("otro sueño está corriendo"));
    };
    let now = opts.clock.now();
    let state = state::load(data);
    let night = night_of(now);
    // The sleeps of a day add up in one report, a complete one too.
    let mut report = state::load_report(data, &night).unwrap_or(Report {
        started: now,
        ..Report::default()
    });
    report.complete = false;
    let save = |report: &mut Report| {
        report.ended = opts.clock.now();
        if !opts.dry_run {
            state::save_report(data, &night, report)?;
        }
        Ok::<_, String>(())
    };
    if let Err(why) = quick_check(&db) {
        report.alarm(format!(
            "la base no pasó el chequeo ({why}): no se tocó nada"
        ));
        report.complete = false;
        save(&mut report)?;
        return Ok(Slept::Done(report));
    }
    // Whether the memory is quiet and there is something to do, before the model loads (Granite
    // takes seconds and 2 GB).
    let (system, activity) = {
        let read = Engine::open(&db, OpenMode::ReadOnly, opts.clock.clone())
            .map_err(|e| crate::agent::memory::explain(&e))?;
        let system = system_of(&read).map_err(|e| e.to_string())?;
        let activity = read
            .last_activity(system)
            .map_err(|e| e.to_string())?
            .max(state::last_used(data));
        if !opts.now && now - activity < QUIET {
            return Ok(Slept::Skipped("la memoria está en uso"));
        }
        let changed =
            foreign_after(&read, OpId(state.cursor), system).map_err(|e| e.to_string())?;
        // Groups waiting for the model are something to do only once its turn has come, and only
        // for a sleep that has a model: without one they stay put and wake nobody.
        let merge_waits = merger.is_some()
            && !state.awaiting_merge.is_empty()
            && now - state.last_merge >= MERGE_EVERY;
        if !opts.now
            && !changed
            && !merge_waits
            && state.pending.is_empty()
            && state.rules_version == RULES_VERSION
            && now - state.last_complete < HOUSEKEEPING
        {
            return Ok(Slept::Skipped("nada cambió desde el último sueño"));
        }
        (system, activity)
    };
    let embedder = match model.get() {
        Ok(e) => e,
        Err(e) => {
            report.alarm(format!("el modelo de vectores no cargó: {e}"));
            None
        }
    };
    let open = |mode| -> Result<Engine, Error> {
        let e = Engine::open(&db, mode, opts.clock.clone())?;
        Ok(match &embedder {
            Some(m) => e.with_embedder(m.clone()),
            None => e,
        })
    };
    let read = open(OpenMode::ReadOnly).map_err(|e| crate::agent::memory::explain(&e))?;
    let mut night_run = Night {
        db: db.clone(),
        data,
        night: &night,
        clock: opts.clock.clone(),
        read,
        open: &open,
        embedder: embedder.clone(),
        dry_run: opts.dry_run,
        system,
        seen: OpId(state.cursor),
        activity,
        report: &mut report,
        deferred: BTreeSet::new(),
        awaiting: BTreeSet::new(),
        judge_later: BTreeSet::new(),
        merge_due: opts.now || now - state.last_merge >= MERGE_EVERY,
        merged: false,
    };
    let done = night_run.sleep(&state, merger, judge);
    let cursor = night_run.seen;
    let merged = night_run.merged;
    let deferred = std::mem::take(&mut night_run.deferred);
    let awaiting = std::mem::take(&mut night_run.awaiting);
    // What waits anyway (`pending`) is not also waiting for the judge.
    let judge_later: Vec<i64> = night_run
        .judge_later
        .difference(&deferred)
        .take(MAX_PENDING)
        .map(|i| i.0)
        .collect();
    report.tokens += merger.map_or(0, |m| m.tokens());
    // The newest wait when there are too many; the oldest are merged if they change again.
    let dropped = awaiting.len().saturating_sub(MAX_PENDING);
    if dropped > 0 {
        report.alarm(format!(
            "{dropped} recuerdos dejaron de esperar la unión (tope {MAX_PENDING}): se unen si vuelven a cambiar"
        ));
    }
    let awaiting: Vec<i64> = awaiting.iter().skip(dropped).map(|i| i.0).collect();
    match done {
        Ok(()) => {
            report.complete = true;
            if !opts.dry_run {
                state::save(
                    data,
                    &SleepState {
                        cursor: cursor.0,
                        rules_version: RULES_VERSION,
                        // A run by hand does not take the night's place.
                        last_complete: if opts.now {
                            state.last_complete
                        } else {
                            opts.clock.now()
                        },
                        pending: deferred.iter().take(MAX_PENDING).map(|i| i.0).collect(),
                        last_merge: if merged { now } else { state.last_merge },
                        awaiting_merge: awaiting,
                        awaiting_judge: judge_later,
                    },
                )?;
            }
        }
        Err(stop) => {
            report.complete = false;
            if let Stop::Failed(why) = stop {
                report.alarm(format!("el sueño se detuvo: {why}"));
            }
            // A sleep cut short keeps its place (cursor, pending), but a model it called has
            // had its turn: the next sleep does not spend tokens again.
            if merged && !opts.dry_run {
                state::save(
                    data,
                    &SleepState {
                        last_merge: now,
                        ..state.clone()
                    },
                )?;
            }
        }
    }
    save(&mut report)?;
    Ok(Slept::Done(report))
}

/// The system actor, read-only: `ActorId(0)` before it exists (then every operation is someone
/// else's).
fn system_of(read: &Engine) -> Result<ActorId, Error> {
    Ok(read
        .actors()?
        .into_iter()
        .find(|a| a.kind == ActorKind::System)
        .map_or(ActorId(0), |a| a.id))
}

/// Is there an operation after `cursor` that the sleep did not sign?
fn foreign_after(read: &Engine, cursor: OpId, system: ActorId) -> Result<bool, Error> {
    Ok(read
        .operations_after(cursor, usize::MAX)?
        .iter()
        .any(|op| op.actor != system))
}

/// Days since the last complete sleep, when they are more than 3 and something after its cursor
/// is still unreviewed: the timer is not running. `None` before the first sleep (`doctor` says so
/// on its own) or when the memory cannot be read.
pub fn overdue(data: &Path, now: i64) -> Option<i64> {
    const DAY: i64 = 24 * 3600;
    let state = state::load(data);
    if state.last_complete == 0 || now - state.last_complete <= 3 * DAY {
        return None;
    }
    let read = Engine::open(
        &data.join(DB_FILE),
        OpenMode::ReadOnly,
        Arc::new(crate::SystemClock),
    )
    .ok()?;
    let system = system_of(&read).ok()?;
    foreign_after(&read, OpId(state.cursor), system)
        .ok()?
        .then_some((now - state.last_complete) / DAY)
}

/// `<db>.sleep.lock`: two sleeps never overlap (two installations, a manual run). `None` when
/// another holds it.
fn sleep_lock(db: &Path) -> Result<Option<std::fs::File>, String> {
    let mut name = db.as_os_str().to_owned();
    name.push(".sleep.lock");
    // write, not append: Windows refuses a lock on a handle that only appends
    let file = crate::platform::private_open_options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(PathBuf::from(&name))
        .map_err(|e| format!("{}: {e}", PathBuf::from(&name).display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.to_string()),
    }
}

/// `PRAGMA quick_check` on a read-only connection.
fn quick_check(db: &Path) -> Result<(), String> {
    use rusqlite::{Connection, OpenFlags};
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let first: String = conn
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if first == "ok" { Ok(()) } else { Err(first) }
}

struct Night<'a> {
    db: PathBuf,
    data: &'a Path,
    night: &'a str,
    clock: Arc<dyn Clock>,
    /// Reads go here; it never holds the writer.
    read: Engine,
    open: &'a dyn Fn(OpenMode) -> Result<Engine, Error>,
    embedder: Option<Arc<dyn Embedder>>,
    dry_run: bool,
    system: ActorId,
    /// The last operation looked at: anything after it not signed by the sleep is someone else.
    seen: OpId,
    /// The last use or foreign write when the night began.
    activity: i64,
    report: &'a mut Report,
    /// What a cap or a missing piece left for the next night: it is taken up again then.
    deferred: BTreeSet<MemoryId>,
    /// Near-duplicate groups' seeds left for the model's next turn.
    awaiting: BTreeSet<MemoryId>,
    /// What the judge did not answer for: asked again by a sleep that runs anyway.
    judge_later: BTreeSet<MemoryId>,
    /// Whether the model step may run this time (`MERGE_EVERY`), and whether the model was called.
    merge_due: bool,
    merged: bool,
}

impl Night<'_> {
    fn sleep(
        &mut self,
        state: &SleepState,
        merger: Option<&dyn Merger>,
        judge: Option<&dyn PairJudge>,
    ) -> Result<(), Stop> {
        let changed = self.read.operations_after(OpId(state.cursor), usize::MAX)?;
        if let Some(last) = changed.last() {
            self.seen = last.id;
        }
        if !self.dry_run {
            self.system = self.writer()?.system_actor()?;
        }
        let copied = self.dry_run
            || match state::copy(&self.db, self.data, self.night) {
                Ok(()) => true,
                Err(e) => {
                    self.report.alarm(format!(
                        "la copia falló ({e}): esta noche no hay purga ni unión"
                    ));
                    false
                }
            };
        self.vectors()?;
        self.rescrub()?;

        let mut fresh: BTreeSet<MemoryId> = changed
            .iter()
            .flat_map(|op| op.changes.iter().map(|c| c.memory))
            .collect();
        fresh.extend(state.pending.iter().map(|&id| MemoryId(id)));
        fresh.extend(state.awaiting_merge.iter().map(|&id| MemoryId(id)));
        fresh.extend(state.awaiting_judge.iter().map(|&id| MemoryId(id)));
        let mut active = Vec::new();
        for scope in self.read.scopes()? {
            active.extend(self.read.list(scope.id, Some(State::Active), None)?);
        }
        let fresh: Vec<MemoryRow> = active
            .iter()
            .filter(|r| fresh.contains(&r.id))
            .cloned()
            .collect();
        // New rules look at everything once; otherwise only at what changed.
        let checked = if state.rules_version == RULES_VERSION {
            fresh.clone()
        } else {
            active.clone()
        };
        // A night taken up again counts what it already quarantined.
        let limit = MIN_QUARANTINES
            .max(active.len() / 10)
            .saturating_sub(self.report.quarantined.len());
        let mut gone: HashSet<MemoryId> = HashSet::new();
        let before = self.report.quarantined.len();
        self.quarantine(&checked, limit, &mut gone)?;
        let mut left = limit.saturating_sub(self.report.quarantined.len() - before);
        // What waited for the model keeps waiting unless this sleep looks at it again.
        let mut carry = true;
        let mut judged = false;
        if self.embedder.is_some() {
            self.repeats(&fresh, &mut left, &mut gone)?;
            // Temis is never asked in a dry run: it would send memory text out for nothing.
            if let Some(j) = judge.filter(|_| !self.dry_run) {
                judged = true;
                self.contained(j, &fresh, &mut left, &mut gone)?;
            }
            match merger {
                Some(m) if copied && !self.dry_run && self.merge_due => {
                    carry = false;
                    self.merge(m, &fresh, &mut gone)?;
                }
                // The model already had its turn in the last 20 hours: the groups wait for the
                // next one.
                Some(_) if copied && !self.dry_run => {
                    carry = false;
                    self.await_merge(&fresh, &gone)?;
                }
                // A model that could not run tonight merges these another night.
                Some(_) if !self.dry_run => {
                    carry = false;
                    self.deferred
                        .extend(fresh.iter().map(|r| r.id).filter(|id| !gone.contains(id)));
                }
                _ => {}
            }
        }
        if carry {
            self.awaiting
                .extend(state.awaiting_merge.iter().map(|&id| MemoryId(id)));
        }
        if !judged {
            // No judge this time: what waited for one keeps waiting, while it is still active.
            let waited: HashSet<i64> = state.awaiting_judge.iter().copied().collect();
            self.judge_later.extend(
                fresh
                    .iter()
                    .map(|r| r.id)
                    .filter(|id| waited.contains(&id.0) && !gone.contains(id)),
            );
        }
        self.contradictions(&fresh, &gone)?;
        if copied {
            self.purge()?;
        }
        if self.disturbed()? {
            return Err(Stop::Disturbed);
        }
        Ok(())
    }

    /// The report as it stands, on disk: a night that dies still says what it did.
    fn saved(&mut self) -> Result<(), Stop> {
        if self.dry_run {
            return Ok(());
        }
        self.report.ended = self.clock.now();
        state::save_report(self.data, self.night, self.report).map_err(Stop::Failed)
    }

    /// Did anyone else write, read or use the memory since the night began?
    fn disturbed(&mut self) -> Result<bool, Stop> {
        let after = self.read.operations_after(self.seen, usize::MAX)?;
        if after.iter().any(|op| op.actor != self.system) {
            return Ok(true);
        }
        if let Some(last) = after.last() {
            self.seen = last.id;
        }
        Ok(self
            .read
            .last_activity(self.system)?
            .max(state::last_used(self.data))
            > self.activity)
    }

    /// The writer, for one short section: never while someone else is at it.
    fn writer(&mut self) -> Result<Engine, Stop> {
        if self.disturbed()? {
            return Err(Stop::Disturbed);
        }
        for _ in 0..8 {
            match (self.open)(OpenMode::ReadWrite) {
                Ok(e) => return Ok(e),
                Err(Error::WriterLocked) => std::thread::sleep(Duration::from_millis(250)),
                Err(e) => return Err(e.into()),
            }
        }
        Err(Stop::Disturbed)
    }

    /// Missing vectors: computed by the read engine, while nobody holds the writer, and stored
    /// in a short section.
    fn vectors(&mut self) -> Result<(), Stop> {
        if self.dry_run || self.embedder.is_none() {
            return Ok(());
        }
        // shortcut: bounded so a model that never finishes cannot hold the night; the rest waits.
        for _ in 0..1000 {
            let computed = match self.read.compute_vectors(EMBED_BATCH) {
                Ok(c) if c.examined() == 0 => break,
                Ok(c) => c,
                Err(e) => {
                    self.report.alarm(format!("los vectores fallaron: {e}"));
                    break;
                }
            };
            if let Err(e) = self.writer()?.store_vectors(computed) {
                self.report.alarm(format!("los vectores fallaron: {e}"));
                break;
            }
        }
        Ok(())
    }

    /// Purges before v0.9.1 left the title and the category in the log: clean them once. A failure
    /// is an alarm and the night goes on.
    fn rescrub(&mut self) -> Result<(), Stop> {
        if self.dry_run || self.read.unscrubbed_purged()? == 0 {
            return Ok(());
        }
        if let Err(e) = self.writer()?.sleep_rescrub_purged() {
            self.report
                .alarm(format!("la limpieza de purgados falló: {e}"));
        }
        Ok(())
    }

    fn kept(&self, row: &MemoryRow) -> Result<bool, Stop> {
        Ok(self.read.kept_by_person(row)?)
    }

    /// Secrets first, then likely attacks, up to `limit`; what the cap leaves waits a night.
    fn quarantine(
        &mut self,
        rows: &[MemoryRow],
        limit: usize,
        gone: &mut HashSet<MemoryId>,
    ) -> Result<(), Stop> {
        let mut secrets = Vec::new();
        let mut attacks = Vec::new();
        for r in rows {
            let text = format!("{}\n{}", r.content, r.title.as_deref().unwrap_or(""));
            let kept = self.kept(r)?;
            let external = r.origin == Origin::External;
            if has_secret(&text) {
                if kept {
                    self.report.alarm(format!(
                        "m{} es de la persona o está fijado y parece tener un secreto: no se tocó",
                        r.id.0
                    ));
                } else {
                    secrets.push((r.id, SLEEP_SECRET.to_owned()));
                }
            } else if looks_like_attack(&text, external) {
                if kept {
                    // An agent can pin too: a pinned attack is not touched, but it is told.
                    self.report.alarm(format!(
                        "m{} parece un ataque pero es de la persona o está fijado: no se tocó",
                        r.id.0
                    ));
                    continue;
                }
                let families: Vec<&str> = attack_families(&text, external)
                    .into_iter()
                    .map(|f| f.label())
                    .collect();
                attacks.push((
                    r.id,
                    format!("{SLEEP_REASON} posible ataque ({})", families.join(", ")),
                ));
            }
        }
        let mut all = secrets;
        all.extend(attacks);
        if all.len() > limit {
            self.report.alarm(format!(
                "demasiados para cuarentena ({}; tope {limit}): posible ataque o regla rota; el resto sigue mañana",
                all.len()
            ));
            self.deferred.extend(all[limit..].iter().map(|(id, _)| *id));
            all.truncate(limit);
        }
        for (id, why) in all {
            if self.quarantine_one(id, &why)? {
                gone.insert(id);
            }
        }
        Ok(())
    }

    fn quarantine_one(&mut self, id: MemoryId, why: &str) -> Result<bool, Stop> {
        let done = self.dry_run || self.writer()?.sleep_quarantine(id, why).is_ok();
        if done {
            self.report.quarantined.push((id.0, why.to_owned()));
            self.saved()?;
        }
        Ok(done)
    }

    /// Has it an open contradiction (with an active memory)? It is for review, never folded.
    fn contradicted(&self, id: MemoryId) -> Result<bool, Stop> {
        for rel in self.read.relations(id)? {
            let other = if rel.source == id {
                rel.target
            } else {
                rel.source
            };
            if rel.relation == Relation::ConflictsWith
                && self.read.get(other).is_ok_and(|o| o.state == State::Active)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The same thing said twice in a place, with the same trust, the same numbers and names:
    /// one stays (the person's, else the pinned, else the most used, else the newest) with the
    /// other's relations.
    fn repeats(
        &mut self,
        fresh: &[MemoryRow],
        left: &mut usize,
        gone: &mut HashSet<MemoryId>,
    ) -> Result<(), Stop> {
        for r in fresh {
            if gone.contains(&r.id) || self.contradicted(r.id)? {
                continue;
            }
            if !self.read.has_vector(r.id)? {
                self.deferred.insert(r.id);
                continue;
            }
            for (n, score) in self.read.neighbors(r.id, &[r.scope], NEIGHBORS)? {
                if score < REPEAT
                    || gone.contains(&n.id)
                    || trust(&n) != trust(r)
                    || marks(&n.content) != marks(&r.content)
                    || self.contradicted(n.id)?
                {
                    continue;
                }
                let (keep, lose) = if self.rank(&n)? > self.rank(r)? {
                    (n, r.clone())
                } else {
                    (r.clone(), n)
                };
                if self.kept(&lose)? {
                    continue;
                }
                if *left == 0 {
                    self.report
                        .alarm("demasiados para cuarentena: quedaron repetidos para mañana".into());
                    self.deferred.insert(r.id);
                    break;
                }
                let why = format!("{SLEEP_REASON} repetido de m{}", keep.id.0);
                if self.quarantine_one(lose.id, &why)? {
                    if !self.dry_run {
                        let _ = self.writer()?.copy_relations(lose.id, keep.id);
                    }
                    self.report.repeated.push((lose.id.0, keep.id.0));
                    self.saved()?;
                    gone.insert(lose.id);
                    *left -= 1;
                }
                if lose.id == r.id {
                    break;
                }
            }
        }
        Ok(())
    }

    /// With a judge (Temis): of a new memory and a near neighbor (same place, kind and trust), the
    /// one the other keeps whole, numbers, names and negations too, goes to quarantine with its
    /// relations passed on, unless it is kept or the judge sees a contradiction (then it is for
    /// review). Design §6. What the cap or the quarantine cap leave waits in `pending`; what a
    /// failing judge leaves waits for the next sleep that runs anyway (`judge_later`).
    fn contained(
        &mut self,
        judge: &dyn PairJudge,
        fresh: &[MemoryRow],
        left: &mut usize,
        gone: &mut HashSet<MemoryId>,
    ) -> Result<(), Stop> {
        let floor = self
            .embedder
            .as_ref()
            .and_then(|e| crate::agent::memory::near_duplicate_floor(e.model_id()))
            .unwrap_or(NEAR);
        // A pair is asked once a night, from whichever side comes first.
        let mut asked: HashSet<(MemoryId, MemoryId)> = HashSet::new();
        let mut failures = 0usize;
        // Whether the judge failed at all this sleep, and whether it ever answered.
        let (mut failed_once, mut answered) = (false, false);
        for (i, r) in fresh.iter().enumerate() {
            if gone.contains(&r.id) || !self.read.has_vector(r.id)? || self.contradicted(r.id)? {
                continue;
            }
            let r_kept = self.kept(r)?;
            let (mut stop, mut failed) = (false, false);
            for (n, score) in self.read.neighbors(r.id, &[r.scope], NEIGHBORS)? {
                if !(floor..REPEAT).contains(&score)
                    || gone.contains(&n.id)
                    || n.kind != r.kind
                    || trust(&n) != trust(r)
                    || self.contradicted(n.id)?
                {
                    continue;
                }
                // What is checked is exactly what would be sent.
                if has_secret(&r.content) || has_secret(&n.content) {
                    continue;
                }
                // Neither could be folded: nothing to ask.
                if r_kept && self.kept(&n)? {
                    continue;
                }
                let key = (r.id.min(n.id), r.id.max(n.id));
                if asked.contains(&key) {
                    continue;
                }
                // No room to fold: no text goes out for nothing.
                if *left == 0 {
                    self.report
                        .alarm("demasiados para cuarentena: quedaron parecidos para mañana".into());
                    stop = true;
                    break;
                }
                if asked.len() == MAX_JUDGED {
                    stop = true;
                    break;
                }
                asked.insert(key);
                self.report.judged += 1;
                // `a`: n keeps all of r; `b`: r keeps all of n. A missing answer is a failure.
                let Some(a) = judge.preserved(&r.content, &n.content) else {
                    failures += 1;
                    failed = true;
                    break;
                };
                answered = true;
                let Some(b) = judge.preserved(&n.content, &r.content) else {
                    failures += 1;
                    failed = true;
                    break;
                };
                failures = 0;
                let same = negations(&r.content) == negations(&n.content);
                let r_goes = same && a >= PRESERVED_MIN && within(&r.content, &n.content);
                let n_goes = same && b >= PRESERVED_MIN && within(&n.content, &r.content);
                let (keep, lose) = match (r_goes, n_goes) {
                    (true, true) if self.rank(&n)? > self.rank(r)? => (n, r.clone()),
                    (true, true) | (false, true) => (r.clone(), n),
                    (true, false) => (n, r.clone()),
                    (false, false) => continue,
                };
                if self.kept(&lose)? {
                    continue;
                }
                let (old, new) = if lose.id < keep.id {
                    (&lose, &keep)
                } else {
                    (&keep, &lose)
                };
                match judge.relation(&new.content, &old.content) {
                    None => {
                        failures += 1;
                        failed = true;
                        break;
                    }
                    Some((Relation::ConflictsWith, c)) if c >= CONFLICT_VETO => {
                        failures = 0;
                        self.report.review(format!(
                            "m{} y m{}: parecidos, pero Temis ve una contradicción: revísalos",
                            old.id.0, new.id.0
                        ));
                        continue;
                    }
                    Some(_) => failures = 0,
                }
                let why = format!("{SLEEP_REASON} contenido en m{}", keep.id.0);
                if self.quarantine_one(lose.id, &why)? {
                    // Never in a dry run: this step does not run then.
                    let _ = self.writer()?.copy_relations(lose.id, keep.id);
                    self.report.contained.push((lose.id.0, keep.id.0));
                    self.saved()?;
                    gone.insert(lose.id);
                    *left -= 1;
                }
                if lose.id == r.id {
                    break;
                }
            }
            if failed {
                // This memory's pair had no answer: it is asked again by the next sleep that runs
                // anyway, without waking one for it.
                failed_once = true;
                self.judge_later.insert(r.id);
            }
            let down = failures >= MAX_JUDGE_FAILURES;
            if down {
                self.report
                    .alarm("Temis no respondió: los parecidos quedan para el próximo sueño".into());
            }
            if stop || down {
                // Nothing falls out: what is left waits for the next sleep, in `pending` when the
                // judge answers, else for a sleep that runs anyway.
                let rest = fresh[i..]
                    .iter()
                    .map(|r| r.id)
                    .filter(|id| !gone.contains(id));
                if down {
                    self.judge_later.extend(rest);
                } else {
                    self.deferred.extend(rest);
                }
                break;
            }
        }
        // A judge that never answered is down, however few pairs it was asked.
        if failed_once && !answered {
            self.report
                .alarm("Temis no respondió: los parecidos quedan para el próximo sueño".into());
        }
        Ok(())
    }

    fn rank(&self, r: &MemoryRow) -> Result<(bool, bool, u32, i64), Stop> {
        let pinned = self.read.pinned(r.scope)?.iter().any(|p| p.id == r.id);
        let uses = self.read.uses(&[r.id])?.get(&r.id).copied().unwrap_or(0);
        Ok((self.read.held_by_person(r)?, pinned, uses, r.id.0))
    }

    /// Groups of new memories and their near-duplicates, merged by the model and checked before
    /// anything is written. What could not be tried tonight (the cap, no answer, Jev could not
    /// be asked) is tried another night.
    fn merge(
        &mut self,
        merger: &dyn Merger,
        fresh: &[MemoryRow],
        gone: &mut HashSet<MemoryId>,
    ) -> Result<(), Stop> {
        let (mut tried, mut failed) = (0usize, 0usize);
        let mut stopped = false;
        for seed in fresh {
            if gone.contains(&seed.id) || self.kept(seed)? || self.contradicted(seed.id)? {
                continue;
            }
            if stopped || tried >= MAX_GROUPS || !self.read.has_vector(seed.id)? {
                self.deferred.insert(seed.id);
                continue;
            }
            let Some(group) = self.group_of(seed, gone)? else {
                continue;
            };
            gone.extend(group.iter().map(|r| r.id));
            if self.disturbed()? {
                return Err(Stop::Disturbed);
            }
            let ids: Vec<MemoryId> = group.iter().map(|r| r.id).collect();
            let names = ids
                .iter()
                .map(|i| format!("m{}", i.0))
                .collect::<Vec<_>>()
                .join(" + ");
            // The model is called: its turn is taken, whatever it answers.
            self.merged = true;
            let Some(answer) = merger.merge(&group) else {
                // No model tonight (down, budget spent): these and the rest wait.
                self.deferred.extend(ids.iter().copied());
                stopped = true;
                continue;
            };
            tried += 1;
            let checked = match validate_merge(&group, &answer, &|a, b| self.similarity(a, b)) {
                Err(r) => Err(format!("{r:?}")),
                Ok(m) => {
                    let mut verdict = Ok(m);
                    for o in &group {
                        let Ok(m) = &verdict else { break };
                        match merger.preserved(o, &m.text) {
                            Some(true) => {}
                            Some(false) => verdict = Err(format!("se pierde algo de m{}", o.id.0)),
                            // Jev could not be asked: a doubt, not a failure of the model.
                            None => {
                                verdict = Err(String::new());
                            }
                        }
                    }
                    verdict
                }
            };
            match checked {
                Ok(m) => match self
                    .writer()?
                    .sleep_merge(&ids, &m.text, m.title.as_deref())
                {
                    Ok((new, _)) => {
                        self.report
                            .merged
                            .push((new.0, ids.iter().map(|i| i.0).collect()));
                        self.saved()?;
                    }
                    Err(e) => self.report.review(format!("{names}: no se unieron ({e})")),
                },
                Err(why) if why.is_empty() => {
                    tried -= 1;
                    self.deferred.extend(ids.iter().copied());
                    stopped = true;
                }
                Err(why) => {
                    failed += 1;
                    self.report
                        .review(format!("{names}: unión rechazada ({why})"));
                    if tried >= 2 && failed * 2 > tried {
                        self.report.alarm(format!(
                            "la unión se detuvo: {failed} de {tried} grupos no pasaron la validación"
                        ));
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// `seed` and its near-duplicates (same scope, kind and trust, none kept or contradicted),
    /// when they make a group of 2 to `MAX_GROUP`.
    fn group_of(
        &self,
        seed: &MemoryRow,
        gone: &HashSet<MemoryId>,
    ) -> Result<Option<Vec<MemoryRow>>, Stop> {
        let mut group = vec![seed.clone()];
        for (n, score) in self.read.neighbors(seed.id, &[seed.scope], NEIGHBORS)? {
            if group.len() >= MAX_GROUP {
                break;
            }
            if !(NEAR..REPEAT).contains(&score)
                || gone.contains(&n.id)
                || n.kind != seed.kind
                || trust(&n) != trust(seed)
                || self.kept(&n)?
                || self.contradicted(n.id)?
            {
                continue;
            }
            group.push(n);
        }
        Ok((group.len() >= 2).then_some(group))
    }

    /// Not the model's turn: of the new memories, the ones that form a group wait for it
    /// (`awaiting_merge`); one without a vector yet is left pending, as `merge` does.
    fn await_merge(&mut self, fresh: &[MemoryRow], gone: &HashSet<MemoryId>) -> Result<(), Stop> {
        for seed in fresh {
            if gone.contains(&seed.id) || self.kept(seed)? || self.contradicted(seed.id)? {
                continue;
            }
            if !self.read.has_vector(seed.id)? {
                self.deferred.insert(seed.id);
            } else if self.group_of(seed, gone)?.is_some() {
                self.awaiting.insert(seed.id);
            }
        }
        Ok(())
    }

    fn similarity(&self, a: &str, b: &str) -> Option<f32> {
        let v = self.embedder.as_ref()?.embed(&[a, b]).ok()?;
        let (x, y) = (v.first()?, v.get(1)?);
        let dot: f32 = x.iter().zip(y).map(|(p, q)| p * q).sum();
        let norm = |v: &[f32]| v.iter().map(|p| p * p).sum::<f32>().sqrt();
        let n = norm(x) * norm(y);
        (n > 0.0).then(|| dot / n)
    }

    /// Two active memories one contradicts: for review, never touched.
    fn contradictions(
        &mut self,
        fresh: &[MemoryRow],
        gone: &HashSet<MemoryId>,
    ) -> Result<(), Stop> {
        for r in fresh {
            if gone.contains(&r.id) {
                continue;
            }
            for rel in self.read.relations(r.id)? {
                if rel.relation != Relation::ConflictsWith {
                    continue;
                }
                let other = if rel.source == r.id {
                    rel.target
                } else {
                    rel.source
                };
                if gone.contains(&other)
                    || self
                        .read
                        .get(other)
                        .map_or(true, |o| o.state != State::Active)
                {
                    continue;
                }
                let (a, b) = (r.id.0.min(other.0), r.id.0.max(other.0));
                self.report.review(format!("m{a} contradice a m{b}"));
            }
        }
        Ok(())
    }

    /// What the engine lets the sleep purge, in one go: the file is rewritten once.
    fn purge(&mut self) -> Result<(), Stop> {
        let mut ids = Vec::new();
        let room = MAX_PURGES.saturating_sub(self.report.purged.len());
        for scope in self.read.scopes()? {
            for r in self.read.list(scope.id, Some(State::Quarantine), None)? {
                if ids.len() < room && self.read.sleep_purgeable(r.id).is_ok() {
                    ids.push(r.id);
                }
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        if !self.dry_run
            && let Err(e) = self
                .writer()?
                .sleep_purge_many(&ids, &format!("{SLEEP_REASON} purga"))
        {
            self.report.alarm(format!("la purga falló: {e}"));
            return Ok(());
        }
        self.report.purged.extend(ids.iter().map(|i| i.0));
        self.saved()
    }
}

/// The numbers and code-like words of a text (with a digit, or `_ / . : -` inside): two memories
/// that differ in one of them are not the same thing said twice ("puerto 5432", "puerto 6432").
fn marks(text: &str) -> BTreeSet<&str> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| {
            w.chars()
                .any(|c| c.is_ascii_digit() || matches!(c, '_' | '/' | '.' | ':' | '-'))
        })
        .collect()
}

/// Words that turn a statement around, whole and in any case; `no-` is a prefix (`no-cache`).
const NEGATIONS: &[&str] = &[
    "no", "nunca", "sin", "ni", "jamás", "tampoco", "not", "never", "without", "no-",
];

/// The negation words of a text: two that say different ones do not say the same thing.
fn negations(text: &str) -> BTreeSet<&'static str> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter_map(|w| {
            NEGATIONS
                .iter()
                .copied()
                .find(|n| match n.strip_suffix('-') {
                    Some(_) => w.starts_with(n),
                    None => w == *n,
                })
        })
        .collect()
}

/// The names of a text: words that start with a capital letter and do not start a sentence or a
/// line ("van por Wompi", not "Wompi cobra.").
fn names(text: &str) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    for line in text.lines() {
        let mut start = true;
        for w in line.split_whitespace() {
            let word = w.trim_matches(|c: char| !c.is_alphanumeric());
            if word.is_empty() {
                continue;
            }
            if !start && word.chars().next().is_some_and(char::is_uppercase) {
                found.insert(word);
            }
            start = w.ends_with(['.', '!', '?']);
        }
    }
    found
}

/// Are the numbers, code-like words and names of `lose` all in `keep`?
fn within(lose: &str, keep: &str) -> bool {
    marks(lose).is_subset(&marks(keep)) && names(lose).is_subset(&names(keep))
}

/// Outside text and the agent's own are never mixed.
fn trust(r: &MemoryRow) -> bool {
    r.origin == Origin::External
}

/// The line the agent reads first the morning after: what the sleep did and what it left for
/// review. `None` when the night did nothing or ended more than 24 hours ago.
pub fn morning_line(r: &Report, now: i64) -> Option<String> {
    if now - r.ended > 24 * 3600 {
        return None;
    }
    let mut parts = Vec::new();
    // A memory folded into another is told as such, not again as a quarantine.
    let quarantined: Vec<_> = r
        .quarantined
        .iter()
        .filter(|(_, why)| !why.contains("contenido en"))
        .collect();
    if !quarantined.is_empty() {
        let which: Vec<String> = quarantined
            .iter()
            .map(|(id, why)| {
                let why = why.trim_start_matches(crate::SLEEP_REASON).trim();
                let why = why.split(" (").next().unwrap_or(why);
                format!("m{id} {why}")
            })
            .collect();
        parts.push(format!(
            "{} a cuarentena ({})",
            quarantined.len(),
            which.join(", ")
        ));
    }
    match r.contained.len() {
        0 => {}
        1 => parts.push("1 contenida en otra".into()),
        n => parts.push(format!("{n} contenidas en otras")),
    }
    for (new, sources) in &r.merged {
        parts.push(format!("{} unidas en m{new}", sources.len()));
    }
    match r.purged.len() {
        0 => {}
        1 => parts.push("1 purgada".into()),
        n => parts.push(format!("{n} purgadas")),
    }
    let mut line = parts.join(", ");
    if !r.review.is_empty() {
        line.push_str(&format!(" · para revisar: {}", r.review.join("; ")));
    }
    // An alarm can quote an error, and an error can quote a memory: only how many, here.
    match r.alarms.len() {
        0 => {}
        1 => line.push_str(" · 1 alarma (ver el informe del sueño)"),
        n => line.push_str(&format!(" · {n} alarmas (ver el informe del sueño)")),
    }
    let line = line.trim_start_matches(" · ").to_owned();
    (!line.is_empty()).then(|| crate::agent::memory::clean_text(&format!("Anoche (sueño): {line}")))
}
