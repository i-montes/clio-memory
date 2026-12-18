//! `clio-memory`: inspect and maintain a memory file without writing code.
//! The commands that only read open the file read-only, so they work while another program
//! has it open and never change it; the ones that change something open it read-write and
//! fail with a clear message if another program holds its write lock.

mod agent_cli;
mod args;
mod cloud_flow;
mod commands;
mod output;
mod palette;
mod protocol;
mod questions;
mod setup_flow;
/// The integration tests' fake programs (`wrangler`, `curl`), for the flow's own tests.
#[cfg(test)]
#[allow(dead_code, clippy::unwrap_used)] // test helpers: panicking is the failure mode
#[path = "../../../tests/common/fakes.rs"]
mod test_fakes;
mod tui;
mod write;

use std::process::ExitCode;

use clio_memory::setup::agents::{AgentId, Env};

fn main() -> ExitCode {
    let _ = clio_memory::private_runtime();
    // install.ps1 renames a running binary aside (Windows locks it); gone once that one has left.
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = std::fs::remove_file(exe.with_file_name("clio-memory.old.exe"));
    }
    match args::parse(std::env::args().skip(1)) {
        Ok(args::Parsed::Help) => {
            output::line(args::USAGE);
            ExitCode::SUCCESS
        }
        Ok(args::Parsed::Version) => {
            output::line(&format!("clio-memory {}", env!("CARGO_PKG_VERSION")));
            ExitCode::SUCCESS
        }
        Ok(args::Parsed::Run(args::Cli {
            command:
                args::Command::Setup {
                    yes,
                    from_installer,
                    agents,
                    all,
                    model,
                    instructions,
                    replace,
                    mode,
                },
            db,
            ..
        })) => {
            let env = match machine(commands::data_of(&db)) {
                Ok(env) => env,
                Err(message) => {
                    output::error(&format!("error: {message}"));
                    return ExitCode::from(1);
                }
            };
            let terminal = std::io::IsTerminal::is_terminal(&std::io::stderr());
            // In a terminal (and no `--yes`) the TUI; else the plain lines.
            let mut tui;
            // with `--yes` in a terminal it asks only the cloud's question
            let mut plain = setup_flow::Plain { asks: terminal };
            let screen: &mut dyn setup_flow::Screen = if setup_flow::interactive(yes, terminal) {
                let mode = palette::color_mode(
                    std::env::var("COLORTERM").ok().as_deref(),
                    std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
                    terminal,
                );
                tui = tui::Tui::new(mode, env.home.clone());
                &mut tui
            } else {
                &mut plain
            };
            setup_flow::run(
                screen,
                &env,
                setup_flow::SetupArgs {
                    yes,
                    from_installer,
                    agents,
                    all,
                    model,
                    instructions,
                    replace,
                    mode,
                    terminal,
                    curl: "curl".into(),
                    data: Some(commands::data_of(&db).to_path_buf()),
                },
            )
        }
        Ok(args::Parsed::Run(args::Cli {
            command: args::Command::SetupClaudeCode { replace, claude_md },
            db,
            ..
        })) => done(setup_claude_code(
            commands::data_of(&db),
            replace,
            claude_md,
        )),
        Ok(args::Parsed::Run(args::Cli {
            command: args::Command::SetupModel { potion },
            db,
            ..
        })) => {
            let said = setup_model(potion);
            // The daemon keeps the models it found at start; also after a failure part way, which
            // may have left a new model or runtime.
            let stopped = stop_daemon(commands::data_of(&db));
            done(said.map(|mut said| {
                match stopped {
                    Ok(true) => {
                        said.push("demonio detenido: el próximo uso carga el modelo nuevo".into())
                    }
                    Ok(false) => {}
                    Err(e) => said.push(format!("Ojo: no se pudo detener el demonio: {e}.")),
                }
                said
            }))
        }
        Ok(args::Parsed::Run(args::Cli {
            command: args::Command::SetupSleep { remove },
            ..
        })) => done(setup_sleep(remove)),
        Ok(args::Parsed::Run(args::Cli {
            command:
                ref command @ args::Command::SetupTemis {
                    ref url,
                    ref model,
                    allow_http,
                    remove,
                    check,
                },
            actor,
            db,
            ..
        })) => {
            // before anything is read, asked or changed: a refusal leaves everything as it was
            if let Err(message) = write::persons_only(
                command,
                actor.as_deref(),
                &|| clio_memory::agent::caller::caller(None),
                write::as_person(),
            ) {
                output::error(&format!("error: {message}"));
                return ExitCode::from(1);
            }
            match setup_temis(
                commands::data_of(&db),
                url.as_deref(),
                model.as_deref(),
                allow_http,
                remove,
                check,
            ) {
                Ok(line) => {
                    output::line(&line);
                    ExitCode::SUCCESS
                }
                Err((code, message)) => {
                    output::error(&format!("error: {message}"));
                    ExitCode::from(code)
                }
            }
        }
        Ok(args::Parsed::Run(args::Cli {
            command:
                ref command @ (args::Command::SetupCloud { .. }
                | args::Command::CloudLink { .. }
                | args::Command::SetupAsk { .. }
                | args::Command::CloudStatus
                | args::Command::CloudPending { .. }
                | args::Command::CloudSync),
            actor,
            db,
            ..
        })) => {
            // before anything is read, asked or changed: a refusal leaves everything as it was
            if let Err(message) = write::persons_only(
                command,
                actor.as_deref(),
                &|| clio_memory::agent::caller::caller(None),
                write::as_person(),
            ) {
                output::error(&format!("error: {message}"));
                return ExitCode::from(1);
            }
            cloud(command, commands::data_of(&db))
        }
        Ok(args::Parsed::Run(args::Cli {
            command: args::Command::SetupPending,
            db,
            ..
        })) => {
            // it only reads, so an agent may count
            for id in questions::pending(commands::data_of(&db)) {
                output::line(id);
            }
            ExitCode::SUCCESS
        }
        Ok(args::Parsed::Run(args::Cli {
            command: args::Command::Update,
            ..
        })) => done(clio_memory::setup::update(clio_memory::setup::INSTALLER_URL).map(|()| vec![])),
        Ok(args::Parsed::Run(args::Cli {
            command:
                args::Command::Sleep {
                    now,
                    dry_run,
                    report,
                },
            db,
            model,
            json,
            ..
        })) => done(sleep(&db, model, now, dry_run, report, json)),
        Ok(args::Parsed::Run(args::Cli {
            command:
                ref command @ args::Command::Uninstall {
                    ref agents,
                    models,
                    data,
                    yes,
                },
            actor,
            db,
            ..
        })) => {
            // before anything is asked or changed: a refusal leaves everything as it was
            if let Err(message) = write::persons_only(
                command,
                actor.as_deref(),
                &|| clio_memory::agent::caller::caller(None),
                write::as_person(),
            ) {
                output::error(&format!("error: {message}"));
                return ExitCode::from(1);
            }
            uninstall(&db, agents.as_deref(), models, data, yes)
        }
        Ok(args::Parsed::Run(args::Cli {
            command: args::Command::Daemon { status, stop },
            db,
            ..
        })) => done(daemon(&db, status, stop)),
        Ok(args::Parsed::Run(args::Cli {
            command:
                args::Command::Agent {
                    agent,
                    tool,
                    args,
                    hook,
                },
            db,
            ..
        })) => agent_cli::run(&db, agent.as_deref(), tool, &args, hook),
        Ok(args::Parsed::Run(cli)) if matches!(cli.command, args::Command::Mcp) => {
            match mcp(&cli.db) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => {
                    output::error(&format!("error: {message}"));
                    ExitCode::from(1)
                }
            }
        }
        Ok(args::Parsed::Run(cli)) => {
            match commands::run(&cli, machine(commands::data_of(&cli.db)).ok().as_ref()) {
                Ok(code) => code,
                Err(message) => {
                    output::error(&format!("error: {message}"));
                    ExitCode::from(1)
                }
            }
        }
        Err(args::UsageError(message)) => {
            // The full text is ~14 KB; a caller (often an agent) pays for it on every typo.
            output::error(&format!(
                "error: {message}\nhelp: `clio-memory --help` prints the usage"
            ));
            ExitCode::from(2)
        }
    }
}

