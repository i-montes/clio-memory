//! `clio-memory setup` with no subcommand: the whole flow, from the header to the closing line.
//!
//! The flow asks and tells through a `Screen`: `Plain` (here) prints one line per event, for no
//! terminal; the TUI draws the same events. Without a terminal, or with `--yes`, nothing is asked:
//! the flags and, where they are missing, the defaults of the spec decide (on a re-run, what is
//! there: the agents connected, the model installed, the lines as they are), and flags only add
//! (no agent is disconnected, no model deleted, no line taken out). A flag given in a terminal
//! answers its question the same way.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clio_memory::setup::agents::{AgentId, Env, Found, detect, shadowing, take_away_shadow};
use clio_memory::setup::instructions::instructions_file;
use clio_memory::setup::model_choice::{
    ModelChoice, default_choice, granite_available, installed_best, is_installed, to_remove,
    up_to_date,
};
use clio_memory::setup::modes::{self, Mode};
use clio_memory::setup::plan::{Selection, Step, apply, connected};
use clio_memory::setup::{
    GRANITE, ModelSpec, POTION, RUNTIME_DIR, TEMIS, TEMIS_LABEL, curl_get_watching, install_model,
    install_runtime, remove_obsolete, runtime_here, runtime_library, tar_unpack,
};

/// What `setup` was given on the command line (`args::Command::Setup`).
#[derive(Debug, Default)]
pub struct SetupArgs {
    pub yes: bool,
    pub from_installer: bool,
    pub agents: Option<Vec<AgentId>>,
    pub all: bool,
    pub model: Option<ModelChoice>,
    pub instructions: Option<bool>,
    pub replace: bool,
    /// `--mode`: how the agents are connected (`None`: as noted, else each one's default).
    pub mode: Option<Mode>,
    /// Whether stderr is a terminal (with `yes`, it decides whether the flow asks: `interactive`).
    pub terminal: bool,
    /// The `curl` that downloads the model (`curl` on the `PATH`; a fake in tests).
    pub curl: PathBuf,
    /// The memory's folder: where a running daemon is stopped (`None`: none is looked for).
    pub data: Option<PathBuf>,
}

/// How the flow shows itself and asks. Every `choose_*`, `confirm` and `input` returns `None` when
/// the person cancelled.
pub trait Screen {
    fn header(&mut self, version: &str);
    fn machine(&mut self, os: &str, arch: &str);
    /// clio-memory is installed at `at` (only when it comes from the installer).
    fn installed(&mut self, at: &Path);
    fn choose_agents(&mut self, found: &[Found], connected: &[AgentId]) -> Option<Vec<AgentId>>;
    /// How the agents are connected, `split` saying how it is going to be: as it is (`None`), or
    /// all of them one way.
    fn choose_mode(&mut self, split: &str) -> Option<Option<Mode>>;
    fn choose_model(
        &mut self,
        options: &[ModelChoice],
        current: ModelChoice,
    ) -> Option<ModelChoice>;
    fn confirm(&mut self, question: &str, default: bool) -> Option<bool>;
    /// A line of text, `default` when the person just presses enter.
    fn input(&mut self, question: &str, default: &str) -> Option<String>;
    /// One of `options`, by its index; `default` when the person just presses enter. Without a
    /// menu of its own, a screen asks for the option's number.
    fn choose(&mut self, question: &str, options: &[&str], default: usize) -> Option<usize> {
        let listed: Vec<String> = options
            .iter()
            .enumerate()
            .map(|(i, o)| format!("  {}. {o}", i + 1))
            .collect();
        let question = format!("{question}\n{}", listed.join("\n"));
        let answer = self.input(&question, &(default + 1).to_string())?;
        let n = answer.trim().parse::<usize>().ok()?.checked_sub(1)?;
        (n < options.len()).then_some(n)
    }
    /// A line that is never shown back (a link code), from the terminal without echo, or from
    /// standard input without one.
    fn secret(&mut self, question: &str) -> Option<String> {
        crate::read_token(question).ok().filter(|s| !s.is_empty())
    }
    /// A page the person has to open (Wrangler's login): Wrangler opens the browser itself, so
    /// a screen only says where, for when it cannot.
    fn open_url(&mut self, url: &str) {
        self.note(&format!("Si el navegador no se abre, entra a: {url}"));
    }
    fn step(&mut self, step: &Step);
    /// A download of `label` starts (`total` bytes, when known): the returned function gets the
    /// bytes so far, many times a second.
    fn download(&mut self, label: &str, total: Option<u64>) -> Box<dyn Fn(u64) + '_>;
    fn note(&mut self, text: &str);
    /// The end: the agents where the memory is now, and whether something failed.
    fn done(&mut self, agents: &[AgentId], failed: bool);
}

/// One line per event on stdout, nothing drawn or redrawn: for no terminal (a pipe, a log), and for
/// `--yes`. Asked anything, it answers what was proposed, unless `asks`: then `confirm` and
/// `input` ask on the terminal (with `--yes` the flow asks only the cloud's question).
pub struct Plain {
    pub asks: bool,
}

impl Plain {
    fn line(text: &str) {
        crate::output::line(text);
    }
}

impl Screen for Plain {
    fn header(&mut self, version: &str) {
        Self::line(&format!("clio-memory {version}"));
    }

    fn machine(&mut self, os: &str, arch: &str) {
        Self::line(&format!("✓ Esta máquina · {os} {arch}"));
    }

    fn installed(&mut self, at: &Path) {
        Self::line(&format!("✓ clio-memory instalado · {}", at.display()));
    }

    fn choose_agents(&mut self, found: &[Found], _connected: &[AgentId]) -> Option<Vec<AgentId>> {
        Some(found.iter().map(|f| f.agent).collect())
    }

    fn choose_mode(&mut self, _split: &str) -> Option<Option<Mode>> {
        Some(None)
    }

    fn choose_model(
        &mut self,
        _options: &[ModelChoice],
        current: ModelChoice,
    ) -> Option<ModelChoice> {
        Some(current)
    }

    fn confirm(&mut self, question: &str, default: bool) -> Option<bool> {
        if !self.asks {
            return Some(default);
        }
        cliclack::confirm(question)
            .initial_value(default)
            .interact()
            .ok()
    }

    fn input(&mut self, question: &str, default: &str) -> Option<String> {
        if !self.asks {
            return Some(default.to_owned());
        }
        cliclack::input(question)
            .default_input(default)
            .interact()
            .ok()
    }

    fn choose(&mut self, question: &str, options: &[&str], default: usize) -> Option<usize> {
        if !self.asks {
            return Some(default);
        }
        let mut prompt = cliclack::select(question).initial_value(default);
        for (i, option) in options.iter().enumerate() {
            prompt = prompt.item(i, *option, "");
        }
        prompt.interact().ok()
    }

    fn step(&mut self, step: &Step) {
        let what = match step.agent {
            Some(agent) => agent.label(),
            None => step.what.as_str(),
        };
        // One line per event, even when a program's error took several.
        let one = |text: &str| text.lines().map(str::trim).collect::<Vec<_>>().join(" / ");
        Self::line(&match &step.outcome {
            Ok(detail) => format!("✓ {what} · {}", one(detail)),
            Err(why) => format!("✖ {what} · {}", one(why)),
        });
    }

    /// Nothing per tick: the model's step says how it ended.
    fn download(&mut self, _label: &str, _total: Option<u64>) -> Box<dyn Fn(u64) + '_> {
        Box::new(|_| {})
    }

    fn note(&mut self, text: &str) {
        Self::line(text);
    }

    fn done(&mut self, agents: &[AgentId], failed: bool) {
        if failed {
            Self::line("Algo no se pudo hacer (las líneas con ✖); lo demás quedó hecho.");
        }
        if agents.is_empty() {
            Self::line(
                "Listo. Ningún agente quedó conectado: cuando instales uno, corre `clio-memory setup`.",
            );
        } else {
            Self::line(&format!(
                "Listo. Abre {}: la memoria ya está ahí.",
                join_labels(agents)
            ));
        }
    }
}

/// Whether the flow asks: only with no `--yes` and a terminal on stderr. The one place this is
/// decided, so the screen and the flow agree.
pub fn interactive(yes: bool, terminal: bool) -> bool {
    !yes && terminal
}

/// `Claude Code`, `Claude Code y Codex`, `Claude Code, Codex y Gemini CLI`.
pub fn join_labels(agents: &[AgentId]) -> String {
    let labels: Vec<&str> = agents.iter().map(|a| a.label()).collect();
    match labels.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} y {last}", rest.join(", ")),
    }
}

