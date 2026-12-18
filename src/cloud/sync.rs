//! The upload pass: what the cloud lacks goes up, in order, from a read-only look at the memory.
//! It never fails the caller: the outcome is in `<data>/cloud-state.json`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::http::{Call, curl_call, curl_call_within};
use super::{Answer, Config, PROTOCOL, config_path, load};
use crate::agent::memory::DB_FILE;
use crate::normalize::content_hash;
use crate::temis::write_private;
use crate::{Engine, OpenMode, SystemClock};

/// At most this many log records in one `POST /v1/ops`...
pub const CHUNK_RECORDS: usize = 100;
/// ...and this many bytes of them, as they travel (each record's line as a JSON string); one
/// record bigger than this travels alone. The same bound cuts a small table into the pieces of
/// `PUT /v1/tables`. The Worker binds each piece as one parameter, which D1 wants under 2 MB (the
/// Worker keeps a request's statements bounded: see `cloud/worker.js`).
pub const CHUNK_BYTES: usize = 500 * 1024;

/// The small tables, by the `type` of their export lines; `usage` never travels.
const TABLES: [(&str, &str); 10] = [
    ("scope", "scopes"),
    ("actor", "actors"),
    ("block", "blocks"),
    ("block_memory", "block_memories"),
    ("feedback", "feedback"),
    ("pin", "pins"),
    ("review", "reviews"),
    ("relation", "relations"),
    // only to a Worker of version 3 or later (`SECTORS_SINCE`): an older one refuses them
    ("sector", "sectors"),
    ("sector_memory", "sector_memories"),
];

/// The first Worker version with the sector tables.
const SECTORS_SINCE: u32 = 3;