/// `clio-memory mcp`: the file must be called `memory.db` (the agent layer's name for it).
fn mcp(db: &std::path::Path) -> Result<(), String> {
    use clio_memory::agent::memory::DB_FILE;
    use clio_memory::daemon::Launch;
    use clio_memory::mcp::{Backend, serve_with};
    if db.file_name().is_none_or(|n| n != DB_FILE) {
        return Err(format!(
            "mcp uses <folder>/{DB_FILE}: give --db a file called {DB_FILE}, or set CLIO_MEMORY_DATA"
        ));
    }
    let data = commands::data_of(db);
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let home = clio_memory::home().unwrap_or_default();
    let backend = if no_daemon() {
        Backend::Local
    } else {
        Backend::Daemon(Launch {
            exe: std::env::current_exe().map_err(|e| e.to_string())?,
            env: vec![],
        })
    };
    serve_with(
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        data,
        &cwd,
        &home,
        backend,
    )
}

/// `clio-memory daemon`: serve `<folder>/memory.db`'s folder in the foreground, or ask the one
/// that runs.
fn daemon(db: &std::path::Path, status: bool, stop: bool) -> Result<Vec<String>, String> {
    use clio_memory::agent::memory::DB_FILE;
    use clio_memory::daemon::serve;
    if db.file_name().is_none_or(|n| n != DB_FILE) {
        return Err(format!(
            "daemon uses <folder>/{DB_FILE}: give --db a file called {DB_FILE}, or set CLIO_MEMORY_DATA"
        ));
    }
    let data = commands::data_of(db);
    if stop {
        return Ok(vec![if stop_daemon(data)? {
            "demonio detenido".into()
        } else {
            "no había demonio".into()
        }]);
    }
    if status {
        return Ok(vec![match daemon_answer(data, "status")? {
            Some(a) => format!(
                "demonio: activo (pid {}, v{}, modelo {}, {} sesiones){}",
                a["pid"],
                a["bin"].as_str().unwrap_or_default(),
                if a["loaded"] == true {
                    "cargado"
                } else {
                    "sin cargar"
                },
                a["sessions"],
                older(&a)
            ),
            None => format!("demonio: {}", not_running()),
        }]);
    }
    let idle = std::env::var("CLIO_MEMORY_DAEMON_IDLE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    serve(data, &home()?, std::time::Duration::from_secs(idle)).map(|()| vec![])
}

/// `CLIO_MEMORY_NO_DAEMON=1`: every `mcp` and `m` serves by itself.
fn no_daemon() -> bool {
    std::env::var_os("CLIO_MEMORY_NO_DAEMON").is_some_and(|v| v == "1")
}

/// What `status` says when no daemon answers.
fn not_running() -> &'static str {
    if no_daemon() {
        "desactivado (CLIO_MEMORY_NO_DAEMON=1)"
    } else {
        "inactivo (se inicia solo con la primera llamada)"
    }
}