/// How `agents` are going to be connected: `Claude Code y OpenCode por skill, sin proceso por
/// sesión; Codex por MCP`.
pub fn split(
    env: &Env,
    agents: &[AgentId],
    noted: &std::collections::BTreeMap<AgentId, Mode>,
) -> String {
    let by = |mode: Mode| -> Vec<AgentId> {
        agents
            .iter()
            .copied()
            .filter(|a| modes::resolve(env, None, noted, *a).0 == mode)
            .collect()
    };
    let (skill, mcp) = (by(Mode::Skill), by(Mode::Mcp));
    let mut parts = Vec::new();
    if !skill.is_empty() {
        parts.push(format!(
            "{} por skill, sin proceso por sesión",
            join_labels(&skill)
        ));
    }
    if !mcp.is_empty() {
        parts.push(format!("{} por MCP", join_labels(&mcp)));
    }
    parts.join("; ")
}

/// The line to add to the shell's startup file so `bin_dir` is on the `PATH`, or `None` when it
/// already is. `home` only makes the line shorter (`$HOME/.local/bin`); `shell` is `$SHELL`.
pub fn path_hint(bin_dir: &Path, home: &Path, path_env: &str, shell: &str) -> Option<String> {
    if std::env::split_paths(path_env).any(|p| p == bin_dir) {
        return None;
    }
    // `~` only expands outside quotes, so fish gets `~/` and the rest quoted when it has to be.
    let quoted = |p: &Path| {
        let text = p.display().to_string();
        if text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
        {
            text
        } else {
            format!("\"{text}\"")
        }
    };
    let (sh, fish) = match bin_dir.strip_prefix(home) {
        Ok(rel) => (
            format!("$HOME/{}", rel.display()),
            format!("~/{}", quoted(rel)),
        ),
        Err(_) => (bin_dir.display().to_string(), quoted(bin_dir)),
    };
    let export = |rc: &str| format!(r#"echo 'export PATH="{sh}:$PATH"' >> {rc}"#);
    Some(match shell.rsplit('/').next().unwrap_or(shell) {
        "zsh" => export("~/.zshrc"),
        "bash" => export("~/.bashrc"),
        "fish" => format!("fish_add_path {fish}"),
        _ => export("~/.profile"),
    })
}

/// Better models rank higher: Granite over potion over none.
fn rank(m: ModelChoice) -> u8 {
    match m {
        ModelChoice::None => 0,
        ModelChoice::Potion => 1,
        ModelChoice::Granite => 2,
    }
}

fn model_label(m: ModelChoice) -> &'static str {
    match m {
        ModelChoice::Granite => "Granite 311M",
        ModelChoice::Potion => "potion",
        ModelChoice::None => "ninguno",
    }
}

/// `1,3 GB`, `512 MB`: the size shown before deleting.
fn human(bytes: u64) -> String {
    let (n, unit) = match bytes {
        b if b >= 1_000_000_000 => (b as f64 / 1e9, "GB"),
        b if b >= 1_000_000 => (b as f64 / 1e6, "MB"),
        b => (b as f64 / 1e3, "KB"),
    };
    format!("{n:.1} {unit}").replace('.', ",")
}

/// The flow's own step (not an agent's).
fn step(what: &str, outcome: Result<String, String>) -> Step {
    Step {
        agent: None,
        what: what.to_owned(),
        outcome,
    }
}

/// The person cancelled a question: nothing more is done.
fn cancelled(screen: &mut dyn Screen) -> ExitCode {
    screen.note("Cancelado: no se cambió nada más.");
    ExitCode::from(1)
}