#[derive(Debug, PartialEq)]
pub enum Pass {
    /// No `cloud.json` with a yes.
    Off,
    /// Nothing new; the network was not touched.
    Nothing,
    Uploaded {
        ops: u64,
    },
    /// Another pass holds `cloud.lock`.
    Busy,
    /// No answer, or one that makes no sense; the next pass tries again.
    Offline(String),
    /// Another device writes to this cloud; no pass tries again until `cloud.json` or the protocol
    /// changes, or a step sees the cloud answer as this device's (`note_verified`).
    Displaced {
        writer: String,
    },
    /// Another protocol, a refused token, or a log that is not this one ("diverged"); stops the
    /// passes as `Displaced` does.
    Refused(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// When the cloud last answered a pass (seconds), whatever it said.
    pub last_ok: Option<i64>,
    pub last_error: Option<String>,
    /// The last operation the cloud has.
    pub uploaded_op: i64,
    /// What each small table was when it last went up: sha256 of its export lines.
    pub tables: BTreeMap<String, String>,
    pub displaced_by: Option<String>,
    pub worker_version: Option<u32>,
    /// sha256 of the protocol and the `cloud.json` a `Displaced` or `Refused` stopped the passes
    /// with.
    pub stopped_with: Option<String>,
}

/// `<data>/cloud-state.json`: what the passes saw (`setup cloud --remove` deletes it).
pub fn state_path(data: &Path) -> PathBuf {
    data.join("cloud-state.json")
}

/// `<data>/cloud-state.json`; the default when it is absent or unreadable.
pub fn state(data: &Path) -> State {
    std::fs::read_to_string(state_path(data))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// `<data>/cloud.lock`, waiting for a pass that holds it: for whoever changes the state or
/// `cloud.json` beside the passes.
pub fn lock(data: &Path) -> Result<std::fs::File, String> {
    crate::platform::lock(&data.join("cloud.lock")).map_err(|e| format!("cloud.lock: {e}"))
}

/// A step just saw the cloud answer as this device's (setup's own `GET /v1/state`, a take-over):
/// a `Displaced` or `Refused` noted before no longer stops the passes, and the Worker's `version`
/// is noted (a pass with nothing to upload never asks). Waits for a pass that runs, so that pass
/// cannot write its older answer over this.
pub fn note_verified(data: &Path, version: Option<u32>) -> Result<(), String> {
    let _lock = lock(data)?;
    let mut st = state(data);
    st.stopped_with = None;
    st.displaced_by = None;
    if version.is_some() {
        st.worker_version = version;
    }
    let value = serde_json::to_value(&st).map_err(|e| e.to_string())?;
    write_private(data, &state_path(data), &value)
}

/// Operations the cloud does not have yet; 0 when the cloud is off.
pub fn pending(data: &Path) -> u64 {
    if !matches!(load(data), Ok(Answer::Yes(_))) {
        return 0;
    }
    let last = open(data).and_then(|e| e.last_op()).unwrap_or(0);
    u64::try_from(last - state(data).uploaded_op).unwrap_or(0)
}

/// A pass with the real `curl`, all of it within `max_time` seconds (it stops `Offline` with what
/// already went up kept): for whoever waits on it.
pub fn sync_default(data: &Path, max_time: u32) -> Pass {
    sync(data, &*curl_call_within(PathBuf::from("curl"), max_time))
}

/// A pass with the real `curl`, `max_time` seconds for each call: for the daemon and the sleep,
/// where nobody waits on it.
pub(crate) fn sync_each(data: &Path, max_time: u32) -> Pass {
    sync(data, &*curl_call(PathBuf::from("curl"), max_time))
}

/// A pass with the real `curl` on a thread of its own, `delay` from now (`CLIO_MEMORY_CLOUD_DELAY_MS`
/// instead, when set). While one waits for its turn, another is not scheduled; once it starts,
/// the next write schedules a new one. One that finds another pass running (`Busy`) waits again,
/// up to [`BUSY_TRIES`] times, so a write made during that pass is not left behind however long
/// the pass is. The waiting thread holds nothing.
pub fn schedule(data: &Path, delay: Duration) {
    let delay = std::env::var("CLIO_MEMORY_CLOUD_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(delay, Duration::from_millis);
    schedule_pass(data.to_path_buf(), delay, BUSY_TRIES);
}

/// How many more times a scheduled pass that found another one running tries (a minute at the
/// daemon's 5 s): a long first upload is over by then, and a lock nobody lets go is not polled
/// for ever.
const BUSY_TRIES: u8 = 12;

fn schedule_pass(data: PathBuf, delay: Duration, tries: u8) {
    static WAITING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let waiting = || WAITING.lock().unwrap_or_else(PoisonError::into_inner);
    if !waiting().insert(data.clone()) {
        return;
    }
    let key = data.clone();
    let spawned = std::thread::Builder::new().spawn(move || {
        std::thread::sleep(delay);
        waiting().remove(&data);
        if sync_each(&data, 10) == Pass::Busy && tries > 0 {
            schedule_pass(data, delay, tries - 1);
        }
    });
    // no thread: the next write tries again
    if spawned.is_err() {
        waiting().remove(&key);
    }
}

/// One upload pass. Never panics and never returns an error: the outcome is in the state.
pub fn sync(data: &Path, call: &Call) -> Pass {
    let (cfg, config) = match config_and_key(data) {
        Ok((Answer::Yes(cfg), key)) => (cfg, key),
        Ok(_) => return Pass::Off,
        Err(e) => return Pass::Refused(e),
    };
    // The hive is the memory: the calls write to it, and the local file has nothing to upload.
    if cfg.hive {
        return Pass::Nothing;
    }
    let seen = state(data);
    if seen.stopped_with.is_some() && seen.stopped_with == config {
        return match seen.displaced_by {
            Some(writer) => Pass::Displaced { writer },
            None => Pass::Refused(seen.last_error.unwrap_or_default()),
        };
    }
    let _lock = match crate::platform::try_lock(&data.join("cloud.lock")) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Pass::Busy,
        Err(e) => return Pass::Offline(format!("cloud.lock: {e}")),
    };
    // `setup cloud --remove` or a new cloud may have changed `cloud.json` since it was read (they
    // take the lock): this pass then neither calls nor writes the state of the cloud it read
    match key_of(data) {
        None => return Pass::Off,
        now if now != config => return Pass::Busy,
        _ => {}
    }
    // read again under the lock: a pass that just ended may have moved it
    let mut st = state(data);
    let pass = upload(data, &cfg, call, &mut st).unwrap_or_else(|p| p);
    let now = crate::Clock::now(&SystemClock);
    match &pass {
        Pass::Off | Pass::Nothing | Pass::Busy => return pass,
        Pass::Uploaded { .. } => {
            st.last_ok = Some(now);
            st.last_error = None;
            st.displaced_by = None;
            st.stopped_with = None;
        }
        Pass::Offline(why) => {
            st.last_error = Some(why.clone());
            st.displaced_by = None;
            st.stopped_with = None;
        }
        // every Displaced and Refused that gets here is the cloud's answer
        Pass::Displaced { writer } => {
            st.last_ok = Some(now);
            st.last_error = Some(format!("ahora escribe {writer}"));
            st.displaced_by = Some(writer.clone());
            st.stopped_with = config;
        }
        Pass::Refused(why) => {
            st.last_ok = Some(now);
            st.last_error = Some(why.clone());
            st.displaced_by = None;
            st.stopped_with = config;
        }
    }
    // a state that cannot be written costs only a repeated check next time
    let _ = serde_json::to_value(&st).map(|v| write_private(data, &state_path(data), &v));
    pass
}

/// What a stop is noted with: sha256 of the protocol and `cloud.json` (a binary updated since asks
/// again); `None` without the file.
fn key_of(data: &Path) -> Option<String> {
    std::fs::read(config_path(data))
        .ok()
        .map(|b| key(&String::from_utf8_lossy(&b)))
}

fn key(config: &str) -> String {
    content_hash(&format!("{PROTOCOL}:{config}"))
}

/// The config a pass uploads with and its stop key, from one read of `cloud.json`: a `save` between
/// two reads would have a pass call the old cloud and write its state over the new one's.
fn config_and_key(data: &Path) -> Result<(Answer, Option<String>), String> {
    let (answer, text) = super::load_text(data)?;
    Ok((answer, text.as_deref().map(key)))
}

fn open(data: &Path) -> crate::Result<Engine> {
    Engine::open(
        &data.join(DB_FILE),
        OpenMode::ReadOnly,
        Arc::new(SystemClock),
    )
}

/// A record as it travels (its export line, which the cloud keeps and gives back as it is), and
/// parsed.
type Line = (String, Value);

/// What an export says, split: the log records, and each small table's lines.
struct Export {
    log: Vec<Line>,
    tables: BTreeMap<&'static str, Vec<Line>>,
}

impl Export {
    /// `sectors`: whether the Worker keeps them (`SECTORS_SINCE`).
    fn read(
        engine: &Engine,
        after_op: i64,
        after_decision: i64,
        sectors: bool,
    ) -> Result<Self, Pass> {
        let mut out = Vec::new();
        engine
            .export_since(after_op, after_decision, &mut out)
            .map_err(local)?;
        let mut export = Export {
            log: Vec::new(),
            tables: TABLES
                .iter()
                .filter(|(kind, _)| sectors || !kind.starts_with("sector"))
                .map(|&(_, name)| (name, Vec::new()))
                .collect(),
        };
        for line in String::from_utf8_lossy(&out).lines() {
            let record: Value = serde_json::from_str(line).map_err(local)?;
            let kind = record["type"].as_str().unwrap_or("");
            if kind == "operation" || kind == "decision" {
                export.log.push((line.to_owned(), record));
            } else if let Some(rows) = TABLES
                .iter()
                .find(|(t, _)| *t == kind)
                .and_then(|(_, name)| export.tables.get_mut(name))
            {
                rows.push((line.to_owned(), record));
            }
        }
        Ok(export)
    }

    fn hashes(&self) -> BTreeMap<String, String> {
        self.tables
            .iter()
            .map(|(name, rows)| {
                let lines: Vec<&str> = rows.iter().map(|(l, _)| l.as_str()).collect();
                (name.to_string(), content_hash(&lines.join("\n")))
            })
            .collect()
    }
}

fn keeps_sectors(st: &State) -> bool {
    st.worker_version.is_some_and(|v| v >= SECTORS_SINCE)
}

/// A local failure to read the memory: tried again next time, like no network.
fn local(e: impl std::fmt::Display) -> Pass {
    Pass::Offline(format!("memoria local: {e}"))
}

fn upload(data: &Path, cfg: &Config, call: &Call, st: &mut State) -> Result<Pass, Pass> {
    let engine = open(data).map_err(local)?;
    let local_last = engine.last_op().map_err(local)?;
    if local_last == st.uploaded_op
        && Export::read(&engine, i64::MAX, i64::MAX, keeps_sectors(st))?.hashes() == st.tables
    {
        return Ok(Pass::Nothing);
    }

    let cloud = ask(cfg, call, "GET", "/v1/state", None)?;
    let int = |k: &str| {
        cloud[k]
            .as_i64()
            .ok_or_else(|| odd(cfg, &cloud.to_string()))
    };
    if int("protocol")? != i64::from(PROTOCOL) {
        return Err(Pass::Refused("protocol".into()));
    }
    st.worker_version = cloud["worker_version"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok());
    if let Some(writer) = cloud["writer"].as_str().filter(|w| *w != cfg.device) {
        return Err(Pass::Displaced {
            writer: writer.into(),
        });
    }
    let (cloud_op, cloud_decision) = (int("last_op")?, int("last_decision")?);
    // A cloud ahead of this log, or with operations and no hash, is not this log: only a broken
    // or hostile Worker says so, and believing it would stop every upload in silence.
    if !(0..=local_last).contains(&cloud_op) || (cloud_op > 0 && cloud["last_op_hash"].is_null()) {
        return Err(Pass::Refused("diverged".into()));
    }
    let mark = |id: i64| match id {
        0 => Ok(None),
        id => engine.op_mark(id).map_err(local),
    };
    // Where the cloud is, if its last operation is ours (a lost state file, an earlier pass).
    if mark(cloud_op)?.as_deref() != cloud["last_op_hash"].as_str() {
        return Err(Pass::Refused("diverged".into()));
    }
    // A cloud behind us (D1 rebuilt) or with other tables than we sent: send them all again.
    let cloud_tables = serde_json::from_value::<BTreeMap<String, String>>(cloud["tables"].clone());
    if cloud_op < st.uploaded_op || cloud_tables.ok().as_ref() != Some(&st.tables) {
        st.tables.clear();
    }
    st.uploaded_op = cloud_op;

    let export = Export::read(&engine, cloud_op, cloud_decision, keeps_sectors(st))?;
    let hashes = export.hashes();
    let changed: Vec<&String> = hashes
        .iter()
        .filter(|(name, hash)| st.tables.get(*name) != Some(hash))
        .map(|(name, _)| name)
        .collect();
    // each changed table in pieces; the last one replaces it in the cloud
    for name in changed {
        let rows: Vec<&str> = export.tables[name.as_str()]
            .iter()
            .map(|(l, _)| l.as_str())
            .collect();
        let pieces = pieces(&rows);
        for (piece, rows) in pieces.iter().enumerate() {
            let body = json!({
                "device": cfg.device,
                "table": name,
                "rows": rows,
                "piece": piece,
                "last": piece + 1 == pieces.len(),
                "hash": hashes[name],
            });
            ask(cfg, call, "PUT", "/v1/tables", Some(&body.to_string()))?;
        }
        st.tables.insert(name.clone(), hashes[name].clone());
    }

    let mut ops = 0;
    for chunk in chunks(export.log) {
        let ids: Vec<i64> = chunk
            .iter()
            .filter(|(_, r)| r["type"] == "operation")
            .filter_map(|(_, r)| r["id"].as_i64())
            .collect();
        let last = ids.last().copied().unwrap_or(st.uploaded_op);
        // decisions with no operation anywhere: nothing in the log to hang them on
        let Some(last_hash) = mark(last)? else {
            continue;
        };
        let body = json!({
            "device": cfg.device,
            "prev_hash": mark(st.uploaded_op)?,
            "last_hash": last_hash,
            "records": chunk.iter().map(|(l, _)| l).collect::<Vec<_>>(),
        });
        ask(cfg, call, "POST", "/v1/ops", Some(&body.to_string()))?;
        st.uploaded_op = last;
        ops += ids.len() as u64;
    }
    Ok(Pass::Uploaded { ops })
}

/// The bytes a line takes in a request: as a JSON string.
fn travels(line: &str) -> usize {
    Value::from(line).to_string().len()
}

/// A small table's lines in pieces of at most `CHUNK_BYTES` as they travel (one bigger line goes
/// alone); an empty table is one empty piece.
fn pieces<'a>(rows: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut out = vec![Vec::new()];
    let mut bytes = 0;
    for row in rows {
        let size = travels(row);
        if bytes + size > CHUNK_BYTES && out.last().is_some_and(|p| !p.is_empty()) {
            out.push(Vec::new());
            bytes = 0;
        }
        bytes += size;
        if let Some(piece) = out.last_mut() {
            piece.push(*row);
        }
    }
    out
}

/// The log in pieces of at most `CHUNK_RECORDS` records and `CHUNK_BYTES`, each operation with
/// the decisions that name it; in each piece the operations by id, then the decisions by id.
fn chunks(log: Vec<Line>) -> Vec<Vec<Line>> {
    let (ops, decisions): (Vec<Line>, Vec<Line>) =
        log.into_iter().partition(|(_, r)| r["type"] == "operation");
    let mut units: Vec<Vec<Line>> = ops.into_iter().map(|o| vec![o]).collect();
    let index: HashMap<i64, usize> = units
        .iter()
        .enumerate()
        .filter_map(|(i, u)| Some((u[0].1["id"].as_i64()?, i)))
        .collect();
    // A decision with no operation of its own here goes where the one before it went.
    let mut at = 0;
    for d in decisions {
        if let Some(&i) = d.1["op"].as_i64().and_then(|op| index.get(&op)) {
            at = i;
        }
        if units.is_empty() {
            units.push(Vec::new());
        }
        units[at].push(d);
    }
    let mut chunks = Vec::new();
    let (mut current, mut bytes): (Vec<Line>, usize) = (Vec::new(), 0);
    for unit in units {
        let size: usize = unit.iter().map(|(l, _)| travels(l)).sum();
        if !current.is_empty()
            && (current.len() + unit.len() > CHUNK_RECORDS || bytes + size > CHUNK_BYTES)
        {
            chunks.push(std::mem::take(&mut current));
            bytes = 0;
        }
        current.extend(unit);
        bytes += size;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    for chunk in &mut chunks {
        chunk.sort_by_key(|(_, r)| (r["type"] != "operation", r["id"].as_i64()));
    }
    chunks
}

/// One call; the parsed JSON object of a 200, or what the pass does about anything else.
fn ask(
    cfg: &Config,
    call: &Call,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<Value, Pass> {
    let (status, text) =
        call(cfg, method, path, body).map_err(|e| Pass::Offline(short(cfg, &e)))?;
    let parsed: Option<Value> = serde_json::from_str(&text).ok().filter(Value::is_object);
    let said = |k: &str| {
        parsed
            .as_ref()
            .and_then(|v| v[k].as_str().map(str::to_owned))
    };
    match (status, said("error").as_deref()) {
        (200, None) if parsed.is_some() => Ok(parsed.unwrap_or_default()),
        (409, Some("writer")) => Err(Pass::Displaced {
            writer: said("writer").unwrap_or_default(),
        }),
        (409, Some("diverged")) => Err(Pass::Refused("diverged".into())),
        (426, _) => Err(Pass::Refused("protocol".into())),
        (401, _) => Err(Pass::Refused("unauthorized".into())),
        (200, _) => Err(odd(cfg, &text)),
        _ => Err(Pass::Offline(short(
            cfg,
            &format!("{method} {path}: {status} {text}"),
        ))),
    }
}

fn odd(cfg: &Config, text: &str) -> Pass {
    Pass::Offline(short(cfg, &format!("respuesta que no se entiende: {text}")))
}

/// One line of at most 200 characters, without the token.
fn short(cfg: &Config, s: &str) -> String {
    let line = s.replace(&cfg.token, "…").replace(['\n', '\r'], " ");
    line.chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(url: &str) -> Config {
        Config {
            url: url.into(),
            token: "ab".repeat(32),
            device: "ark".into(),
            account: None,
            hive: false,
        }
    }

    #[test]
    fn the_config_and_its_key_come_from_one_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        super::super::save(dir, &cfg("https://uno.example")).unwrap();
        let (answer, key) = config_and_key(dir).unwrap();
        let Answer::Yes(read) = answer else {
            panic!("{answer:?}")
        };
        assert_eq!(read.url, "https://uno.example");
        assert_eq!(
            key,
            key_of(dir),
            "the key is that of the bytes the config came from"
        );
        // another cloud saved since: the key read then no longer matches, so the pass stops
        super::super::save(dir, &cfg("https://dos.example")).unwrap();
        assert_ne!(key, key_of(dir));
    }
}