/// What `status` adds about a daemon older than this binary.
fn older(status: &serde_json::Value) -> &'static str {
    let bin = status["bin"].as_str().unwrap_or_default();
    if clio_memory::daemon::proto::newer(env!("CARGO_PKG_VERSION"), bin) {
        " — versión anterior: sale con la próxima llamada"
    } else {
        ""
    }
}

/// Asks the daemon of `data` without launching one. `None`: it is not running, or it is an older
/// one that answered `stale` and is leaving. Any other failure is said as it is.
fn daemon_answer(data: &std::path::Path, op: &str) -> Result<Option<serde_json::Value>, String> {
    Ok(daemon_reply(data, op)?.filter(|a| a["ok"] == true))
}

/// [`daemon_answer`], with the `stale` answer of an older daemon that is leaving.
fn daemon_reply(data: &std::path::Path, op: &str) -> Result<Option<serde_json::Value>, String> {
    use clio_memory::daemon::{NO_DAEMON, request};
    match request(data, None, &serde_json::json!({ "op": op })) {
        Ok(a) if a["ok"] == true || a["error"] == "stale" => Ok(Some(a)),
        Ok(a) => Err(format!(
            "el demonio contestó: {}",
            a["text"].as_str().unwrap_or_default()
        )),
        Err(e) if e.starts_with(NO_DAEMON) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Stops the daemon of `data` and waits (up to 2 s) for its socket to go, if one answered.
/// Whether there was one (an older one answers `stale`, and leaves all the same).
fn stop_daemon(data: &std::path::Path) -> Result<bool, String> {
    if daemon_reply(data, "shutdown")?.is_none() {
        return Ok(false);
    }
    let sock =
        clio_memory::daemon::socket_path(data, std::env::var_os("CLIO_MEMORY_SOCK").as_deref())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while sock.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    Ok(true)
}

fn done(r: Result<Vec<String>, String>) -> ExitCode {
    match r {
        Ok(lines) => {
            for l in lines {
                output::line(&l);
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            output::error(&format!("error: {message}"));
            ExitCode::from(1)
        }
    }
}

fn home() -> Result<std::path::PathBuf, String> {
    clio_memory::home().ok_or_else(|| "HOME is not set".to_owned())
}

/// A yes/no question on the terminal; no terminal is a no.
fn ask(question: &str) -> bool {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return false;
    }
    eprint!("{question} [s/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().lock().read_line(&mut answer);
    matches!(
        answer.trim().to_lowercase().as_str(),
        "s" | "si" | "sí" | "y" | "yes"
    )
}

/// This machine, as setup sees it: the home, the memory's folder `data`, this binary, the
/// `PATH`, and the overrides of where Codex and Claude Code are and of where the installer puts
/// the binary.
fn machine(data: &std::path::Path) -> Result<Env<'static>, String> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    Ok(Env {
        home: home()?,
        data: data.to_path_buf(),
        exe: std::env::current_exe().map_err(|e| e.to_string())?,
        path: std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default(),
        codex_home: var("CODEX_HOME"),
        claude: var("CLIO_MEMORY_CLAUDE"),
        bin_dir: var("CLIO_MEMORY_BIN_DIR"),
        service: &clio_memory::setup::service_command,
    })
}