/// The whole of `setup`: what was chosen is done step by step, and one step that fails (an agent,
/// the model) leaves the others done and makes the exit code 1.
pub fn run(screen: &mut dyn Screen, env: &Env, args: SetupArgs) -> ExitCode {
    let asks = interactive(args.yes, args.terminal);
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    screen.header(env!("CARGO_PKG_VERSION"));
    let os_label = match os {
        "linux" => "Linux",
        "macos" => "macOS",
        other => other,
    };
    screen.machine(os_label, arch);
    if args.from_installer {
        screen.installed(&env.exe);
    }

    // The agents: the flag's, else (asked, or) every one found; without asking, a re-run (some
    // agent connected already) keeps the ones connected. An agent whose config is left but that
    // is no longer installed is not kept: there is nothing to connect.
    let found = detect(env);
    let before: Vec<AgentId> = connected(env)
        .into_iter()
        .filter(|a| found.iter().any(|f| f.agent == *a))
        .collect();
    let rerun = !before.is_empty();
    let mut exclusive = false;
    let agents: Vec<AgentId> = match &args.agents {
        Some(list) => list.clone(),
        None if args.all || (!asks && !rerun) => found.iter().map(|f| f.agent).collect(),
        None if !asks => {
            let left: Vec<AgentId> = found
                .iter()
                .map(|f| f.agent)
                .filter(|a| !before.contains(a))
                .collect();
            if !left.is_empty() {
                let keys: Vec<&str> = left.iter().map(|a| a.key()).collect();
                screen.note(&format!(
                    "Se queda lo conectado. También {} {}: `clio-memory setup --agents {}` {}.",
                    if left.len() > 1 { "están" } else { "está" },
                    join_labels(&left),
                    keys.join(","),
                    if left.len() > 1 {
                        "los conecta"
                    } else {
                        "lo conecta"
                    }
                ));
            }
            before.clone()
        }
        None => {
            let Some(chosen) = screen.choose_agents(&found, &before) else {
                return cancelled(screen);
            };
            let dropped: Vec<AgentId> = before
                .iter()
                .copied()
                .filter(|a| !chosen.contains(a))
                .collect();
            if !dropped.is_empty() {
                let question = format!("¿Desconecto {}?", join_labels(&dropped));
                match screen.confirm(&question, false) {
                    Some(yes) => exclusive = yes,
                    None => return cancelled(screen),
                }
            }
            chosen
        }
    };
    // The way: the flag's, else (asked, or) each one's as noted or by default.
    let mode = match args.mode {
        None if asks && !agents.is_empty() => {
            match screen.choose_mode(&split(env, &agents, &modes::load(&env.data))) {
                Some(mode) => mode,
                None => return cancelled(screen),
            }
        }
        mode => mode,
    };
    if found.is_empty() && args.agents.is_none() {
        screen.note(
            "No encontré ningún agente en esta máquina: el binario y el modelo sirven igual, y luego `clio-memory setup` los conecta.",
        );
    }

    // The model: the flag's, else (asked, or) the best one installed or the one recommended here.
    let best = installed_best(&env.home);
    let model = match args.model {
        Some(m) => m,
        // The one installed is kept; on a re-run with none, still none (nothing is downloaded
        // that was not asked for); on a first install, the one recommended here.
        None if !asks && best != ModelChoice::None => best,
        None if !asks && rerun => ModelChoice::None,
        None if !asks => default_choice(os, arch),
        None => {
            let mut options = Vec::new();
            if granite_available(os, arch) {
                options.push(ModelChoice::Granite);
            }
            options.extend([ModelChoice::Potion, ModelChoice::None]);
            let current = if best == ModelChoice::None {
                default_choice(os, arch)
            } else {
                best
            };
            match screen.choose_model(&options, current) {
                Some(m) => m,
                None => return cancelled(screen),
            }
        }
    };
    // A lesser model than the one installed deletes the better one, only when chosen on the
    // screen and confirmed: the loader always takes the best one there is.
    let mut removal = Vec::new();
    if asks && args.model.is_none() && rank(model) < rank(best) {
        let gone = to_remove(&env.home, model);
        if !gone.is_empty() {
            let size: u64 = gone.iter().map(|(_, n)| n).sum();
            let list: Vec<String> = gone.iter().map(|(p, _)| p.display().to_string()).collect();
            let question = format!(
                "¿Borro {} ({})? Los modelos de ~/.cache/clio-models también los usa Clio; si los necesita, se vuelven a bajar.",
                list.join(", "),
                human(size)
            );
            match screen.confirm(&question, false) {
                Some(true) => removal = gone,
                Some(false) => screen.note(&format!(
                    "Se queda {}: es el que se usa.",
                    model_label(best)
                )),
                None => return cancelled(screen),
            }
        }
    }

    // The instructions line: without asking, yes on a first install, and on a re-run as it is
    // (no line added to an agent that has none).
    let instructions = match args.instructions {
        Some(yes) => yes,
        None if !asks => !rerun,
        None if agents.is_empty() => true,
        None => {
            let files: Vec<String> = agents
                .iter()
                .map(|a| instructions_file(env, *a).display().to_string())
                .collect();
            screen.note(&format!("Archivos de instrucciones: {}", files.join(", ")));
            match screen.confirm(
                "¿Agrego una línea en el archivo de instrucciones de cada agente que apunte a la skill?",
                true,
            ) {
                Some(yes) => yes,
                None => return cancelled(screen),
            }
        }
    };

    // Everything is decided: now it is done.
    let mut failed = false;
    // With every agent unchecked and a yes, the selection is empty and still disconnects.
    if !agents.is_empty() || exclusive {
        let sel = Selection {
            agents,
            instructions,
            replace: args.replace,
            exclusive,
            mode,
        };
        let steps = {
            let cell = RefCell::new(&mut *screen);
            let ask = |q: &str| asks && cell.borrow_mut().confirm(q, false).unwrap_or(false);
            apply(env, &sel, &ask)
        };
        for s in &steps {
            failed |= s.outcome.is_err();
            screen.step(s);
        }
    }
    // The chosen model first, even under a better one that is going: the better one is deleted
    // only once the chosen one is in place, so a failed download never leaves the memory without.
    let mut installed = true;
    for s in model_steps(screen, &env.home, model, &args.curl, !removal.is_empty()) {
        // The judge is not the model: its failed download is a warning, never the exit code.
        if let ("juez", Err(e)) = (s.what.as_str(), &s.outcome) {
            screen.note(&format!(
                "Ojo: no se pudo bajar el juez ({e}); el próximo `clio-memory setup` lo intenta otra vez."
            ));
            continue;
        }
        installed &= s.outcome.is_ok();
        screen.step(&s);
    }
    failed |= !installed;
    if !installed && !removal.is_empty() {
        screen.note(&format!(
            "No se borró {}: el modelo elegido no quedó instalado.",
            model_label(best)
        ));
        removal.clear();
    }
    for (dir, size) in &removal {
        let s = step(
            "modelo",
            std::fs::remove_dir_all(dir)
                .map(|()| format!("borrado {} ({})", dir.display(), human(*size)))
                .map_err(|e| format!("{}: {e}", dir.display())),
        );
        failed |= s.outcome.is_err();
        screen.step(&s);
    }

    if args.from_installer {
        let bin_dir = env
            .bin_dir
            .clone()
            .unwrap_or_else(|| env.home.join(".local/bin"));
        let path_env = std::env::join_paths(&env.path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let shell = std::env::var("SHELL").unwrap_or_default();
        if let Some(line) = path_hint(&bin_dir, &env.home, &path_env, &shell) {
            screen.note(&format!(
                "{} no está en tu PATH. Para agregarla:\n  {line}\nMientras tanto: {} doctor",
                bin_dir.display(),
                env.exe.display()
            ));
        }
    }
    if let Some(other) = shadowing(env) {
        match take_away_shadow(env, &other) {
            Ok(said) => screen.note(&format!("{said}.")),
            Err(note) => screen.note(&format!("Ojo: {note}.")),
        }
    }
    // The last step: a daemon of an older version would keep serving its code.
    if let Some(data) = &args.data {
        match crate::stop_daemon(data) {
            Ok(true) => {
                screen.note("demonio anterior detenido: el próximo uso lanza el de esta versión")
            }
            Ok(false) => {}
            Err(e) => screen.note(&format!("Ojo: no se pudo detener el demonio: {e}.")),
        }
    }
    // The cloud's one question (also with `--yes`), or an older Worker brought up to date: last,
    // and whatever happens there, the exit code is the agents' and the model's.
    crate::cloud_flow::offer(screen, env, args.terminal);
    // Only the agents that are here: a config left by an uninstalled one opens nothing.
    let here: Vec<AgentId> = connected(env)
        .into_iter()
        .filter(|a| found.iter().any(|f| f.agent == *a))
        .collect();
    screen.done(&here, failed);
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Installs `model` unless one as good is already there (the loader takes the best one, so
/// nothing lesser is downloaded) or, with `force`, because the better one is about to be deleted.
/// Nothing is deleted here.
fn model_steps(
    screen: &mut dyn Screen,
    home: &Path,
    model: ModelChoice,
    curl: &Path,
    force: bool,
) -> Vec<Step> {
    let best = installed_best(home);
    let spec: &ModelSpec = match model {
        ModelChoice::Granite => &GRANITE,
        ModelChoice::Potion => &POTION,
        ModelChoice::None if best == ModelChoice::None || force => {
            return vec![step(
                "modelo",
                Ok("ninguno: la búsqueda será por texto".to_owned()),
            )];
        }
        ModelChoice::None => {
            return vec![step(
                "modelo",
                Ok(format!(
                    "{} sigue instalado y es el que se usa",
                    model_label(best)
                )),
            )];
        }
    };
    // A better one stays; the same one is brought up to date (an older Granite has the full
    // model, not the quantized one this version installs).
    let current = rank(best) > rank(model) || (best == model && up_to_date(home, best));
    let cell = RefCell::new(screen);
    // A download through `curl_get_watching`, its bytes on the screen. A failed one leaves its
    // partial file: `install_model` and `install_runtime` remove it.
    let watched = |label: &str, url: &str, total: Option<u64>, to: &Path| {
        let mut s = cell.borrow_mut();
        let tick = s.download(label, total);
        curl_get_watching(curl, url, to, &*tick)
    };
    let fetch_for = |label: &str, spec: &ModelSpec, name: &str, to: &Path| {
        let url = spec
            .url(name)
            .ok_or_else(|| format!("{name} no es un archivo del modelo"))?;
        let size = spec.files.iter().find(|f| f.local == name).map(|f| f.size);
        watched(&format!("{label} · {name}"), &url, size, to)
    };
    // Granite brings Temis, the judge, which runs on the same ONNX Runtime: only with that runtime
    // on disk. Its failure is its own step (`run` makes it a warning): the model stays installed.
    let judge = |steps: &mut Vec<Step>| {
        if model != ModelChoice::Granite || !runtime_library(home).is_file() {
            return;
        }
        let dest = home.join(TEMIS.dir);
        // As for the model: its files being there is enough, unless `force` (`install_model`
        // would hash 169 MB to know).
        if is_installed(home, &TEMIS) && !force {
            steps.push(step("juez", Ok(format!("{TEMIS_LABEL} ya está instalado"))));
            return;
        }
        steps.push(step(
            "juez",
            install_model(&dest, &TEMIS.pairs(), &|n: &str, to: &Path| {
                fetch_for(TEMIS_LABEL, &TEMIS, n, to)
            })
            .map(|_| format!("{TEMIS_LABEL} listo en {}", dest.display())),
        ));
    };
    if current && !force {
        let mut steps = vec![step(
            "modelo",
            Ok(format!("{} ya está instalado", model_label(best))),
        )];
        judge(&mut steps);
        return steps;
    }
    let label = model_label(model);
    let dest = home.join(spec.dir);
    let mut steps = vec![step(
        "modelo",
        install_model(&dest, &spec.pairs(), &|n: &str, to: &Path| {
            fetch_for(label, spec, n, to)
        })
        .map(|_| format!("{label} listo en {}", dest.display())),
    )];
    if model != ModelChoice::Granite || steps[0].outcome.is_err() {
        return steps;
    }
    // What Granite runs on: ONNX Runtime for the CPU.
    let runtime = runtime_here();
    if runtime.is_empty() {
        steps.push(step(
            "runtime",
            Err(
                "no hay ONNX Runtime publicado para este sistema: se usará potion o el texto"
                    .into(),
            ),
        ));
        return steps;
    }
    let root = home.join(RUNTIME_DIR);
    let fetch = |url: &str, to: &Path| {
        let name = url.rsplit('/').next().unwrap_or(url);
        watched(name, url, None, to)
    };
    let installed = install_runtime(&root, &runtime, &fetch, &tar_unpack);
    let ok = installed.is_ok();
    steps.push(step(
        "runtime",
        installed.map(|_| format!("listo en {} (procesador)", root.display())),
    ));
    // Only once Granite runs: the judge, and what an older version left (the full model, CUDA's
    // libraries) goes.
    if ok {
        judge(&mut steps);
        let removed = remove_obsolete(home);
        if !removed.is_empty() {
            let failed = removed.iter().any(|r| r.starts_with("no se pudo"));
            let text = removed.join("; ");
            steps.push(step("limpieza", if failed { Err(text) } else { Ok(text) }));
        }
    }
    steps
}

// Unix only: the programs these tests fake are `sh` scripts.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn path_hint_cases() {
        let home = Path::new("/home/ana");
        let bin = Path::new("/home/ana/.local/bin");
        let path = "/usr/bin:/bin";
        let export = |rc: &str| format!(r#"echo 'export PATH="$HOME/.local/bin:$PATH"' >> {rc}"#);
        assert_eq!(
            path_hint(bin, home, path, "/bin/zsh"),
            Some(export("~/.zshrc"))
        );
        assert_eq!(
            path_hint(bin, home, path, "/usr/bin/bash"),
            Some(export("~/.bashrc"))
        );
        assert_eq!(
            path_hint(bin, home, path, "/usr/bin/fish"),
            Some("fish_add_path ~/.local/bin".to_owned())
        );
        assert_eq!(
            path_hint(bin, home, path, "/bin/dash"),
            Some(export("~/.profile"))
        );
        assert_eq!(path_hint(bin, home, path, ""), Some(export("~/.profile")));
        assert_eq!(
            path_hint(bin, home, "/usr/bin:/home/ana/.local/bin:/bin", "/bin/zsh"),
            None
        );
        assert_eq!(
            path_hint(bin, home, "/home/ana/.local/bin/", "/bin/zsh"),
            None
        );
        // `$CLIO_MEMORY_BIN_DIR` outside the home: the whole path, quoted when it has to be.
        assert_eq!(
            path_hint(Path::new("/opt/clio/bin"), home, path, "/usr/bin/fish"),
            Some("fish_add_path /opt/clio/bin".to_owned())
        );
        assert_eq!(
            path_hint(Path::new("/opt/my dir"), home, path, "/usr/bin/fish"),
            Some(r#"fish_add_path "/opt/my dir""#.to_owned())
        );
        assert_eq!(
            path_hint(Path::new("/home/ana/my bin"), home, path, "fish"),
            Some(r#"fish_add_path ~/"my bin""#.to_owned())
        );
        assert_eq!(
            path_hint(Path::new("/opt/my dir"), home, path, "/bin/zsh"),
            Some(r#"echo 'export PATH="/opt/my dir:$PATH"' >> ~/.zshrc"#.to_owned())
        );
    }

    #[test]
    fn labels_are_joined_with_commas_and_y() {
        use AgentId::{ClaudeCode, Codex, Gemini};
        assert_eq!(join_labels(&[Codex]), "Codex");
        assert_eq!(join_labels(&[Codex, Gemini]), "Codex y Gemini CLI");
        assert_eq!(
            join_labels(&[ClaudeCode, Codex, Gemini]),
            "Claude Code, Codex y Gemini CLI"
        );
    }

    #[test]
    fn interactive_needs_a_terminal_and_no_yes() {
        assert!(interactive(false, true));
        assert!(!interactive(true, true));
        assert!(!interactive(false, false));
        assert!(!interactive(true, false));
    }

    #[test]
    fn plain_never_asks_and_proposes_what_it_was_given() {
        let mut p = Plain { asks: false };
        assert_eq!(p.input("¿?", "portatil"), Some("portatil".to_owned()));
        assert_eq!(p.confirm("¿?", false), Some(false));
        assert_eq!(p.confirm("¿?", true), Some(true));
        assert_eq!(
            p.choose_model(&[ModelChoice::Potion], ModelChoice::Potion),
            Some(ModelChoice::Potion)
        );
    }

    // ---- the interactive flow, driven by a scripted screen ----

    use clio_memory::setup::agents::Env;
    use clio_memory::setup::plan::connected;

    type Hook = Box<dyn FnMut(&str)>;

    /// Answers from a script and keeps what it was shown.
    #[derive(Default)]
    struct Script {
        agents: Vec<AgentId>,
        model: Option<ModelChoice>,
        /// The answer to `choose_mode`, and what it was shown.
        mode: Option<Mode>,
        split: Option<String>,
        /// The answers to `confirm`, in order; a question past them fails the test.
        answers: Vec<bool>,
        asked: Vec<String>,
        steps: Vec<Step>,
        notes: Vec<String>,
        done: Option<Vec<AgentId>>,
        /// Runs at each `confirm`, with its question, before it is answered.
        on_confirm: Option<Hook>,
        /// The answers to `input`, in order; past them, its default.
        inputs: Vec<String>,
        /// The menus shown by `choose`, answered by number from `inputs`.
        chosen: Vec<String>,
        /// The answer to `secret` (the link code), once; past it, a cancel.
        secret: Option<String>,
    }

    impl Screen for Script {
        fn header(&mut self, _: &str) {}
        fn machine(&mut self, _: &str, _: &str) {}
        fn installed(&mut self, _: &Path) {}
        fn choose_agents(&mut self, _: &[Found], _: &[AgentId]) -> Option<Vec<AgentId>> {
            Some(self.agents.clone())
        }
        fn choose_mode(&mut self, split: &str) -> Option<Option<Mode>> {
            self.split = Some(split.to_owned());
            Some(self.mode)
        }
        fn choose_model(&mut self, _: &[ModelChoice], current: ModelChoice) -> Option<ModelChoice> {
            Some(self.model.unwrap_or(current))
        }
        fn confirm(&mut self, question: &str, _: bool) -> Option<bool> {
            assert!(
                self.asked.len() < self.answers.len(),
                "unexpected question: {question}"
            );
            if let Some(hook) = self.on_confirm.as_mut() {
                hook(question);
            }
            self.asked.push(question.to_owned());
            Some(self.answers[self.asked.len() - 1])
        }
        fn input(&mut self, _: &str, default: &str) -> Option<String> {
            if self.inputs.is_empty() {
                return Some(default.to_owned());
            }
            Some(self.inputs.remove(0))
        }
        fn choose(&mut self, question: &str, options: &[&str], default: usize) -> Option<usize> {
            self.chosen.push(question.to_owned());
            let n: usize = self
                .input(question, &(default + 1).to_string())?
                .parse()
                .ok()?;
            (1..=options.len()).contains(&n).then(|| n - 1)
        }
        fn secret(&mut self, _: &str) -> Option<String> {
            self.secret.take()
        }
        fn step(&mut self, step: &Step) {
            self.steps.push(step.clone());
        }
        fn download(&mut self, _: &str, _: Option<u64>) -> Box<dyn Fn(u64) + '_> {
            Box::new(|_| {})
        }
        fn note(&mut self, text: &str) {
            self.notes.push(text.to_owned());
        }
        fn done(&mut self, agents: &[AgentId], _: bool) {
            self.done = Some(agents.to_vec());
        }
    }

    fn no_service(_: &[&str]) -> Result<(), String> {
        Ok(())
    }

    /// A home where OpenCode and Antigravity are found (by their folders), and nothing runs: no
    /// program on the `PATH`, the service manager a no-op.
    fn home() -> (tempfile::TempDir, Env<'static>) {
        let t = tempfile::tempdir().expect("temp dir");
        let home = t.path().join("home");
        for d in [".config/opencode", ".gemini/config"] {
            std::fs::create_dir_all(home.join(d)).expect("folder");
        }
        // This binary is the `clio-memory` on the PATH, as the skill way needs.
        let exe = t.path().join("bin/clio-memory");
        std::fs::create_dir_all(t.path().join("bin")).expect("folder");
        std::fs::write(&exe, "#!/bin/sh\n").expect("exe");
        std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("mode");
        let env = Env {
            home,
            data: t.path().join("data"),
            path: vec![t.path().join("bin")],
            exe,
            codex_home: None,
            claude: None,
            bin_dir: None,
            service: &no_service,
        };
        // the cloud's question was answered: the tests of the agents and the model see no more
        clio_memory::cloud::decline(&env.data).expect("cloud.json");
        (t, env)
    }

    /// `run` in a terminal (no `--yes`), downloading with `curl`.
    fn ask(script: &mut Script, env: &Env, curl: &Path) {
        let args = SetupArgs {
            terminal: true,
            curl: curl.to_path_buf(),
            ..SetupArgs::default()
        };
        run(script, env, args);
    }

    /// OpenCode and Antigravity connected through the flow itself, with no model.
    fn both_connected(env: &Env) {
        let mut first = Script {
            agents: vec![AgentId::OpenCode, AgentId::Antigravity],
            model: Some(ModelChoice::None),
            answers: vec![true],
            ..Script::default()
        };
        ask(&mut first, env, Path::new("/nonexistent/curl"));
        assert_eq!(
            connected(env),
            [AgentId::OpenCode, AgentId::Antigravity],
            "{:?}",
            first.steps
        );
    }

    #[test]
    fn unchecking_every_agent_and_saying_yes_disconnects_them() {
        let (_t, env) = home();
        both_connected(&env);
        let mut s = Script {
            model: Some(ModelChoice::None),
            answers: vec![true],
            ..Script::default()
        };
        ask(&mut s, &env, Path::new("/nonexistent/curl"));
        assert_eq!(s.asked, ["¿Desconecto OpenCode y Antigravity?"]);
        assert_eq!(connected(&env), [], "{:?}", s.steps);
        assert_eq!(s.done, Some(vec![]));
        assert!(s.steps.iter().all(|st| st.outcome.is_ok()), "{:?}", s.steps);
    }

    #[test]
    fn unchecking_every_agent_and_saying_no_disconnects_nothing() {
        let (_t, env) = home();
        both_connected(&env);
        let mut s = Script {
            model: Some(ModelChoice::None),
            answers: vec![false],
            ..Script::default()
        };
        ask(&mut s, &env, Path::new("/nonexistent/curl"));
        assert_eq!(s.asked, ["¿Desconecto OpenCode y Antigravity?"]);
        let both = vec![AgentId::OpenCode, AgentId::Antigravity];
        assert_eq!(connected(&env), both);
        assert_eq!(s.done, Some(both));
    }

    // After the agents, the split it is going to apply; «Todos por MCP» connects OpenCode (by
    // skill by default) by its server.
    #[test]
    fn the_split_is_shown_and_all_by_mcp_is_taken() {
        let (_t, env) = home();
        let mut s = Script {
            agents: vec![AgentId::OpenCode, AgentId::Antigravity],
            model: Some(ModelChoice::None),
            mode: Some(Mode::Mcp),
            answers: vec![true],
            ..Script::default()
        };
        ask(&mut s, &env, Path::new("/nonexistent/curl"));
        assert_eq!(
            s.split.as_deref(),
            Some("OpenCode por skill, sin proceso por sesión; Antigravity por MCP")
        );
        let noted = modes::load(&env.data);
        assert_eq!(
            noted.get(&AgentId::OpenCode),
            Some(&Mode::Mcp),
            "{:?}",
            s.steps
        );
        let config = std::fs::read_to_string(env.home.join(".config/opencode/opencode.json"))
            .expect("opencode.json");
        assert!(config.contains("\"mcp\""), "{config}");
    }

    #[test]
    fn the_split_names_each_way() {
        use AgentId::{ClaudeCode, Codex, OpenCode};
        let (_t, env) = home();
        let mut noted = std::collections::BTreeMap::new();
        assert_eq!(
            split(&env, &[ClaudeCode, OpenCode, Codex], &noted),
            "Claude Code y OpenCode por skill, sin proceso por sesión; Codex por MCP"
        );
        // Without `clio-memory` on the PATH the default by skill is MCP, as `apply` does it.
        let off = Env {
            path: Vec::new(),
            ..home().1
        };
        assert_eq!(
            split(&off, &[ClaudeCode, OpenCode], &noted),
            "Claude Code y OpenCode por MCP"
        );
        noted.insert(ClaudeCode, Mode::Mcp);
        assert_eq!(
            split(&env, &[ClaudeCode, Codex], &noted),
            "Claude Code y Codex por MCP"
        );
    }

    /// Granite's files, as `installed_best` sees them.
    fn granite_installed(env: &Env) -> PathBuf {
        let dir = env.home.join(GRANITE.dir);
        std::fs::create_dir_all(&dir).expect("folder");
        for f in GRANITE.files {
            std::fs::write(dir.join(f.local), "pesos").expect("file");
        }
        dir
    }

    /// A `curl` that writes part of the file and fails, logging each call to `<dir>/curl.log`.
    fn failing_curl(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let curl = dir.join("curl");
        std::fs::write(
            &curl,
            format!(
                "#!/bin/sh\necho \"$@\" >> '{}'\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && printf partial > \"$2\"; shift; done\nexit 56\n",
                dir.join("curl.log").display()
            ),
        )
        .expect("curl");
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).expect("mode");
        curl
    }

    #[test]
    fn a_lesser_model_and_a_no_deletes_nothing_and_downloads_nothing() {
        let (t, env) = home();
        let granite = granite_installed(&env);
        let curl = failing_curl(t.path());
        let mut s = Script {
            model: Some(ModelChoice::Potion),
            answers: vec![false],
            ..Script::default()
        };
        ask(&mut s, &env, &curl);
        assert_eq!(s.asked.len(), 1);
        assert!(s.asked[0].starts_with("¿Borro "), "{:?}", s.asked);
        assert!(s.asked[0].contains("también los usa Clio"), "{:?}", s.asked);
        assert!(granite.join("model_quint8_avx2.onnx").is_file());
        assert!(!t.path().join("curl.log").exists(), "{:?}", s.steps);
        assert!(s.steps.iter().all(|st| st.outcome.is_ok()), "{:?}", s.steps);
    }

    // The chosen model is installed before the better one goes: a failed download keeps Granite.
    #[test]
    fn a_lesser_model_that_fails_to_download_keeps_the_better_one() {
        let (t, env) = home();
        let granite = granite_installed(&env);
        let curl = failing_curl(t.path());
        let mut s = Script {
            model: Some(ModelChoice::Potion),
            answers: vec![true],
            ..Script::default()
        };
        ask(&mut s, &env, &curl);
        assert!(t.path().join("curl.log").is_file(), "{:?}", s.steps);
        assert!(
            granite.join("model_quint8_avx2.onnx").is_file(),
            "{:?}",
            s.steps
        );
        assert!(
            s.steps
                .iter()
                .any(|st| st.what == "modelo" && st.outcome.is_err()),
            "{:?}",
            s.steps
        );
    }

    #[test]
    fn no_model_and_a_yes_deletes_the_installed_one() {
        let (t, env) = home();
        let granite = granite_installed(&env);
        let mut s = Script {
            model: Some(ModelChoice::None),
            answers: vec![true],
            ..Script::default()
        };
        ask(&mut s, &env, &failing_curl(t.path()));
        assert!(!granite.exists(), "{:?}", s.steps);
        assert!(!t.path().join("curl.log").exists());
        assert!(s.steps.iter().all(|st| st.outcome.is_ok()), "{:?}", s.steps);
    }

    /// The runtime's library where `setup model` leaves it (its content is never loaded here).
    fn runtime_installed(env: &Env) {
        let lib = clio_memory::setup::runtime_library(&env.home);
        std::fs::create_dir_all(lib.parent().expect("lib folder")).expect("folder");
        std::fs::write(lib, "lib").expect("lib");
    }

    // Granite brings the judge, even when Granite was there already; its failed download is an
    // "Ojo" note, not a failed step: the exit code stays 0 (`setup` and `update` alike).
    #[test]
    fn granite_brings_the_judge_even_when_already_installed() {
        let (t, env) = home();
        granite_installed(&env);
        runtime_installed(&env);
        let mut s = Script {
            model: Some(ModelChoice::Granite),
            ..Script::default()
        };
        let args = SetupArgs {
            terminal: true,
            curl: failing_curl(t.path()),
            ..SetupArgs::default()
        };
        let code = run(&mut s, &env, args);
        let log = std::fs::read_to_string(t.path().join("curl.log")).expect("curl.log");
        assert!(log.contains("decisor.int8.onnx"), "{log}");
        assert!(s.steps.iter().all(|st| st.what != "juez"), "{:?}", s.steps);
        assert!(s.steps.iter().all(|st| st.outcome.is_ok()), "{:?}", s.steps);
        assert!(
            s.notes
                .iter()
                .any(|n| n.starts_with("Ojo: no se pudo bajar el juez (")),
            "{:?}",
            s.notes
        );
        assert_eq!(format!("{code:?}"), format!("{:?}", ExitCode::SUCCESS));
    }

    // A home with the Temis of before (every file there) gets this version's: `is_installed` looks
    // at the files' presence, so each version has its own folder. The old one stays whole.
    #[test]
    fn an_older_judge_is_brought_up_to_date() {
        let (t, env) = home();
        granite_installed(&env);
        runtime_installed(&env);
        let old = env.home.join(clio_memory::setup::TEMIS_BEFORE_DIR);
        std::fs::create_dir_all(&old).expect("folder");
        for f in TEMIS.files {
            std::fs::write(old.join(f.local), "0.2.0").expect("file");
        }
        let mut s = Script {
            model: Some(ModelChoice::Granite),
            ..Script::default()
        };
        ask(&mut s, &env, &failing_curl(t.path()));
        let log = std::fs::read_to_string(t.path().join("curl.log")).expect("curl.log");
        let url = TEMIS.url("decisor.int8.onnx").expect("url");
        assert!(url.ends_with("/temis.int8.onnx"), "{url}");
        assert!(log.contains(&url), "{log}");
        for f in TEMIS.files {
            assert_eq!(std::fs::read(old.join(f.local)).expect("old"), b"0.2.0");
        }
        // The cut download left nothing: the next `setup` tries again.
        let new = std::fs::read_dir(env.home.join(TEMIS.dir)).expect("new folder");
        assert_eq!(new.count(), 0);
    }

    // No runtime on disk (its install failed, or none is published here): Temis could not run, so
    // it is not downloaded.
    #[test]
    fn no_runtime_brings_no_judge() {
        let (t, env) = home();
        granite_installed(&env);
        let mut s = Script {
            model: Some(ModelChoice::Granite),
            ..Script::default()
        };
        ask(&mut s, &env, &failing_curl(t.path()));
        assert!(!t.path().join("curl.log").exists(), "{:?}", s.steps);
        assert!(s.steps.iter().all(|st| st.what != "juez"), "{:?}", s.steps);
    }

    #[test]
    fn the_static_model_brings_no_judge() {
        let (t, env) = home();
        runtime_installed(&env);
        let mut s = Script {
            model: Some(ModelChoice::Potion),
            answers: vec![true],
            ..Script::default()
        };
        ask(&mut s, &env, &failing_curl(t.path()));
        assert!(s.steps.iter().all(|st| st.what != "juez"), "{:?}", s.steps);
    }

    // ---- the cloud's question ----

    use clio_memory::cloud::{self, Answer};

    /// `run` with no model, `--yes` and a terminal as given; whether it ended well.
    fn cloud_run(s: &mut Script, env: &Env, yes: bool, terminal: bool) -> bool {
        let args = SetupArgs {
            yes,
            terminal,
            model: Some(ModelChoice::None),
            curl: "/nonexistent/curl".into(),
            ..SetupArgs::default()
        };
        format!("{:?}", run(s, env, args)) == format!("{:?}", ExitCode::SUCCESS)
    }

    /// A home whose cloud was never asked about.
    fn unasked() -> (tempfile::TempDir, Env<'static>) {
        let (t, env) = home();
        std::fs::remove_file(cloud::config_path(&env.data)).expect("cloud.json");
        (t, env)
    }

    #[test]
    fn the_question_is_asked_once_even_with_yes() {
        let (_t, env) = unasked();
        // its default is no
        let mut s = Script::default();
        assert!(cloud_run(&mut s, &env, true, true), "{:?}", s.steps);
        assert_eq!(s.chosen, [crate::cloud_flow::QUESTION]);
        assert_eq!(cloud::load(&env.data), Ok(Answer::No));
        let mut again = Script::default();
        assert!(cloud_run(&mut again, &env, true, true));
        assert!(again.chosen.is_empty(), "{:?}", again.chosen);
    }

    #[test]
    fn without_a_terminal_nothing_is_asked() {
        let (_t, env) = unasked();
        for yes in [false, true] {
            let mut s = Script::default();
            assert!(cloud_run(&mut s, &env, yes, false));
            assert!(s.asked.is_empty(), "{:?}", s.asked);
        }
        assert_eq!(cloud::load(&env.data), Ok(Answer::Unasked));
    }

    #[test]
    fn an_unreadable_cloud_json_is_said_and_nothing_is_asked() {
        let (_t, env) = unasked();
        std::fs::write(cloud::config_path(&env.data), "{").expect("write");
        let mut s = Script::default();
        assert!(cloud_run(&mut s, &env, true, true), "{:?}", s.steps);
        assert!(s.asked.is_empty(), "{:?}", s.asked);
        assert!(
            s.steps
                .iter()
                .any(|st| st.what == "nube" && st.outcome.is_err()),
            "{:?}",
            s.steps
        );
    }

    // The PATH of `home()` has only clio-memory: the cloud's step says how, and setup ends well.
    #[test]
    fn without_wrangler_or_npx_it_says_how_and_the_rest_goes_on() {
        let (_t, env) = unasked();
        let mut s = Script {
            inputs: vec!["1".into()],
            ..Script::default()
        };
        assert!(cloud_run(&mut s, &env, true, true), "{:?}", s.steps);
        let wrangler = s
            .steps
            .iter()
            .find(|st| st.what == "Wrangler")
            .expect("the Wrangler step");
        assert!(
            wrangler.outcome.as_ref().is_err_and(|e| e.contains("Node")),
            "{wrangler:?}"
        );
        assert!(s.done.is_some());
        // nothing was kept: the next setup asks again
        assert_eq!(cloud::load(&env.data), Ok(Answer::Unasked));
    }

    use crate::test_fakes as fakes;

    // `update` in a terminal: an older Worker is deployed again with the same token, once; the
    // version it answered with is noted, so the next run asks nothing and deploys nothing.
    #[test]
    fn offer_brings_an_old_worker_up_to_date_once() {
        let (t, env) = home();
        let bin = t.path().join("bin");
        fakes::fake_wrangler(
            &bin,
            fakes::WranglerOpts {
                session: true,
                database: true,
                // a connected device always is its cloud's writer
                writer: Some("portatil"),
                ..fakes::WranglerOpts::default()
            },
        );
        // older until the fake wrangler deployed
        let b = bin.display();
        fakes::fake_cloud_curl(
            &bin,
            &format!("[ -f '{b}/deployed.jsonc' ] || worker_version=0"),
        );
        let cfg = cloud::Config {
            url: fakes::FAKE_WORKER_URL.into(),
            token: "ab".repeat(32),
            device: "portatil".into(),
            account: None,
            hive: false,
        };
        cloud::save(&env.data, &cfg).expect("cloud.json");
        let deploys = || {
            fakes::calls(&bin, "wrangler")
                .iter()
                .filter(|c| c.first().is_some_and(|a| a == "deploy"))
                .count()
        };

        let mut s = Script::default();
        assert!(cloud_run(&mut s, &env, true, true), "{:?}", s.steps);
        assert_eq!(deploys(), 1, "{:?}", s.steps);
        assert!(s.asked.is_empty(), "{:?}", s.asked);
        assert_eq!(
            std::fs::read_to_string(bin.join("secret"))
                .expect("secret")
                .trim(),
            cfg.token
        );
        assert_eq!(cloud::load(&env.data), Ok(Answer::Yes(cfg)));
        assert_eq!(
            cloud::state(&env.data).worker_version,
            Some(cloud::WORKER_VERSION)
        );

        let mut again = Script::default();
        assert!(cloud_run(&mut again, &env, true, true));
        assert_eq!(deploys(), 1, "{:?}", again.steps);
        assert!(
            again.steps.iter().all(|st| st.what != "Worker"),
            "{:?}",
            again.steps
        );
        assert!(
            again.notes.iter().all(|n| !n.contains("Worker")),
            "{:?}",
            again.notes
        );
    }

    /// A session that sees two Cloudflare accounts, and a Worker that answers.
    fn two_accounts() -> (tempfile::TempDir, Env<'static>, PathBuf) {
        let (t, env) = unasked();
        let bin = t.path().join("bin");
        fakes::fake_wrangler(
            &bin,
            fakes::WranglerOpts {
                session: true,
                accounts: true,
                ..fakes::WranglerOpts::default()
            },
        );
        // older until the fake wrangler deployed
        let b = bin.display();
        fakes::fake_cloud_curl(
            &bin,
            &format!("[ -f '{b}/deployed.jsonc' ] || worker_version=0"),
        );
        (t, env, bin)
    }

    // Wrangler cannot choose an account without a terminal: the person chooses, and every call
    // after `whoami` runs in that one.
    #[test]
    fn with_two_accounts_the_chosen_one_gets_the_cloud() {
        let (_t, env, bin) = two_accounts();
        let mut s = Script {
            // the cloud's question first (with my account, as Wrangler has a session), then the
            // account, then making it there (that account has no cloud yet)
            inputs: vec!["1".into(), "2".into(), "1".into()],
            ..Script::default()
        };
        cloud_run(&mut s, &env, false, true);
        // the accounts are a menu of their own, after the cloud's question
        assert_eq!(s.chosen.len(), 3, "{:?}", s.chosen);
        assert_eq!(
            crate::cloud_flow::key_of(&s.chosen[1]),
            Some("cloud.account")
        );
        assert_eq!(
            crate::cloud_flow::key_of(&s.chosen[2]),
            Some("cloud.no_cloud_here")
        );
        let cuenta = s
            .steps
            .iter()
            .find(|st| st.what == "cuenta")
            .expect("cuenta");
        assert_eq!(cuenta.outcome, Ok("Cuenta B".into()));
        assert!(
            matches!(cloud::load(&env.data), Ok(Answer::Yes(_))),
            "{:?}",
            s.steps
        );
        let used = std::fs::read_to_string(bin.join("account")).expect("account");
        assert!(
            !used.is_empty()
                && used
                    .lines()
                    .all(|l| l == "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            "{used}"
        );
    }

    // The account chosen once is kept: a deploy again (a newer Worker) runs there and asks nothing.
    #[test]
    fn the_chosen_account_is_kept_for_the_next_deploy() {
        let (_t, env, bin) = two_accounts();
        let mut s = Script {
            // the cloud's question first (create), then the account
            inputs: vec!["1".into(), "2".into()],
            ..Script::default()
        };
        cloud_run(&mut s, &env, false, true);
        let Ok(Answer::Yes(cfg)) = cloud::load(&env.data) else {
            panic!("{:?}", s.steps)
        };
        assert_eq!(
            cfg.account.as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        // a newer Worker to deploy, and a clean record of the account each call ran in
        for f in ["account", "deployed.jsonc"] {
            std::fs::remove_file(bin.join(f)).expect(f);
        }
        // a connected device always is its cloud's writer
        std::fs::write(bin.join("writer"), &cfg.device).expect("writer");

        let mut again = Script::default();
        assert!(
            crate::cloud_flow::connect(&mut again, &env).is_ok(),
            "{:?}",
            again.steps
        );
        assert!(
            again.notes.iter().all(|n| !n.contains("cuentas")),
            "{:?}",
            again.notes
        );
        let used = std::fs::read_to_string(bin.join("account")).expect("account");
        assert!(
            !used.is_empty()
                && used
                    .lines()
                    .all(|l| l == "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            "{used}"
        );
    }

    #[test]
    fn with_two_accounts_and_no_choice_nothing_is_created() {
        let (_t, env, bin) = two_accounts();
        let mut s = Script {
            // create, then the account's menu cancelled (no option 0)
            inputs: vec!["1".into(), "0".into()],
            ..Script::default()
        };
        cloud_run(&mut s, &env, false, true);
        let cuenta = s
            .steps
            .iter()
            .find(|st| st.what == "cuenta")
            .expect("cuenta");
        assert!(
            cuenta
                .outcome
                .as_ref()
                .is_err_and(|e| e.contains("CLOUDFLARE_ACCOUNT_ID")),
            "{cuenta:?}"
        );
        assert!(!bin.join("account").exists());
        // Only reads: whoami, and the `d1 list` whose refusal names the accounts.
        let calls = fakes::calls(&bin, "wrangler");
        assert!(
            calls
                .iter()
                .all(|c| c[0] == "whoami" || c[..2] == ["d1", "list"]),
            "{calls:?}"
        );
    }

    /// Built at run time so no key-shaped literal sits in the repository.
    fn key() -> String {
        format!("AKIA{}", "ABCDEFGHIJKLMNOP")
    }

    /// The device that writes to a dev cloud, named `writer`, with a memory of its own.
    struct DeviceA {
        engine: clio_memory::Engine,
        scope: clio_memory::ScopeId,
        ana: clio_memory::ActorId,
        db: PathBuf,
        cfg: cloud::Config,
    }

    impl DeviceA {
        fn new(dir: &Path, dev: &fakes::DevCloud, writer: &str) -> Self {
            use clio_memory::{ActorKind, Engine, OpenMode, Quota};
            let db = dir.join("memory.db");
            let engine = Engine::open(
                &db,
                OpenMode::ReadWrite,
                std::sync::Arc::new(clio_memory::SystemClock),
            )
            .expect("engine");
            let scope = engine.create_scope("main", "es").expect("scope");
            let ana = engine
                .register_actor("ana", ActorKind::Person, Quota::default())
                .expect("actor");
            let cfg = cloud::Config {
                url: dev.url.clone(),
                token: dev.token.clone(),
                device: writer.into(),
                account: None,
                hive: false,
            };
            cloud::save(dir, &cfg).expect("cloud.json");
            DeviceA {
                engine,
                scope,
                ana,
                db,
                cfg,
            }
        }

        fn note(&self, content: &str, title: Option<&str>) -> clio_memory::MemoryId {
            self.engine
                .propose(clio_memory::Proposal {
                    scope: self.scope,
                    actor: self.ana,
                    kind: clio_memory::MemoryType::Semantic,
                    content: content.into(),
                    topic_key: None,
                    origin: clio_memory::Origin::User,
                    session: None,
                    episode: None,
                    source: None,
                    valid_from: None,
                    valid_to: None,
                    title: title.map(str::to_owned),
                    category: None,
                    channel: None,
                })
                .expect("propose")
                .memory
        }

        /// Written before today's detector: `MARCA` becomes a key in every text behind the
        /// engine's back, then everything goes up.
        fn plant_and_sync(&self) {
            let conn = rusqlite::Connection::open(&self.db).expect("sqlite");
            for sql in [
                "UPDATE operations SET changes = replace(changes, 'MARCA', ?1), reason = replace(reason, 'MARCA', ?1)",
                "UPDATE memories SET content = replace(content, 'MARCA', ?1)",
            ] {
                conn.execute(sql, [key()]).expect("update");
            }
            assert!(matches!(
                cloud::sync_default(self.db.parent().expect("dir"), 30),
                cloud::Pass::Uploaded { .. }
            ));
        }

        fn dump(&self, table: &str) -> String {
            let call = cloud::http::curl_call("curl".into(), 30);
            call(&self.cfg, "GET", &format!("/__dump/{table}"), None)
                .expect("dump")
                .1
        }
    }

    fn restored_engine(env: &Env) -> clio_memory::Engine {
        clio_memory::Engine::open(
            &env.data.join("memory.db"),
            clio_memory::OpenMode::ReadOnly,
            std::sync::Arc::new(clio_memory::SystemClock),
        )
        .expect("restored")
    }

    // `setup cloud` with nothing else, on a device without a cloud: the menu's second option takes
    // the code and brings the cloud's memory, with no flag to know.
    #[test]
    fn the_menus_join_brings_the_clouds_memory() {
        let Some(dev) = fakes::dev_cloud() else {
            return;
        };
        let a_dir = tempfile::tempdir().expect("temp dir");
        let a = DeviceA::new(a_dir.path(), &dev, "portatil");
        let kept = a.note("una nota", None);
        assert!(matches!(
            cloud::sync_default(a_dir.path(), 30),
            cloud::Pass::Uploaded { .. }
        ));
        let (_t, env) = home();
        let mut s = Script {
            answers: vec![false],
            inputs: vec!["2".into()],
            ..Script::default()
        };
        let joined = {
            s.secret = Some(cloud::link(&a.cfg));
            crate::cloud_flow::guided(&mut s, &env)
        }
        .unwrap_or_else(|e| panic!("{e}: {:?}", s.steps));
        assert_eq!(joined.url, a.cfg.url);
        assert!(restored_engine(&env).get(kept).is_ok());
        // how to get the code is said before it is asked for
        assert!(
            s.notes.iter().any(|n| n.contains("clio-memory cloud link")),
            "{:?}",
            s.notes
        );
    }

    // `setup cloud --restore` saying yes to both questions, on a machine named like the device
    // that writes: the restored one takes another name, the secret stays out here, and the pass
    // after the take-over purges it in the cloud too.
    #[test]
    fn a_restore_without_the_secrets_takes_over_and_purges_them_up_there() {
        let Some(dev) = fakes::dev_cloud() else {
            return;
        };
        let a_dir = tempfile::tempdir().expect("temp dir");
        let writer = cloud::device_name(&crate::cloud_flow::hostname());
        let a = DeviceA::new(a_dir.path(), &dev, &writer);
        let clean = a.note("una nota limpia", None);
        let tainted = a.note(
            "la clave vieja MARCA del servidor",
            Some("credencial vieja"),
        );
        a.plant_and_sync();

        let (_t, env) = home();
        let mut s = Script {
            answers: vec![true, true],
            ..Script::default()
        };
        let restored = crate::cloud_flow::restore(&mut s, &env, || Ok(cloud::link(&a.cfg)), true)
            .unwrap_or_else(|e| panic!("{e}: {:?}", s.steps));
        // a long hostname (macOS runners) is shortened before its `-2`
        assert!(
            restored.device != writer
                && restored.device.ends_with("-2")
                && writer.starts_with(restored.device.trim_end_matches("-2")),
            "{} beside {writer}",
            restored.device
        );
        assert_eq!(cloud::load(&env.data), Ok(Answer::Yes(restored.clone())));
        assert_eq!(
            s.asked,
            [
                "1 memoria parece llevar un secreto: ¿restaurar sin ella?".to_owned(),
                format!("¿Este equipo pasa a ser el que escribe? «{writer}» dejará de subir."),
            ]
        );
        let here = restored_engine(&env);
        assert!(here.get(tainted).is_err());
        assert!(here.get(clean).is_ok());
        assert_eq!(cloud::pending(&env.data), 0, "{:?}", s.steps);
        let last = s.steps.last().expect("a step");
        assert!(
            last.outcome.as_ref().is_ok_and(
                |l| l.contains("1 purgadas también en la nube") && !l.contains("Cloudflare")
            ),
            "{last:?}"
        );
        // the old device is displaced, and the cloud keeps no trace of the secret
        a.note("el viejo sigue escribiendo", None);
        assert_eq!(
            cloud::sync_default(a_dir.path(), 30),
            cloud::Pass::Displaced {
                writer: restored.device.clone()
            }
        );
        for t in ["memories", "operations", "pins", "relations"] {
            let rows = a.dump(t);
            assert!(
                !rows.contains(&key()) && !rows.contains("credencial"),
                "{t}: {rows}"
            );
        }
    }

    // A secret in the reason of an operation: the memory comes back purged and nothing of it is
    // in the file here, but a purge never rewrites a reason, so the flow says it stays up there.
    #[test]
    fn a_secret_in_a_reason_is_said_to_stay_in_the_cloud() {
        let Some(dev) = fakes::dev_cloud() else {
            return;
        };
        let a_dir = tempfile::tempdir().expect("temp dir");
        let a = DeviceA::new(a_dir.path(), &dev, "portatil");
        let clean = a.note("una nota limpia", None);
        let gone = a.note("una nota que se olvida", None);
        a.engine
            .forget(gone, a.ana, "ya no sirve: MARCA")
            .expect("forget");
        a.plant_and_sync();

        let (_t, env) = home();
        let mut s = Script {
            answers: vec![true, true],
            ..Script::default()
        };
        crate::cloud_flow::restore(&mut s, &env, || Ok(cloud::link(&a.cfg)), true)
            .unwrap_or_else(|e| panic!("{e}: {:?}", s.steps));
        const STAYS: &str = "1 memoria llevaba el secreto en el motivo de una operación: ese texto sigue en el registro de la nube y solo se borra a mano en Cloudflare (D1)";
        assert!(s.notes.iter().any(|n| n.contains(STAYS)), "{:?}", s.notes);
        let last = s.steps.last().expect("a step");
        assert!(
            last.outcome
                .as_ref()
                .is_ok_and(|l| l.contains(STAYS) && !l.contains("purgadas")),
            "{last:?}"
        );
        let here = restored_engine(&env);
        assert!(here.get(gone).is_err());
        assert!(here.get(clean).is_ok());
        drop(here);
        let mut bytes = Vec::new();
        for f in ["memory.db", "memory.db-wal"] {
            bytes.extend(std::fs::read(env.data.join(f)).unwrap_or_default());
        }
        assert!(!String::from_utf8_lossy(&bytes).contains(&key()));
        // what the flow said: the reason is still in the cloud's log
        assert!(a.dump("operations").contains(&key()));
    }

    // The old device writes between the export and the take-over: this one does not take over.
    #[test]
    fn a_write_during_the_restore_stops_the_take_over() {
        let Some(dev) = fakes::dev_cloud() else {
            return;
        };
        let a_dir = tempfile::tempdir().expect("temp dir");
        let a = DeviceA::new(a_dir.path(), &dev, "portatil");
        a.note("una nota", None);
        assert!(matches!(
            cloud::sync_default(a_dir.path(), 30),
            cloud::Pass::Uploaded { .. }
        ));
        let cfg = a.cfg.clone();
        let a_path = a_dir.path().to_owned();
        let mut a = Some(a);

        let (_t, env) = home();
        let mut s = Script {
            answers: vec![true],
            on_confirm: Some(Box::new(move |q: &str| {
                if q.contains("pasa a ser el que escribe")
                    && let Some(a) = a.take()
                {
                    a.note("escrita mientras se restaura", None);
                    assert_eq!(
                        cloud::sync_default(&a_path, 30),
                        cloud::Pass::Uploaded { ops: 1 }
                    );
                }
            })),
            ..Script::default()
        };
        let e = crate::cloud_flow::restore(&mut s, &env, || Ok(cloud::link(&cfg)), true)
            .expect_err("no take-over");
        assert_eq!(
            e,
            format!(
                "«portatil» escribió mientras restaurabas: este equipo no tomó el relevo; {}",
                crate::cloud_flow::start_again()
            )
        );
        let call = cloud::http::curl_call("curl".into(), 30);
        let (_, state) = call(&cfg, "GET", "/v1/state", None).expect("state");
        let state: serde_json::Value = serde_json::from_str(&state).expect("json");
        assert_eq!(state["writer"], "portatil");
    }

    // A pass between the restore and the take-over sees the old writer and stops the passes; the
    // take-over just made this device the writer, so that stop does not outlive it.
    #[test]
    fn a_stop_seen_before_the_take_over_does_not_outlive_it() {
        let Some(dev) = fakes::dev_cloud() else {
            return;
        };
        let a_dir = tempfile::tempdir().expect("temp dir");
        let a = DeviceA::new(a_dir.path(), &dev, "portatil");
        a.note("una nota", None);
        assert!(matches!(
            cloud::sync_default(a_dir.path(), 30),
            cloud::Pass::Uploaded { .. }
        ));
        let (_t, env) = home();
        let data = env.data.clone();
        let mut s = Script {
            answers: vec![true],
            on_confirm: Some(Box::new(move |q: &str| {
                if q.contains("pasa a ser el que escribe") {
                    assert_eq!(
                        cloud::sync_default(&data, 30),
                        cloud::Pass::Displaced {
                            writer: "portatil".into()
                        }
                    );
                }
            })),
            ..Script::default()
        };
        crate::cloud_flow::restore(&mut s, &env, || Ok(cloud::link(&a.cfg)), true)
            .unwrap_or_else(|e| panic!("{e}: {:?}", s.steps));
        let last = s.steps.last().expect("a step");
        assert!(
            last.outcome.as_ref().is_ok_and(|l| !l.contains("aviso")),
            "{last:?}"
        );
        let st = cloud::state(&env.data);
        assert_eq!((st.stopped_with, st.displaced_by), (None, None));
    }

    // The two take-overs that fail without a newer write (no answer to the check, the writer
    // refused) say the same way back as the others.
    #[test]
    fn a_failed_take_over_says_how_to_start_again() {
        let again = |_: &Env| crate::cloud_flow::start_again();
        // the check gets no answer: the cloud is gone when the question is answered
        let Some(dev) = fakes::dev_cloud() else {
            return;
        };
        let a_dir = tempfile::tempdir().expect("temp dir");
        let a = DeviceA::new(a_dir.path(), &dev, "portatil");
        a.note("una nota", None);
        assert!(matches!(
            cloud::sync_default(a_dir.path(), 30),
            cloud::Pass::Uploaded { .. }
        ));
        let cfg = a.cfg.clone();
        let mut dev = Some(dev);
        let (_t, env) = home();
        let mut s = Script {
            answers: vec![true],
            on_confirm: Some(Box::new(move |q: &str| {
                if q.contains("pasa a ser el que escribe") {
                    dev.take();
                }
            })),
            ..Script::default()
        };
        let e = crate::cloud_flow::restore(&mut s, &env, || Ok(cloud::link(&cfg)), true)
            .expect_err("no take-over");
        assert!(
            e.contains("este equipo no tomó el relevo; escribe todavía «portatil»; ")
                && e.ends_with(&again(&env)),
            "{e}"
        );

        // the check answers, `POST /v1/writer` does not: a `curl` that fails only that call
        let Some(dev) = fakes::dev_cloud() else {
            return;
        };
        let a_dir = tempfile::tempdir().expect("temp dir");
        let a = DeviceA::new(a_dir.path(), &dev, "portatil");
        a.note("una nota", None);
        assert!(matches!(
            cloud::sync_default(a_dir.path(), 30),
            cloud::Pass::Uploaded { .. }
        ));
        let (_t, env) = home();
        let curl = env.path[0].join("curl");
        std::fs::write(
            &curl,
            "#!/bin/sh\nconfig=$(cat)\ncase \"$config\" in *v1/writer*) echo 'curl: (7) Failed to connect' >&2; exit 7;; esac\nprintf '%s' \"$config\" | exec curl \"$@\"\n",
        )
        .expect("curl");
        std::fs::set_permissions(&curl, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("mode");
        let mut s = Script {
            answers: vec![true],
            ..Script::default()
        };
        let e = crate::cloud_flow::restore(&mut s, &env, || Ok(cloud::link(&a.cfg)), true)
            .expect_err("no take-over");
        assert!(
            e.contains("la memoria quedó aquí, pero escribe todavía «portatil»; ")
                && e.ends_with(&again(&env)),
            "{e}"
        );
    }

    // A writer's name of 40 characters: `<name>-2` would be cleaned back to it; the name offered
    // is shortened, and a name that still cannot differ is refused instead of asked forever.
    #[test]
    fn a_device_name_beside_a_long_writer_never_loops() {
        let long = "a".repeat(40);
        let mut s = Script::default();
        assert_eq!(
            crate::cloud_flow::device_beside(&mut s, &long, long.clone()),
            Ok(format!("{}-2", "a".repeat(38)))
        );
        let taken = format!("{}-2", "a".repeat(38));
        let mut s = Script::default();
        let refused = crate::cloud_flow::device_beside(&mut s, &taken, taken.clone());
        assert!(
            refused.as_ref().is_err_and(|e| e.contains("otro nombre")),
            "{refused:?}"
        );
    }
}
