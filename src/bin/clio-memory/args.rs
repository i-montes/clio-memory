//! Hand-written argument parsing: the grammar is small and fixed, and this crate takes no
//! dependency just for it.

use std::path::PathBuf;

use clio_memory::setup::agents::AgentId;
use clio_memory::setup::model_choice::ModelChoice;
use clio_memory::setup::modes::Mode;
use clio_memory::{JobState, MemoryId, MemoryType, OpId, Origin, Signal, State};

pub const USAGE: &str = "\
usage: clio-memory [--db PATH] [--actor NAME] [--model DIR] [--json] <command> [args]

agents:
  mcp                         serve the memory tools to an agent (MCP over stdin and stdout); the
                              file is <folder>/memory.db, the project is the current folder's;
                              the daemon serves its calls (CLIO_MEMORY_NO_DAEMON=1: this process)
  daemon [--status|--stop]    the one process that serves the tools of every agent on a folder;
                              the first call starts it and it leaves after 10 idle minutes
                              (CLIO_MEMORY_DAEMON_IDLE seconds), so nobody runs it by hand;
                              alone it serves in the foreground, --status says whether it runs,
                              --stop stops it
  setup [--yes] [--agents LIST|all] [--model granite|potion|none]
        [--mode skill|mcp|auto] [--instructions|--no-instructions] [--replace]
        [--from-installer]
                              connect clio-memory to the agents on this machine and install the
                              vector model and the sleep; in a terminal it asks, and with
                              --yes or without a terminal it uses the flags and, where missing:
                              every agent found, granite where it runs (else potion; nothing is
                              downloaded when one as good is installed), the instructions line;
                              run again, it keeps what is there: the agents connected, the model
                              installed (none downloaded) and the lines as they are. Without
                              questions, flags only add: nothing is disconnected or deleted
                              (that is `uninstall`). LIST: claude-code,opencode,codex,gemini,
                              antigravity.
                              --mode: how each agent is connected: by skill (no server; the
                              agent runs `clio-memory m ...`) or by the MCP server; auto (the
                              default) keeps the way noted in <data>/agents.json, else skill in
                              Claude Code and OpenCode and MCP in the others
                              --from-installer: run by install.sh (says where the binary is and,
                              if its folder is not on the PATH, the line that adds it)
  setup claude-code [--replace] [--claude-md|--no-claude-md]
                              make clio-memory Claude Code's primary memory: connect it by
                              skill (or by this MCP server, user scope, when setup noted that)
                              and install the skill clio-memory; asks before
                              replacing anything of the same name and before adding a line to
                              ~/.claude/CLAUDE.md (the flags answer for it)
  setup sleep [--remove]      install (or remove) the sleep: a user timer that runs
                              `clio-memory sleep` every half hour
                              (setup claude-code installs it too)
  setup temis --url URL [--model NAME] [--allow-http]
              | --check | --remove
                              keep the URL and the token of Temis, which the sleep asks about
                              pairs of memories (a person only); the token is read from standard
                              input (never an argument), only https is accepted (http only to
                              this machine, or anywhere with --allow-http), and nothing is kept
                              before Temis answered with it
  setup --pending             the setup's questions never answered, one id per line (today
                              memory.cloud); asks and writes nothing
  setup --ask [--protocol jsonl]
                              asks them, once each and only in a terminal (a person only), as
                              `clio update` does; --protocol jsonl asks them as JSON lines on
                              standard output, answered on standard input (for Clio; see
                              docs/protocolo-setup.md)
  setup cloud [--check | --remove | --url URL --token-stdin [--allow-http]
              | --restore [--allow-http] | --ask]
                              keep the memory also in a Cloudflare Worker with a D1 database in
                              your own account (a person only): it finds Wrangler (or npx), opens
                              your session, creates the database and the Worker, keeps the URL
                              and a new token in <data>/cloud.json and uploads everything; run
                              again, it resumes where it stopped (and deploys an older Worker
                              again). --url with the token on standard input joins a Worker that
                              is already deployed, with no Wrangler (--allow-http only for tests);
                              --check asks the Worker how it is; --remove disconnects this device
                              and shows (never runs) the wrangler orders that delete the Worker
                              and the database; --restore brings the cloud's memory to an empty
                              one here, with the link code (`cloud link` on the other device) on
                              standard input, and asks whether this device becomes the one that
                              writes; --ask only asks what setup asks about the cloud (once, and
                              only in a terminal), as `clio update` does
  cloud link [--force]        the link code (URL and token in one string) for another device,
                              only to a terminal unless --force (a person only)
  cloud status                connected or not, the URL, this device, the last upload, what is
                              pending and the last error (a person only)
  cloud sync                  upload now what the cloud lacks (at most 30 s)
  cloud pending [drop ID]     on a device joined to the hive: what was written without a
                              connection and goes up when it is back; drop ID (p3) discards one
                              (a person only)
  uninstall [--agents LIST] [--models] [--data] [--yes]
                              take clio-memory out of the agents: the MCP server, the skill (only
                              ours) and the instructions line; with no --agents, out of all of
                              them, with the sleep and, last, this binary when it is in
                              ~/.local/bin (or $CLIO_MEMORY_BIN_DIR). LIST: claude-code,opencode,
                              codex,gemini,antigravity. --models deletes ~/.cache/clio-models
                              (Clio's models too: they can be downloaded again);
                              --data deletes the memory: memory.db (with its -wal, -shm and lock
                              files), the sleep's folder beside it and temis.json, and nothing
                              else of that folder; it asks first in a terminal, and without one needs --yes
  sleep [--now] [--dry-run] [--report]
                              one sleep: check and copy the file, quarantine secrets and likely
                              attacks, fold repeats, purge what was discarded long ago; only when
                              nobody used the memory for 30 minutes and something changed since
                              the last sleep (or a day went by) (--now skips the waits, --dry-run
                              looks and changes nothing, --report prints the last report)
  update                      install the latest release with the installer of the first install
                              (binary sha256-checked) and run `setup --yes` again: what is
                              connected stays, the skill is brought up to date
  setup model [potion]        download the vector model (pinned, sha256-checked): Granite
                              Embedding 311M, quantized, on the CPU (with ONNX Runtime) to
                              ~/.cache/clio-models/granite-embedding-311m-multilingual-r2, and
                              with it Temis 0.2.0, the sleep's judge (176 MB), or with potion the
                              static fallback, potion-multilingual-128M

memory (what an agent runs; see the skill):
  m [--agent NAME] <verb>     one memory tool call, through the daemon (else this process), as
                              NAME or the agent that runs it; the answer on stdout, exit 1 when
                              the tool refuses; ID is 12 or m12; TEXT is the words left, or - to
                              read it from stdin
  m context [--hook]          what to know when starting or resuming (--hook: for a session-start
                              hook, silent when there is no memory to read)
  m search TEXT [--limit N] [--channel C]
                              memories about TEXT (only channel C's with --channel)
  m get ID                    one memory
  m timeline ID [--before N] [--after N]
                              the memories saved around one
  m save [--kind semantic|procedural] [--title T] [--category C] [--project-only] TEXT
                              save a memory (default kind semantic)
  m update ID [--title T] [--category C] TEXT
                              correct a memory
  m consolidate IDS [--title T] [--category C] TEXT
                              merge memories (IDS like 12,15) into one
  m summary --goal G --accomplished A [--instructions I] [--discoveries D]
            [--next-steps N] [--files F]
                              save the session's summary
  m forget ID                 send a memory to quarantine
  m pin ID                    put a memory first in this project's context
  m revert CHANGE             undo a change you made (the number a save gave)
  m project                   the project of the current folder

inspect (open the file read-only; never write):
  scopes                      list scopes
  stats                       sizes, counts by state, queue
  doctor                      health checks (before the first memory, a line that there is
                              none yet), then one line per agent found (ok, FAIL, or -- for
                              not connected or unreadable without our skill); exit 1 if one
                              fails
  list SCOPE [--state S]      memories (S: active|quarantine|archived|replaced)
  get ID                      one memory (ID is 12 or m12)
  history ID                  every operation that touched a memory
  review SCOPE                quarantined memories waiting for a person
  jobs [--state S]            background jobs (S: pending|running|done|failed)
  recall SCOPE TEXT...        what the memory would bring up for TEXT
  context SCOPE TEXT...       the prompt context for TEXT (fixed blocks + recall)

change (open the file read-write; fail if another program holds its write lock):
  (promote, archive, revert, purge, feedback, import, remember without --actor, import-memories
   --origin user and uninstall --data refuse to run from an agent unless CLIO_MEMORY_AS_PERSON=1)
  remember SCOPE TEXT... [--kind K] [--topic T] [--source S]
                              propose one memory through the normal rules (K: working|episodic|
                              semantic|procedural, default semantic); with --actor NAME it is
                              an agent's memory, without it a person's
  promote ID                  accept a quarantined memory
  archive ID                  take a memory out of circulation (nothing is deleted)
  revert OP                   undo one operation (see `history`)
  purge ID [--reason TEXT] [--yes]
                              erase a memory's content for good, from every operation too, and
                              leave a tombstone; asks first in a terminal (--yes skips it, for
                              tests); a person only, and nothing can undo it
  feedback ID useful|wrong    say whether a memory helped; three `wrong` send it to review
  retry-job ID                put a failed job back in the queue
  run-jobs [--heavy]          run queued jobs now (--heavy also runs backup and vacuum)
  backup PATH                 hot copy of the file to a new PATH (mode 0600)
  import PATH                 restore an export into a new, empty file (--db)
  import-memories SCOPE PATH [--origin user|agent|external]
                              load loose memories, one JSON object per line, through the
                              normal rules (default origin external: they wait in quarantine)

export (reads only):
  export PATH                 write the whole memory as JSON Lines to a new PATH (mode 0600)

options:
  --db PATH     the memory file (default: $CLIO_MEMORY_DATA/memory.db, else
                ~/.local/share/clio/memory.db, the one Clio shares)
  --actor NAME  act as this person instead of cli:$USER (write commands)
  --model DIR   local vector model for recall and context: Granite (ONNX) or model2vec
  --json        machine-readable output where supported
  -h, --help    this text
  -V, --version print the version and exit";

#[derive(Debug)]
pub struct UsageError(pub String);

#[derive(Debug)]
pub enum Command {
    /// The MCP server for an agent.
    Mcp,
    /// `m <verb>`: one memory tool call, as an agent (`--agent`, else the one that runs it).
    Agent {
        agent: Option<String>,
        tool: &'static str,
        args: serde_json::Value,
        /// `m context --hook`: run by an agent's session-start hook, so a memory that cannot be
        /// read (none yet) says nothing and fails nothing.
        hook: bool,
    },
    /// `daemon`: serve in the foreground, or say whether one runs (`status`), or stop it.
    Daemon {
        status: bool,
        stop: bool,
    },
    /// `setup` with no subcommand: the agents (`all`: every one found), the model and the
    /// instructions line, each `None` when not given (asked, or the default without a terminal).
    Setup {
        yes: bool,
        from_installer: bool,
        agents: Option<Vec<AgentId>>,
        all: bool,
        model: Option<ModelChoice>,
        instructions: Option<bool>,
        replace: bool,
        /// `--mode skill|mcp`; `auto` (or none) is `None`.
        mode: Option<Mode>,
    },
    /// `setup claude-code`: replace what has the same name; the CLAUDE.md line (None: ask).
    SetupClaudeCode {
        replace: bool,
        claude_md: Option<bool>,
    },
    /// `setup model` (Granite) or `setup model potion` (the static model).
    SetupModel {
        potion: bool,
    },
    SetupSleep {
        remove: bool,
    },
    /// `setup temis`: keep (`url`), check or remove the URL and the token of Temis.
    SetupTemis {
        url: Option<String>,
        model: Option<String>,
        allow_http: bool,
        remove: bool,
        check: bool,
    },
    /// `setup cloud`: connect (with Wrangler, or to `url` with the token on stdin), check, remove,
    /// or restore an empty memory from the cloud (the link code on stdin).
    SetupCloud {
        url: Option<String>,
        allow_http: bool,
        check: bool,
        remove: bool,
        restore: bool,
        /// `--ask`: only the question `setup` asks (for `clio update`), in a terminal and once.
        ask: bool,
    },
    /// `setup --pending`: the ids of the setup's questions never answered, one per line.
    SetupPending,
    /// `setup --ask`: every pending question, asked once and only in a terminal (a person only);
    /// with `--protocol jsonl` (`jsonl`), as JSON lines on stdout answered on stdin, for Clio.
    SetupAsk {
        jsonl: bool,
    },
    /// `cloud link`: the link code, to a terminal unless `force`.
    CloudLink {
        force: bool,
    },
    CloudStatus,
    CloudSync,
    /// `cloud pending [drop ID]`: the writes made without a connection to the hive, or one dropped.
    CloudPending {
        drop: Option<String>,
    },
    /// `update`: the installer again, then `setup --yes`.
    Update,
    /// `uninstall`: from `agents` (None: everything), and the models and the data on request.
    Uninstall {
        agents: Option<Vec<AgentId>>,
        models: bool,
        data: bool,
        yes: bool,
    },
    Sleep {
        now: bool,
        dry_run: bool,
        report: bool,
    },
    Scopes,
    Stats,
    Doctor,
    List {
        scope: String,
        state: Option<State>,
    },
    Get {
        id: MemoryId,
    },
    History {
        id: MemoryId,
    },
    Review {
        scope: String,
    },
    Jobs {
        state: Option<JobState>,
    },
    Recall {
        scope: String,
        text: String,
    },
    Context {
        scope: String,
        text: String,
    },
    Export {
        path: PathBuf,
    },
    Remember {
        scope: String,
        text: String,
        kind: MemoryType,
        topic: Option<String>,
        source: Option<String>,
    },
    Promote {
        id: MemoryId,
    },
    Archive {
        id: MemoryId,
    },
    Revert {
        op: OpId,
    },
    Purge {
        id: MemoryId,
        reason: String,
        yes: bool,
    },
    Feedback {
        id: MemoryId,
        signal: Signal,
    },
    RetryJob {
        id: i64,
    },
    RunJobs {
        heavy: bool,
    },
    Backup {
        path: PathBuf,
    },
    Import {
        path: PathBuf,
    },
    ImportMemories {
        scope: String,
        path: PathBuf,
        origin: Option<Origin>,
    },
}

impl Command {
    /// Whether the command needs the file open read-write (and so the writer lock).
    pub fn writes(&self) -> bool {
        !matches!(
            self,
            Self::Scopes
                | Self::Stats
                | Self::Doctor
                | Self::List { .. }
                | Self::Get { .. }
                | Self::History { .. }
                | Self::Review { .. }
                | Self::Jobs { .. }
                | Self::Recall { .. }
                | Self::Context { .. }
                | Self::Export { .. }
        )
    }
}

#[derive(Debug)]
pub struct Cli {
    pub db: PathBuf,
    /// Who the write commands act as; `cli:$USER` when absent.
    pub actor: Option<String>,
    pub model: Option<PathBuf>,
    pub json: bool,
    pub command: Command,
}

#[derive(Debug)]
// Built once per run: its size never matters (Windows paths make `Cli` big enough to lint).
#[allow(clippy::large_enum_variant)]
pub enum Parsed {
    Help,
    Version,
    Run(Cli),
}

fn usage<T>(msg: impl Into<String>) -> Result<T, UsageError> {
    Err(UsageError(msg.into()))
}

/// The arguments after the command name: positionals and `--flags`.
pub struct Rest(pub Vec<String>);

impl Rest {
    /// Removes `--name VALUE` if present.
    pub fn flag(&mut self, name: &str) -> Result<Option<String>, UsageError> {
        let Some(i) = self.0.iter().position(|a| a == name) else {
            return Ok(None);
        };
        if i + 1 >= self.0.len() {
            return usage(format!("{name} needs a value"));
        }
        let value = self.0.remove(i + 1);
        self.0.remove(i);
        Ok(Some(value))
    }

    /// Removes every bare `--name` switch: one given twice (install.sh adds a `--yes` of its own)
    /// is the same as once.
    fn switch_all(&mut self, name: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|a| a != name);
        self.0.len() != before
    }

    /// Removes a bare `--name` switch if present.
    pub fn switch(&mut self, name: &str) -> bool {
        match self.0.iter().position(|a| a == name) {
            Some(i) => {
                self.0.remove(i);
                true
            }
            None => false,
        }
    }

    /// Everything left must be positional.
    pub fn positionals(self) -> Result<Vec<String>, UsageError> {
        match self.0.iter().find(|a| a.starts_with("--")) {
            Some(bad) => usage(format!("unknown option {bad}")),
            None => Ok(self.0),
        }
    }

    /// No positionals at all.
    pub fn none(self) -> Result<(), UsageError> {
        match self.positionals()?.first() {
            Some(extra) => usage(format!("unexpected argument {extra:?}")),
            None => Ok(()),
        }
    }

    /// Exactly one positional, called `name` in the error message.
    pub fn one(self, name: &str) -> Result<String, UsageError> {
        let mut args = self.positionals()?;
        if args.len() != 1 {
            return usage(format!("expected {name}"));
        }
        Ok(args.remove(0))
    }

    /// Exactly two positionals.
    fn two(self, names: &str) -> Result<(String, String), UsageError> {
        let mut args = self.positionals()?;
        if args.len() != 2 {
            return usage(format!("expected {names}"));
        }
        let second = args.remove(1);
        Ok((args.remove(0), second))
    }

    /// One positional followed by free text (joined with spaces, so quoting is optional).
    fn with_text(self, scope: &str) -> Result<(String, String), UsageError> {
        let mut args = self.positionals()?;
        if args.len() < 2 {
            return usage(format!("expected {scope} TEXT"));
        }
        let first = args.remove(0);
        Ok((first, args.join(" ")))
    }
}

pub fn parse_id(s: &str) -> Result<MemoryId, UsageError> {
    let digits = s.strip_prefix(['m', 'M']).unwrap_or(s);
    match digits.parse::<i64>() {
        Ok(n) if n > 0 => Ok(MemoryId(n)),
        _ => usage(format!("{s:?} is not an id (use 12 or m12)")),
    }
}

fn parse_op(s: &str) -> Result<OpId, UsageError> {
    match s.parse::<i64>() {
        Ok(n) if n > 0 => Ok(OpId(n)),
        _ => usage(format!("{s:?} is not an operation id")),
    }
}

fn parse_origin(s: &str) -> Result<Origin, UsageError> {
    match s {
        "user" => Ok(Origin::User),
        "agent" => Ok(Origin::Agent),
        "external" => Ok(Origin::External),
        _ => usage(format!("unknown origin {s:?} (user|agent|external)")),
    }
}

fn parse_kind(s: &str) -> Result<MemoryType, UsageError> {
    match s {
        "working" => Ok(MemoryType::Working),
        "episodic" => Ok(MemoryType::Episodic),
        "semantic" => Ok(MemoryType::Semantic),
        "procedural" => Ok(MemoryType::Procedural),
        _ => usage(format!(
            "unknown kind {s:?} (working|episodic|semantic|procedural)"
        )),
    }
}

fn parse_signal(s: &str) -> Result<Signal, UsageError> {
    match s {
        "useful" => Ok(Signal::Useful),
        "wrong" => Ok(Signal::Wrong),
        _ => usage(format!("unknown signal {s:?} (useful|wrong)")),
    }
}

fn parse_state(s: &str) -> Result<State, UsageError> {
    match s {
        "active" => Ok(State::Active),
        "quarantine" => Ok(State::Quarantine),
        "archived" => Ok(State::Archived),
        "replaced" => Ok(State::Replaced),
        _ => usage(format!(
            "unknown state {s:?} (active|quarantine|archived|replaced)"
        )),
    }
}

fn parse_model_choice(s: &str) -> Result<ModelChoice, UsageError> {
    match s {
        "granite" => Ok(ModelChoice::Granite),
        "potion" => Ok(ModelChoice::Potion),
        "none" => Ok(ModelChoice::None),
        _ => usage(format!("unknown model {s:?} (granite|potion|none)")),
    }
}

fn parse_mode(s: &str) -> Result<Option<Mode>, UsageError> {
    match s {
        "skill" => Ok(Some(Mode::Skill)),
        "mcp" => Ok(Some(Mode::Mcp)),
        "auto" => Ok(None),
        _ => usage(format!("unknown mode {s:?} (skill|mcp|auto)")),
    }
}

fn parse_job_state(s: &str) -> Result<JobState, UsageError> {
    match s {
        "pending" => Ok(JobState::Pending),
        "running" => Ok(JobState::Running),
        "done" => Ok(JobState::Done),
        "failed" => Ok(JobState::Failed),
        _ => usage(format!(
            "unknown job state {s:?} (pending|running|done|failed)"
        )),
    }
}

/// `claude-code,codex`: agents by their keys.
fn parse_agents(list: &str) -> Result<Vec<AgentId>, UsageError> {
    list.split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(|k| {
            AgentId::from_key(k).ok_or_else(|| {
                let keys: Vec<&str> = AgentId::ALL.iter().map(|a| a.key()).collect();
                UsageError(format!("unknown agent {k:?} ({})", keys.join(", ")))
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .and_then(|agents| {
            if agents.is_empty() {
                usage("--agents needs at least one agent")
            } else {
                Ok(agents)
            }
        })
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Parsed, UsageError> {
    let mut args = args.into_iter();
    let (mut db, mut actor, mut model, mut json) = (None, None, None, false);
    let value = |args: &mut dyn Iterator<Item = String>, name: &str| {
        args.next()
            .ok_or_else(|| UsageError(format!("{name} needs a value")))
    };
    let name = loop {
        match args.next() {
            None => return usage("no command given"),
            Some(a) => match a.as_str() {
                "-h" | "--help" => return Ok(Parsed::Help),
                "-V" | "--version" => return Ok(Parsed::Version),
                "--db" => db = Some(PathBuf::from(value(&mut args, "--db")?)),
                "--actor" => actor = Some(value(&mut args, "--actor")?),
                "--model" => model = Some(PathBuf::from(value(&mut args, "--model")?)),
                "--json" => json = true,
                flag if flag.starts_with('-') => return usage(format!("unknown option {flag}")),
                _ => break a,
            },
        }
    };
    let mut rest = Rest(args.collect());
    let command = match name.as_str() {
        "scopes" => {
            rest.none()?;
            Command::Scopes
        }
        "mcp" => {
            rest.none()?;
            Command::Mcp
        }
        "m" => {
            // Refused before stdin is read: the agent is named with `m --agent`.
            if actor.is_some() || model.is_some() || json {
                return usage("--actor, --model and --json do not apply to m; use m --agent");
            }
            let mut words = rest.0;
            let hook = words
                .iter()
                .position(|w| w == "--hook")
                .map(|i| words.remove(i));
            let (agent, tool, args) = crate::agent_cli::parse(words, &mut std::io::stdin())?;
            if hook.is_some() && tool != "memory_context" {
                return usage("--hook goes only with m context");
            }
            Command::Agent {
                agent,
                tool,
                args,
                hook: hook.is_some(),
            }
        }
        "daemon" => {
            let status = rest.switch("--status");
            let stop = rest.switch("--stop");
            rest.none()?;
            if status && stop {
                return usage("--status or --stop, not both");
            }
            Command::Daemon { status, stop }
        }
        // Before the generic `setup`: it takes `--model` for its own, and no other form's flags.
        "setup" if rest.0.first().is_some_and(|a| a == "temis") => {
            rest.0.remove(0);
            let url = rest.flag("--url")?;
            let model = rest.flag("--model")?.map(|m| m.trim().to_owned());
            let allow_http = rest.switch("--allow-http");
            let remove = rest.switch("--remove");
            let check = rest.switch("--check");
            rest.none()?;
            if usize::from(url.is_some()) + usize::from(remove) + usize::from(check) != 1 {
                return usage("setup temis takes --url URL, --check or --remove (one of them)");
            }
            if url.is_none() && (model.is_some() || allow_http) {
                return usage("--model and --allow-http go with setup temis --url");
            }
            if model.as_deref() == Some("") {
                return usage("--model needs a name");
            }
            Command::SetupTemis {
                url,
                model,
                allow_http,
                remove,
                check,
            }
        }
        "setup" if rest.0.first().is_some_and(|a| a == "cloud") => {
            rest.0.remove(0);
            let url = rest.flag("--url")?;
            let token_stdin = rest.switch("--token-stdin");
            let allow_http = rest.switch("--allow-http");
            let check = rest.switch("--check");
            let remove = rest.switch("--remove");
            let restore = rest.switch("--restore");
            let ask = rest.switch("--ask");
            rest.none()?;
            if usize::from(url.is_some())
                + usize::from(check)
                + usize::from(remove)
                + usize::from(restore)
                + usize::from(ask)
                > 1
            {
                return usage(
                    "setup cloud takes --url URL --token-stdin, --check, --remove, --restore or --ask (at most one)",
                );
            }
            if url.is_some() != token_stdin {
                return usage(
                    "--url and --token-stdin go together: the token is read from standard input",
                );
            }
            if allow_http && url.is_none() && !restore {
                return usage("--allow-http goes with setup cloud --url or --restore");
            }
            Command::SetupCloud {
                url,
                allow_http,
                check,
                remove,
                restore,
                ask,
            }
        }
        "cloud" => {
            let force = rest.switch("--force");
            let what = rest.positionals()?;
            let what: Vec<&str> = what.iter().map(String::as_str).collect();
            match (&what[..], force) {
                (["link"], force) => Command::CloudLink { force },
                (["status"], false) => Command::CloudStatus,
                (["sync"], false) => Command::CloudSync,
                (["pending"], false) => Command::CloudPending { drop: None },
                (["pending", "drop", id], false) => Command::CloudPending {
                    drop: Some((*id).to_owned()),
                },
                _ => {
                    return usage(
                        "cloud link [--force], cloud status, cloud sync or cloud pending [drop ID]",
                    );
                }
            }
        }
        "setup" if rest.0.iter().any(|a| a == "--pending" || a == "--ask") => {
            let pending = rest.switch("--pending");
            let ask = rest.switch("--ask");
            let jsonl = match rest.flag("--protocol")?.as_deref() {
                None => false,
                Some("jsonl") if ask => true,
                Some(_) => return usage("--protocol takes jsonl, and only with setup --ask"),
            };
            if !rest.0.is_empty() || pending == ask {
                return usage("setup --pending or setup --ask [--protocol jsonl], alone");
            }
            if pending {
                Command::SetupPending
            } else {
                Command::SetupAsk { jsonl }
            }
        }
        "setup" => {
            let replace = rest.switch("--replace");
            let remove = rest.switch("--remove");
            let claude_md = match (rest.switch("--claude-md"), rest.switch("--no-claude-md")) {
                (true, true) => return usage("--claude-md or --no-claude-md, not both"),
                (yes, no) => (yes || no).then_some(yes),
            };
            // `setup` alone: these are its flags, and no subcommand takes them.
            let yes = rest.switch_all("--yes");
            let from_installer = rest.switch_all("--from-installer");
            let agents = rest.flag("--agents")?;
            let model = rest.flag("--model")?;
            let mode = rest.flag("--mode")?;
            let instructions = match (
                rest.switch("--instructions"),
                rest.switch("--no-instructions"),
            ) {
                (true, true) => return usage("--instructions or --no-instructions, not both"),
                (yes, no) => (yes || no).then_some(yes),
            };
            let bare = yes
                || from_installer
                || agents.is_some()
                || model.is_some()
                || mode.is_some()
                || instructions.is_some();
            let what = rest.positionals()?;
            let what: Vec<&str> = what.iter().map(String::as_str).collect();
            let command = match what[..] {
                [] if claude_md.is_none() => {
                    let all = agents.as_deref() == Some("all");
                    Command::Setup {
                        yes,
                        from_installer,
                        agents: agents
                            .filter(|_| !all)
                            .map(|list| parse_agents(&list))
                            .transpose()?,
                        all,
                        model: model.map(|m| parse_model_choice(&m)).transpose()?,
                        instructions,
                        replace,
                        mode: mode.map(|m| parse_mode(&m)).transpose()?.flatten(),
                    }
                }
                _ if bare => {
                    return usage(
                        "--yes, --from-installer, --agents, --model, --mode and --instructions go \
                         with setup alone",
                    );
                }
                ["claude-code"] => Command::SetupClaudeCode { replace, claude_md },
                ["model"] if !replace && claude_md.is_none() => {
                    Command::SetupModel { potion: false }
                }
                ["model", "potion"] if !replace && claude_md.is_none() => {
                    Command::SetupModel { potion: true }
                }
                ["sleep"] if !replace && claude_md.is_none() => Command::SetupSleep { remove },
                _ => {
                    return usage(
                        "setup, setup claude-code, setup model, setup model potion or setup sleep",
                    );
                }
            };
            if remove && !matches!(command, Command::SetupSleep { .. }) {
                return usage("--remove goes with setup sleep");
            }
            command
        }
        "uninstall" => {
            let agents = rest
                .flag("--agents")?
                .map(|list| parse_agents(&list))
                .transpose()?;
            let models = rest.switch("--models");
            let data = rest.switch("--data");
            let yes = rest.switch("--yes");
            rest.none()?;
            Command::Uninstall {
                agents,
                models,
                data,
                yes,
            }
        }
        "sleep" => {
            let now = rest.switch("--now");
            let dry_run = rest.switch("--dry-run");
            let report = rest.switch("--report");
            rest.none()?;
            Command::Sleep {
                now,
                dry_run,
                report,
            }
        }
        "update" => {
            rest.none()?;
            Command::Update
        }
        "stats" => {
            rest.none()?;
            Command::Stats
        }
        "doctor" => {
            rest.none()?;
            Command::Doctor
        }
        "list" => {
            let state = rest.flag("--state")?.map(|s| parse_state(&s)).transpose()?;
            let scope = rest.one("SCOPE")?;
            Command::List { scope, state }
        }
        "get" | "history" => {
            let id = parse_id(&rest.one("ID")?)?;
            if name == "get" {
                Command::Get { id }
            } else {
                Command::History { id }
            }
        }
        "review" => {
            let scope = rest.one("SCOPE")?;
            Command::Review { scope }
        }
        "jobs" => {
            let state = rest
                .flag("--state")?
                .map(|s| parse_job_state(&s))
                .transpose()?;
            rest.none()?;
            Command::Jobs { state }
        }
        "recall" | "context" => {
            let (scope, text) = rest.with_text("SCOPE")?;
            if name == "recall" {
                Command::Recall { scope, text }
            } else {
                Command::Context { scope, text }
            }
        }
        "export" => Command::Export {
            path: PathBuf::from(rest.one("PATH")?),
        },
        "remember" => {
            let kind = rest
                .flag("--kind")?
                .map_or(Ok(MemoryType::Semantic), |k| parse_kind(&k))?;
            let topic = rest.flag("--topic")?;
            let source = rest.flag("--source")?;
            let (scope, text) = rest.with_text("SCOPE")?;
            Command::Remember {
                scope,
                text,
                kind,
                topic,
                source,
            }
        }
        "promote" => Command::Promote {
            id: parse_id(&rest.one("ID")?)?,
        },
        "archive" => Command::Archive {
            id: parse_id(&rest.one("ID")?)?,
        },
        "revert" => Command::Revert {
            op: parse_op(&rest.one("OP")?)?,
        },
        "purge" => {
            let yes = rest.switch("--yes");
            let reason = rest
                .flag("--reason")?
                .unwrap_or_else(|| "purged by a person".into());
            Command::Purge {
                id: parse_id(&rest.one("ID")?)?,
                reason,
                yes,
            }
        }
        "feedback" => {
            let (id, signal) = rest.two("ID useful|wrong")?;
            Command::Feedback {
                id: parse_id(&id)?,
                signal: parse_signal(&signal)?,
            }
        }
        "retry-job" => {
            let id = rest.one("ID")?;
            match id.parse::<i64>() {
                Ok(id) if id > 0 => Command::RetryJob { id },
                _ => return usage(format!("{id:?} is not a job id")),
            }
        }
        "run-jobs" => {
            let heavy = rest.switch("--heavy");
            rest.none()?;
            Command::RunJobs { heavy }
        }
        "backup" => Command::Backup {
            path: PathBuf::from(rest.one("PATH")?),
        },
        "import" => Command::Import {
            path: PathBuf::from(rest.one("PATH")?),
        },
        "import-memories" => {
            let origin = rest
                .flag("--origin")?
                .map(|o| parse_origin(&o))
                .transpose()?;
            let (scope, path) = rest.two("SCOPE PATH")?;
            Command::ImportMemories {
                scope,
                path: PathBuf::from(path),
                origin,
            }
        }
        other => return usage(format!("unknown command {other:?}")),
    };
    // `setup` uses none of the options before the command: one given there is a mistake, not
    // something to ignore.
    if matches!(command, Command::Setup { .. }) {
        let given = [
            ("--db", db.is_some()),
            ("--actor", actor.is_some()),
            ("--model", model.is_some()),
            ("--json", json),
        ];
        if let Some((name, _)) = given.into_iter().find(|(_, given)| *given) {
            return usage(format!(
                "{name} does not go with setup (its own --model goes after it: setup --model none)"
            ));
        }
    }
    let db = match db {
        Some(db) => db,
        None => match clio_memory::agent::default_data() {
            Some(d) => d.join(clio_memory::agent::memory::DB_FILE),
            None => return usage("no --db, and neither CLIO_MEMORY_DATA nor HOME is set"),
        },
    };
    #[cfg(not(any(feature = "model2vec", feature = "granite")))]
    if model.is_some() {
        return usage("--model needs a build with the model2vec or granite feature");
    }
    Ok(Parsed::Run(Cli {
        db,
        actor,
        model,
        json,
        command,
    }))
}