/// `clio-memory uninstall`: every step says how it went; any that failed makes the exit code 1.
fn uninstall(
    db: &std::path::Path,
    agents: Option<&[AgentId]>,
    models: bool,
    data: bool,
    yes: bool,
) -> ExitCode {
    use clio_memory::setup::plan::{self, Step};
    let fail = |message: String, code: u8| {
        output::error(&format!("error: {message}"));
        ExitCode::from(code)
    };
    let env = match machine(commands::data_of(db)) {
        Ok(env) => env,
        Err(e) => return fail(e, 1),
    };
    // The memory goes only with a yes, asked before anything else: a no changes nothing.
    let memory = match data.then(|| memory_files(db)).transpose() {
        Ok(memory) => memory,
        Err(e) => return fail(e, 2),
    };
    if let Some(memory) = memory.as_ref().filter(|_| !yes) {
        if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            return fail(
                format!(
                    "--data borra para siempre {}: sin terminal, confírmalo con --yes",
                    memory.what()
                ),
                2,
            );
        }
        if !ask(&format!("¿Borro {}? No se puede deshacer.", memory.what())) {
            return fail("no se cambió nada".into(), 1);
        }
    }
    // The models and the memory go before the binary, which goes last and stays if either fails.
    let gone = || {
        let mut gone = Vec::new();
        if models {
            let dir = env.home.join(".cache/clio-models");
            gone.push(Step {
                agent: None,
                what: "modelos".into(),
                outcome: remove_folder(&dir).map(|()| {
                    format!(
                        "modelos borrados: {} (también eran de Clio; `clio-memory setup model` los vuelve a bajar)",
                        dir.display()
                    )
                }),
            });
        }
        if let Some(memory) = &memory {
            gone.push(Step {
                agent: None,
                what: "datos".into(),
                outcome: memory.remove().map(|()| {
                    let mut said = format!("memoria borrada: {}", memory.what());
                    if let Some(left) = memory.cloud_left() {
                        said.push_str("; ");
                        said.push_str(&left);
                    }
                    said
                }),
            });
        }
        gone
    };
    // Best effort: a daemon that cannot be reached leaves by itself when its folder is gone.
    let _ = stop_daemon(commands::data_of(db));
    let steps = plan::uninstall_with(&env, agents, &gone);
    if steps.is_empty() {
        output::line("nada que quitar");
    }
    for step in &steps {
        output::line(&step.line());
    }
    if steps.iter().any(|s| s.outcome.is_err()) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// What `--data` deletes: the memory file with what SQLite and the locks keep beside it, and
/// the sleep's folder (its state, reports and nightly copies of the file), on a machine joined to
/// the hive its local copy and its pending writes, the memories set aside when joining a cloud,
/// and the cloud's link (`cloud.json` holds its key: left behind, it would be a key nobody
/// minds). Nothing else of the folder they are in: Clio keeps its own data there (its vault
/// among it). The Worker and the database in Cloudflare stay.
struct MemoryFiles {
    db: std::path::PathBuf,
    files: Vec<std::path::PathBuf>,
    sleep: std::path::PathBuf,
    /// The hive's local copy and the writes made without a connection (delivery 3), and the
    /// memories set aside by a join (`antes-de-unir/`).
    folders: [std::path::PathBuf; 3],
    /// The writes made without a connection that never reached the hive: they go with it.
    pending: usize,
    /// A cloud was connected (`cloud.json` was there).
    cloud: bool,
}

impl MemoryFiles {
    /// For the person: the file and the sleep's copies.
    fn what(&self) -> String {
        let lost = match self.pending {
            0 => String::new(),
            1 => " (1 escritura sin subir a la nube se pierde)".into(),
            n => format!(" ({n} escrituras sin subir a la nube se pierden)"),
        };
        format!(
            "la memoria: {} y las copias del sueño en {}{lost}",
            self.db.display(),
            self.sleep.display()
        )
    }

    /// The line after the memory went: what stays in Cloudflare, when a cloud was connected.
    fn cloud_left(&self) -> Option<String> {
        self.cloud.then(|| {
            "el Worker y la base siguen en tu cuenta de Cloudflare: `wrangler delete --name clio-memory` y `wrangler d1 delete clio-memory` los borran".into()
        })
    }

    /// Deletes them; one that is not there is already gone.
    fn remove(&self) -> Result<(), String> {
        for file in &self.files {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", file.display()));
                }
                _ => {}
            }
        }
        for dir in &self.folders {
            remove_folder(dir)?;
        }
        remove_folder(&self.sleep)
    }
}

/// The memory's files for `--db`, which must be a file called `memory.db` (the sleep's folder is
/// only that file's beside it).
fn memory_files(db: &std::path::Path) -> Result<MemoryFiles, String> {
    use clio_memory::agent::memory::DB_FILE;
    let data = Some(commands::data_of(db))
        .filter(|_| db.file_name().is_some_and(|n| n == DB_FILE))
        .ok_or_else(|| {
            format!(
                "--data borra {DB_FILE} y lo que lo acompaña, y {} no es un {DB_FILE}",
                db.display()
            )
        })?;
    // SQLite's `-wal` and `-shm`, the writer's lock and the sleep's lock, and the daemon's own.
    let files = ["", "-wal", "-shm", ".lock", ".sleep.lock"]
        .into_iter()
        .map(|suffix| {
            let mut name = db.as_os_str().to_owned();
            name.push(suffix);
            std::path::PathBuf::from(name)
        })
        .chain(
            [
                "daemon.sock",
                "daemon.lock",
                "daemon.log",
                "temis.json",
                "offline",
                "cloud.json",
                "cloud-state.json",
                "cloud.lock",
            ]
            .map(|f| data.join(f)),
        )
        // the file a join to the hive set aside, with its log
        .chain(
            ["", "-wal", "-shm"]
                .map(|end| data.join(format!("{}{end}", clio_memory::cloud::join::SET_ASIDE))),
        )
        .collect();
    Ok(MemoryFiles {
        db: db.to_path_buf(),
        files,
        sleep: clio_memory::sleep::sleep_dir(data),
        folders: [
            clio_memory::cloud::copy::dir(data),
            clio_memory::cloud::pending::dir(data),
            data.join(cloud_flow::ASIDE),
        ],
        pending: clio_memory::cloud::pending::list(data).len(),
        cloud: clio_memory::cloud::config_path(data).exists(),
    })
}

/// Deletes a folder and everything in it; one that is not there is already gone.
fn remove_folder(dir: &std::path::Path) -> Result<(), String> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", dir.display()))
        }
        _ => Ok(()),
    }
}

fn setup_claude_code(
    data: &std::path::Path,
    replace: bool,
    claude_md: Option<bool>,
) -> Result<Vec<String>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let claude = std::env::var_os("CLIO_MEMORY_CLAUDE")
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "claude".into());
    clio_memory::setup::ClaudeCode {
        home: home()?,
        data: data.to_path_buf(),
        claude: claude.into(),
        exe,
        path: std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default(),
        replace,
        claude_md,
        ask: &ask,
        service: &clio_memory::setup::service_command,
    }
    .run()
}

fn setup_sleep(remove: bool) -> Result<Vec<String>, String> {
    use clio_memory::setup::{install_sleep, remove_sleep, service_command};
    let home = home()?;
    if remove {
        remove_sleep(&home, &service_command)?;
        return Ok(vec!["sueño quitado".into()]);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let at = install_sleep(&home, &exe, &["sleep"], &service_command)?;
    Ok(vec![format!("sueño instalado: {}", at.display())])
}

/// `clio-memory setup temis`: `--url` keeps what Temis answered to, `--check` asks it again with what
/// is kept, `--remove` forgets it. The error carries its exit code (2 for a bad use).
fn setup_temis(
    data: &std::path::Path,
    url: Option<&str>,
    model: Option<&str>,
    allow_http: bool,
    remove: bool,
    check: bool,
) -> Result<String, (u8, String)> {
    use clio_memory::temis::{self, Config, DEFAULT_MODEL, Temis};
    // `Temis` asked twice: `/health` (no token) and `/v1/model` (the token proves itself).
    let verify = |cfg: Config| -> Result<String, String> {
        let (url, post) = (cfg.url.clone(), temis::curl_post("curl".into()));
        let temis = Temis::new(cfg, post);
        temis.health()?;
        // The name is the server's text: no control characters, and short.
        let model: String = clio_memory::agent::memory::clean_text(&temis.model()?)
            .chars()
            .take(80)
            .collect();
        Ok(format!("Temis listo: {model} en {url}"))
    };
    let not_right = |why: String| format!("Temis no respondió bien ({why})");
    if remove {
        let was = temis::remove(data).map_err(|e| (1, e))?;
        return Ok(if was {
            "Temis quitado"
        } else {
            "Temis no estaba configurado"
        }
        .into());
    }
    let Some(url) = url else {
        debug_assert!(check);
        let cfg = temis::load(data, &|k| std::env::var(k).ok()).ok_or_else(|| {
            (
                1,
                "Temis no está configurado (clio-memory setup temis --url URL)".to_owned(),
            )
        })?;
        return verify(cfg).map_err(|e| (1, not_right(e)));
    };
    // Everything that is a bad use is refused before the token is read or anything is called.
    let url = temis::check_url(url, allow_http).map_err(|e| (2, e))?;
    let token = read_token("Token de Temis").map_err(|e| (1, e))?;
    if token.chars().count() < 24 {
        return Err((
            2,
            "el token de Temis debe tener al menos 24 caracteres".into(),
        ));
    }
    let cfg = Config {
        url,
        token,
        model: model.unwrap_or(DEFAULT_MODEL).to_owned(),
    };
    let line =
        verify(cfg.clone()).map_err(|e| (1, format!("{}: no se guardó nada", not_right(e))))?;
    temis::save(data, &cfg).map_err(|e| (1, e))?;
    Ok(line)
}

/// The token: typed without echo in a terminal, else the first line of the standard input.
fn read_token(prompt: &str) -> Result<String, String> {
    use std::io::{BufRead, IsTerminal};
    let token = if std::io::stdin().is_terminal() {
        cliclack::password(prompt)
            .interact()
            .map_err(|e| format!("no se pudo leer el token: {e}"))?
    } else {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| format!("no se pudo leer el token: {e}"))?;
        line
    };
    Ok(token.trim().to_owned())
}

/// `setup cloud` and `cloud …`, once `persons_only` let them through. The guided steps print as
/// `setup`'s do; any that fails makes the exit code 1 (2 for a bad URL).
fn cloud(command: &args::Command, data: &std::path::Path) -> ExitCode {
    use std::io::IsTerminal;
    let terminal = std::io::stdout().is_terminal();
    let (url, allow_http, restore) = match command {
        args::Command::SetupCloud { check: true, .. } => {
            return done(machine(data).and_then(|env| cloud_flow::check(&env)));
        }
        args::Command::SetupCloud { remove: true, .. } => return done(cloud_flow::remove(data)),
        // `clio update`'s way to the question: asked once, only with a terminal; never fails it
        args::Command::SetupCloud { ask: true, .. } => {
            let asks = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
            return done(machine(data).map(|env| {
                cloud_flow::offer(&mut setup_flow::Plain { asks }, &env, asks);
                vec![]
            }));
        }
        // every pending question, for `clio update`: same rules, and it never fails it
        // Clio asks them in its own screen: no terminal needed, and it never fails `clio update`
        args::Command::SetupAsk { jsonl: true } => {
            let mut screen = protocol::Jsonl::new(std::io::stdin().lock(), std::io::stdout());
            match machine(data) {
                Ok(env) => questions::ask(&mut screen, &env),
                Err(e) => setup_flow::Screen::step(
                    &mut screen,
                    &clio_memory::setup::plan::Step {
                        agent: None,
                        what: "equipo".into(),
                        outcome: Err(e),
                    },
                ),
            }
            screen.finish();
            return ExitCode::SUCCESS;
        }
        args::Command::SetupAsk { jsonl: false } => {
            let asks = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
            if asks && let Ok(env) = machine(data) {
                questions::ask(&mut setup_flow::Plain { asks }, &env);
            }
            return ExitCode::SUCCESS;
        }
        args::Command::CloudLink { force } => {
            return done(cloud_flow::link(data, terminal, *force));
        }
        args::Command::CloudStatus => return done(cloud_flow::status(data)),
        args::Command::CloudSync => return done(cloud_flow::sync(data)),
        args::Command::CloudPending { drop } => {
            return done(cloud_flow::pending(data, drop.as_deref()));
        }
        args::Command::SetupCloud {
            url,
            allow_http,
            restore,
            ..
        } => (url.as_deref(), *allow_http, *restore),
        _ => unreachable!("main only sends the cloud's orders here"),
    };
    let env = match machine(data) {
        Ok(env) => env,
        Err(message) => {
            output::error(&format!("error: {message}"));
            return ExitCode::from(1);
        }
    };
    // The prompts read the keys from /dev/tty whatever stdin is; a piped stdin (`--token-stdin`)
    // is a script, so then every question takes its default.
    let asks = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let mut screen = setup_flow::Plain { asks };
    if restore {
        let restored = cloud_flow::restore(
            &mut screen,
            &env,
            || read_token("Código de enlace (`clio-memory cloud link` en el otro equipo)"),
            allow_http,
        );
        return match restored {
            Ok(_) => {
                output::line(
                    "Listo: la memoria de la nube está en este equipo. La búsqueda por significado estará lista cuando se recalculen los vectores.",
                );
                ExitCode::SUCCESS
            }
            Err(message) => {
                output::error(&format!("error: {message}"));
                ExitCode::from(1)
            }
        };
    }
    let connected = match url {
        Some(url) => {
            // a bad URL is refused before the token is read
            let url = match clio_memory::cloud::check_url(url, allow_http) {
                Ok(url) => url,
                Err(message) => {
                    output::error(&format!("error: {message}"));
                    return ExitCode::from(2);
                }
            };
            match read_token("Clave de la nube") {
                Ok(token) => cloud_flow::join(&mut screen, &env, &url, &token, allow_http),
                Err(e) => Err(e),
            }
        }
        None => cloud_flow::guided(&mut screen, &env),
    };
    match connected {
        Ok(cfg) => {
            output::line(&format!(
                "Listo: la memoria sube sola a {}. Para otro equipo, `clio-memory cloud link` da el código.",
                cfg.url
            ));
            ExitCode::SUCCESS
        }
        // the step that failed said why; a token that could not be read, not yet
        Err(message) => {
            output::error(&format!("error: {message}"));
            ExitCode::from(1)
        }
    }
}

/// `clio-memory sleep`: one night, or with `--report` the last night's report.
fn sleep(
    db: &std::path::Path,
    model: Option<std::path::PathBuf>,
    now: bool,
    dry_run: bool,
    report: bool,
    json: bool,
) -> Result<Vec<String>, String> {
    use clio_memory::agent::memory::{DB_FILE, EmbedModel};
    use clio_memory::sleep::{Options, PairJudge, Slept, last_report, morning_line, run_judged};
    if db.file_name().is_none_or(|n| n != DB_FILE) {
        return Err(format!(
            "sleep uses <folder>/{DB_FILE}: give --db a file called {DB_FILE}"
        ));
    }
    let data = commands::data_of(db);
    if report {
        return Ok(vec![match last_report(data) {
            Some(r) => serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?,
            None => "sueño: todavía no durmió".into(),
        }]);
    }
    let model = match model {
        Some(dir) => EmbedModel::new(Some(dir)),
        None => EmbedModel::of_home(&home()?),
    };
    let clock: std::sync::Arc<dyn clio_memory::Clock> =
        std::sync::Arc::new(clio_memory::SystemClock);
    // A dry run never asks Temis, so it does not even build it.
    let temis = if dry_run {
        None
    } else {
        // No HOME (the sleep with `--model` never needed one): no local judge, the configured one.
        match home() {
            Ok(home) => clio_memory::temis::from_data(data, &home),
            Err(_) => clio_memory::temis::from_config(data),
        }
    };
    let out = run_judged(
        data,
        &model,
        None,
        temis.as_ref().map(|t| t as &dyn PairJudge),
        &Options {
            now,
            dry_run,
            clock: clock.clone(),
        },
    )?;
    let r = match out {
        Slept::Skipped(why) => return Ok(vec![format!("no durmió: {why}")]),
        Slept::Done(r) => r,
    };
    if json {
        return Ok(vec![serde_json::to_string(&r).map_err(|e| e.to_string())?]);
    }
    let mut said = Vec::new();
    if dry_run {
        said.push("solo mirar: no se cambió nada".to_owned());
    }
    said.push(morning_line(&r, clock.now()).map_or_else(
        || "nada que hacer".to_owned(),
        |l| l.replacen("Anoche (sueño)", "sueño", 1),
    ));
    if !r.complete {
        said.push("el sueño quedó incompleto: el próximo turno lo sigue".into());
    }
    Ok(said)
}

fn setup_model(potion: bool) -> Result<Vec<String>, String> {
    use clio_memory::setup::{
        GRANITE, POTION, RUNTIME_DIR, TEMIS, curl_fetch, curl_get, install_model, install_runtime,
        remove_obsolete, runtime_here, tar_unpack,
    };
    let spec = if potion { &POTION } else { &GRANITE };
    let home = home()?;
    let dest = home.join(spec.dir);
    let curl = std::path::PathBuf::from("curl");
    let mut said = install_model(&dest, &spec.pairs(), &curl_fetch(&curl, spec))?;
    said.push(format!("modelo listo en {}", dest.display()));
    if !potion {
        // What Granite runs on: ONNX Runtime for the CPU.
        let runtime = runtime_here();
        if runtime.is_empty() {
            said.push("no hay ONNX Runtime publicado para este sistema: se usará el modelo estático o el texto".into());
        } else {
            let root = home.join(RUNTIME_DIR);
            said.extend(install_runtime(
                &root,
                &runtime,
                &|url, to| curl_get(&curl, url, to),
                &tar_unpack,
            )?);
            said.push(format!("runtime listo en {} (procesador)", root.display()));
            said.extend(remove_obsolete(&home));
            said.push(bring_judge(&home, &curl_fetch(&curl, &TEMIS)));
        }
    }
    Ok(said)
}

/// Brings Temis, the judge, next to Granite. Granite is already there, so a failure is a warning,
/// not the command's: the next `setup model` tries again.
fn bring_judge(
    home: &std::path::Path,
    fetch: &dyn Fn(&str, &std::path::Path) -> Result<(), String>,
) -> String {
    use clio_memory::setup::{TEMIS, TEMIS_LABEL, install_model};
    let dir = home.join(TEMIS.dir);
    match install_model(&dir, &TEMIS.pairs(), fetch) {
        Ok(_) => format!("{TEMIS_LABEL} listo en {}", dir.display()),
        Err(e) => format!(
            "Ojo: no se pudo bajar el juez ({e}); el próximo `clio-memory setup model` lo intenta otra vez."
        ),
    }
}

#[cfg(test)]
mod judge_tests {
    use super::*;

    // `setup model` with Granite in place: the judge's failed download is a line, not an error.
    #[test]
    fn a_failed_judge_download_is_a_warning_line() {
        let t = tempfile::tempdir().expect("temp dir");
        let line = bring_judge(t.path(), &|_, _| Err("no se pudo descargar decisor".into()));
        assert!(
            line.starts_with("Ojo: no se pudo bajar el juez (no se pudo descargar decisor);"),
            "{line}"
        );
        assert!(
            line.ends_with("`clio-memory setup model` lo intenta otra vez."),
            "{line}"
        );
    }
}
