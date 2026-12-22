//! `clio-memory setup`: make clio-memory Claude Code's primary memory, and install the vector model.
//!
//! Claude Code is driven through its own command line (`claude mcp get/add/remove`): no file of its
//! configuration is edited by hand. What is written: the `clio-memory` MCP entry (user scope), the
//! skill `~/.claude/skills/clio-memory/SKILL.md`, and, only with the person's yes, one line in
//! `~/.claude/CLAUDE.md`. Something of the same name that is not this is never replaced without
//! the person's yes (or `--replace`). The model's files are pinned by sha256: a file that does not
//! match replaces nothing.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};

pub mod agents;
pub mod cloud;
pub mod config_file;
pub mod hook;
pub mod instructions;
pub mod mcp;
pub mod model_choice;
pub mod modes;
pub mod permission;
pub mod plan;
pub mod skill;

use agents::{AgentId, Env};
use instructions::has_instructions;

/// The skill installed for Claude Code.
pub const SKILL: &str = include_str!("../../skill/SKILL.md");
/// The line added to each agent's instructions file (`~/.claude/CLAUDE.md` and the like) when the
/// person says yes.
pub const INSTRUCTIONS_LINE: &str =
    "- Mi memoria principal es clio-memory: úsala según la skill clio-memory.";
/// Lines earlier versions added: still ours, to be removed or replaced by `INSTRUCTIONS_LINE`.
pub const OLD_INSTRUCTIONS_LINES: &[&str] =
    &["- Mi memoria principal es clio-memory (MCP): úsala según la skill clio-memory."];
/// The name Claude Code's flow knew it by.
pub const CLAUDE_MD_LINE: &str = INSTRUCTIONS_LINE;
/// The installer `update` runs again: the one published with the latest release. A release is
/// immutable, so this is the installer of the same release as the binary it downloads, not
/// whatever `main` holds at that moment.
#[cfg(not(windows))]
pub const INSTALLER_URL: &str =
    "https://github.com/i-montes/clio-memory/releases/latest/download/install.sh";
/// On Windows, the PowerShell installer of that same release.
#[cfg(windows)]
pub const INSTALLER_URL: &str =
    "https://github.com/i-montes/clio-memory/releases/latest/download/install.ps1";

/// `update`: runs the installer at `url`, which brings the latest release (its sha256 checked,
/// and its attestation when `gh` can) and hands over to `setup --yes`: what is connected stays,
/// and the skill is brought up to date. The script is fetched whole before it runs, so a cut
/// download runs nothing.
pub fn update(url: &str) -> Result<(), String> {
    let status = installer(url)
        .status()
        .map_err(|e| format!("no se pudo correr el instalador: {e}"))?;
    match status.code() {
        Some(0) => Ok(()),
        Some(90) => Err(format!(
            "no se pudo bajar el instalador de {url}: no se cambió nada"
        )),
        _ => Err(format!("el instalador falló ({status})")),
    }
}

/// `install.sh` under `sh`, the script fetched with `curl` (exit 90 when it cannot be).
#[cfg(not(windows))]
fn installer(url: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.args([
        "-c",
        r#"s=$(curl -q -fsSL --proto-redir =https --retry 3 "$1") || exit 90; shift; sh -c "$s" sh "$@""#,
        "sh",
        url,
        "--yes",
    ]);
    cmd
}

/// `install.ps1` under Windows PowerShell (every Windows 10 and 11 has it), fetched with the
/// `curl.exe` Windows brings so a redirect cannot leave https, the same as `install.sh`. No double
/// quotes in the command: powershell.exe's own parsing of them is unreliable.
#[cfg(windows)]
fn installer(url: &str) -> Command {
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"])
        .arg(format!(
            "$s = curl.exe -q -fsSL --proto-redir =https --retry 3 '{}'; if ($LASTEXITCODE) {{ exit 90 }}; \
             & ([scriptblock]::Create(($s -join [char]10))) --yes; exit $LASTEXITCODE",
            url.replace('\'', "''")
        ));
    cmd
}

/// One file of a model: where it is in the repository, its name on disk, its sha256 and its size in
/// bytes (the `content-length` of its pinned URL, for the progress of the download).
pub struct ModelFile {
    pub remote: &'static str,
    pub local: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

/// A vector model as `setup model` installs it: Hugging Face repository, pinned revision, files,
/// and the folder under the home it goes to.
pub struct ModelSpec {
    pub repo: &'static str,
    pub rev: &'static str,
    pub dir: &'static str,
    pub files: &'static [ModelFile],
}

impl ModelSpec {
    /// `(local name, sha256)` of each file, as `install_model` takes them.
    pub fn pairs(&self) -> Vec<(&'static str, &'static str)> {
        self.files.iter().map(|f| (f.local, f.sha256)).collect()
    }

    /// The download address of the file called `local` on disk.
    pub fn url(&self, local: &str) -> Option<String> {
        let f = self.files.iter().find(|f| f.local == local)?;
        Some(format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repo, self.rev, f.remote
        ))
    }
}

/// The default model: Granite Embedding 311M multilingual R2 (IBM, Apache-2.0), its quantized ONNX
/// model, on the CPU: a quarter of the full one's size and memory, the same first five
/// (`bench/embeddings/results.md`).
pub const GRANITE: ModelSpec = ModelSpec {
    repo: "ibm-granite/granite-embedding-311m-multilingual-r2",
    rev: "44399559930365213510b1ee2eb15ded83374f0e",
    dir: ".cache/clio-models/granite-embedding-311m-multilingual-r2",
    files: &[
        ModelFile {
            remote: "tokenizer.json",
            local: "tokenizer.json",
            sha256: "0087c868b33bad550a78a08d19798cfd7f713cde4f020803b8f51f405503e15f",
            size: 33384821,
        },
        ModelFile {
            remote: "onnx/model_quint8_avx2.onnx",
            local: "model_quint8_avx2.onnx",
            sha256: "f1fdd44e7e1ac51f12ab7957c7bd092e064d596c288513bf9d326842f669edee",
            size: 313421909,
        },
    ],
};

/// The static model, the fallback (the same files as Clio's `infra/models/install-potion.*.sh`).
pub const POTION: ModelSpec = ModelSpec {
    repo: "minishlab/potion-multilingual-128M",
    rev: "73908c3438cf03b6a01bcb9611d62b23d0726f08",
    dir: ".cache/clio-models/potion-multilingual-128M",
    files: &[
        ModelFile {
            remote: "config.json",
            local: "config.json",
            sha256: "595e4cab2093732efd5dbe084fd5c1826b5eea693b73b4c1fd971672867d2e54",
            size: 271,
        },
        ModelFile {
            remote: "tokenizer.json",
            local: "tokenizer.json",
            sha256: "19f1909063da3cfe3bd83a782381f040dccea475f4816de11116444a73e1b6a1",
            size: 18616131,
        },
        ModelFile {
            remote: "model.safetensors",
            local: "model.safetensors",
            sha256: "14b5eb39cb4ce5666da8ad1f3dc6be4346e9b2d601c073302fa0a31bf7943397",
            size: 512361560,
        },
    ],
};

/// The label people see for Temis, the judge model.
pub const TEMIS_LABEL: &str = "Temis 0.3.0";

/// Temis, the judge model that Clio runs on this ONNX Runtime; Granite's setup brings it.
pub const TEMIS: ModelSpec = ModelSpec {
    repo: "imontes/temis",
    rev: "fb795071066ff72c8199d68b6f9d55433129d83f",
    dir: ".cache/clio-models/temis-0.3.0",
    files: &[
        ModelFile {
            remote: "temis.int8.onnx",
            local: "decisor.int8.onnx",
            sha256: "6b8b7833880b344efd49f2e12835ee93335c9f787e700713fbb8aa8ca10c9e6c",
            size: 168701606,
        },
        ModelFile {
            remote: "tokenizer.json",
            local: "tokenizer.json",
            sha256: "86c1dfbab59efebe083ddf7dfcec3c869f8315f3e6102c3bb7335f65fca7356f",
            size: 6831096,
        },
        ModelFile {
            remote: "config.json",
            local: "config.json",
            sha256: "101cbfa453f5984abf2128dcfa7af88e1788a26b58d35ef938197e27f085c907",
            size: 3196,
        },
    ],
};

/// Where versions 0.17 to 0.23 left Temis 0.2.0. An update leaves it: a Clio on an older engine still
/// judges with it.
pub const TEMIS_BEFORE_DIR: &str = ".cache/clio-models/temis-0.2.0";

/// One run of `setup claude-code`.
pub struct ClaudeCode<'a> {
    pub home: PathBuf,
    /// The memory's folder (`Env::data`).
    pub data: PathBuf,
    /// The `claude` program.
    pub claude: PathBuf,
    /// This binary, by its absolute path: what the MCP entry runs.
    pub exe: PathBuf,
    /// The directories of `PATH`, only to tell whether the skill way finds this binary as a bare
    /// `clio-memory` (no other program is looked for there).
    pub path: Vec<PathBuf>,
    /// Replace an MCP server or a skill of the same name that is not this one.
    pub replace: bool,
    /// The `CLAUDE.md` line: yes, no, or ask (`None`).
    pub claude_md: Option<bool>,
    /// Asks the person a yes/no question (false when there is nobody to ask).
    pub ask: &'a dyn Fn(&str) -> bool,
    /// Runs `systemctl` or `launchctl` to install the nightly sleep (see `install_sleep`).
    pub service: &'a dyn Fn(&[&str]) -> Result<(), String>,
}

impl ClaudeCode<'_> {
    /// Does it, and says what it did (one line each), or why nothing was done.
    pub fn run(&self) -> Result<Vec<String>, String> {
        // `claude` first: without it nothing is written, not even the skill.
        self.claude(&["--version"]).map_err(|_| {
            format!(
                "no se encontró `claude` ({}): instala Claude Code o pon su ruta en CLIO_MEMORY_CLAUDE",
                self.claude.display()
            )
        })?;
        // Only Claude Code is driven here: no other agent's program is run. The others' state is
        // read from their files where it can be; where it cannot, their skill is left as it is.
        let probe = Env {
            home: self.home.clone(),
            data: self.data.clone(),
            exe: self.exe.clone(),
            path: self.path.clone(),
            codex_home: None,
            claude: Some(self.claude.clone()),
            bin_dir: None,
            service: self.service,
        };
        let md = self.home.join(".claude/CLAUDE.md");
        let instructions = has_instructions(&probe, AgentId::ClaudeCode)
            || self.claude_md.unwrap_or_else(|| {
                (self.ask)(&format!(
                    "¿Añado a {} la línea «{CLAUDE_MD_LINE}»?",
                    md.display()
                ))
            });
        // The way is decided on the real PATH; the rest runs with none, so no other agent's
        // program is found or run.
        let (mode, why) =
            modes::resolve(&probe, None, &modes::load(&self.data), AgentId::ClaudeCode);
        let env = Env {
            path: Vec::new(),
            ..probe
        };
        let selection = plan::Selection {
            agents: vec![AgentId::ClaudeCode],
            instructions,
            replace: self.replace,
            exclusive: false,
            mode: Some(mode),
        };
        let mut said = Vec::new();
        for step in plan::apply(&env, &selection, self.ask) {
            match step.outcome {
                Ok(line) => said.push(line),
                // A machine without a user service manager still gets the rest.
                Err(e) if step.what == plan::SLEEP => said.push(e),
                Err(e) => return Err(e),
            }
        }
        said.extend(why);
        Ok(said)
    }

    fn claude(&self, args: &[&str]) -> Result<String, String> {
        run_program(&self.claude, args)
    }
}

/// Runs `program args` and returns what it printed; one that fails says which command and why.
pub(crate) fn run_program(program: &Path, args: &[&str]) -> Result<String, String> {
    run_command(Command::new(program).args(args))
}

/// `run_program` for a command with more set up (its environment).
pub(crate) fn run_command(cmd: &mut Command) -> Result<String, String> {
    let out = command_output(cmd)?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "`{}` falló: {}",
            command_line(cmd),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Runs `cmd` to the end, whatever its exit code; only a program that cannot be started is an
/// error.
pub(crate) fn command_output(cmd: &mut Command) -> Result<std::process::Output, String> {
    retry_busy(|| cmd.output()).map_err(|e| format!("{}: {e}", cmd.get_program().display()))
}

/// Runs a launch (`output()`, `spawn()`), trying again while it fails with «Text file busy»
/// (ETXTBSY): the program was just written and another thread's child still holds it for a
/// moment; it is there, so wait for it.
pub(crate) fn retry_busy<T>(mut launch: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut tries = 0;
    loop {
        match launch() {
            Err(e) if e.raw_os_error() == Some(26) && tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => break other,
        }
    }
}

/// `cmd` as the person would type it: the program's name and its arguments.
fn command_line(cmd: &Command) -> String {
    let program = Path::new(cmd.get_program());
    let name = program.file_name().unwrap_or(program.as_os_str());
    std::iter::once(name)
        .chain(cmd.get_args())
        .map(|a| a.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The name of the sleep's unit (systemd), its task (Windows) and the stem of its job (launchd),
/// whoever installs it: the last installation decides the binary.
pub const SLEEP_UNIT: &str = "clio-memory-sleep";
pub const SLEEP_LABEL: &str = "com.clio-memory.sleep";

/// The systemd user service and timer that run `exe args` every half hour, all day: the sleep
/// decides on its own whether it is its turn (the memory quiet, something to do).
pub fn sleep_units(exe: &Path, args: &[&str]) -> (String, String) {
    let quote = |s: &str| {
        format!(
            "\"{}\"",
            s.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('%', "%%")
        )
    };
    let mut line = vec![quote(&exe.to_string_lossy())];
    line.extend(args.iter().map(|a| quote(a)));
    let service = format!(
        "[Unit]\nDescription=clio-memory: la fase de sueño de la memoria\n\n[Service]\nType=oneshot\nExecStart={}\nNice=10\n",
        line.join(" ")
    );
    let timer = "[Unit]\nDescription=clio-memory: despierta el sueño cada media hora\n\n[Timer]\nOnCalendar=*:0/30\nAccuracySec=1min\n\n[Install]\nWantedBy=timers.target\n".to_owned();
    (service, timer)
}

/// The launchd job (macOS): the same, every 1800 seconds.
pub fn launchd_plist(exe: &Path, args: &[&str]) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut program = format!("<string>{}</string>", esc(&exe.to_string_lossy()));
    for a in args {
        program.push_str(&format!("<string>{}</string>", esc(a)));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>{SLEEP_LABEL}</string><key>ProgramArguments</key><array>{program}</array><key>StartInterval</key><integer>1800</integer><key>LowPriorityIO</key><true/><key>Nice</key><integer>10</integer></dict></plist>\n"
    )
}

/// The Task Scheduler's command (Windows) that runs `exe args` every half hour while the person
/// is logged in (no `/RU`): the same as systemd's `--user` timer and launchd's agent.
// shortcut: schtasks' defaults keep the task from starting on battery and `/TR` holds 261
// characters; create it from an XML (`/XML file`) if laptops miss their sleep or a path is longer.
pub fn schtasks_create(exe: &Path, args: &[&str]) -> Vec<String> {
    [
        "schtasks", "/Create", "/SC", "MINUTE", "/MO", "30", "/TN", SLEEP_UNIT, "/TR",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain([task_line(exe, args), "/F".into()])
    .collect()
}

/// `"exe" args` as the task runs it, each argument with spaces in quotes.
fn task_line(exe: &Path, args: &[&str]) -> String {
    let arg = |a: &&str| {
        if a.is_empty() || a.contains(' ') {
            format!("\"{a}\"")
        } else {
            a.to_string()
        }
    };
    std::iter::once(format!("\"{}\"", exe.display()))
        .chain(args.iter().map(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The sleep's task as `schtasks /Query /XML` prints it, if there is one.
fn scheduled_task() -> Option<String> {
    let out = Command::new("schtasks")
        .args(["/Query", "/TN", SLEEP_UNIT, "/XML"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let b = out.stdout;
    // It may come as UTF-16 (what its XML declares) or in the console's code page.
    Some(if b.starts_with(&[0xFF, 0xFE]) || b.get(1) == Some(&0) {
        let units: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&b).into_owned()
    })
}

/// The program (without its quotes) and the arguments a task's XML runs.
fn task_command(xml: &str) -> Option<(String, String)> {
    let tag = |name: &str| {
        let start = xml.find(&format!("<{name}>"))? + name.len() + 2;
        let end = start + xml[start..].find(&format!("</{name}>"))?;
        Some(
            xml[start..end]
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&"),
        )
    };
    let program = tag("Command")?.trim().trim_matches('"').to_owned();
    Some((
        program,
        tag("Arguments").unwrap_or_default().trim().to_owned(),
    ))
}

/// Whether a task's XML runs `clio-memory sleep` (any `clio-memory`).
fn task_is_clio_memorys(xml: &str) -> bool {
    task_command(xml).is_some_and(|(program, arguments)| {
        let name = program.rsplit(['\\', '/']).next().unwrap_or_default();
        arguments == "sleep"
            && (name.eq_ignore_ascii_case("clio-memory.exe") || name == "clio-memory")
    })
}

/// Whether the sleep for `exe args` is already installed exactly so.
pub fn sleep_installed(home: &Path, exe: &Path, args: &[&str]) -> bool {
    if cfg!(windows) {
        let want = task_line(exe, args);
        return scheduled_task()
            .and_then(|xml| task_command(&xml))
            .is_some_and(|(program, arguments)| {
                format!("\"{program}\" {arguments}").trim_end() == want
            });
    }
    let same = |p: PathBuf, text: &str| std::fs::read_to_string(p).is_ok_and(|t| t == text);
    if cfg!(target_os = "macos") {
        return same(
            home.join("Library/LaunchAgents")
                .join(format!("{SLEEP_LABEL}.plist")),
            &launchd_plist(exe, args),
        );
    }
    let dir = home.join(".config/systemd/user");
    let (service, timer) = sleep_units(exe, args);
    same(dir.join(format!("{SLEEP_UNIT}.service")), &service)
        && same(dir.join(format!("{SLEEP_UNIT}.timer")), &timer)
}

/// Whether some sleep is installed, whatever it runs.
pub fn sleep_present(home: &Path) -> bool {
    if cfg!(windows) {
        return scheduled_task().is_some();
    }
    if cfg!(target_os = "macos") {
        return home
            .join("Library/LaunchAgents")
            .join(format!("{SLEEP_LABEL}.plist"))
            .is_file();
    }
    home.join(".config/systemd/user")
        .join(format!("{SLEEP_UNIT}.service"))
        .is_file()
}

/// Whether the sleep installed is a `clio-memory sleep`, of this binary or of another
/// `clio-memory` (an older install): not Clio's `clio memory sleep` nor anything else.
pub(crate) fn sleep_is_clio_memorys(home: &Path) -> bool {
    if cfg!(windows) {
        return scheduled_task().is_some_and(|xml| task_is_clio_memorys(&xml));
    }
    if cfg!(target_os = "macos") {
        let plist = home
            .join("Library/LaunchAgents")
            .join(format!("{SLEEP_LABEL}.plist"));
        return std::fs::read_to_string(plist)
            .is_ok_and(|t| t.contains("/clio-memory</string><string>sleep</string></array>"));
    }
    let service = home
        .join(".config/systemd/user")
        .join(format!("{SLEEP_UNIT}.service"));
    std::fs::read_to_string(service).is_ok_and(|t| {
        t.lines().any(|l| {
            l.strip_prefix("ExecStart=")
                .and_then(|l| l.strip_suffix(" \"sleep\""))
                .is_some_and(|program| {
                    program.starts_with('"') && program.ends_with("/clio-memory\"")
                })
        })
    })
}

/// The sleep for this binary: installed if it is not, re-pointed if it is an older
/// `clio-memory`'s; another program's (Clio's, which also merges with the person's model) is
/// left as it is. The `Err` says it was not installed, and how to try again.
pub fn ensure_sleep(env: &Env) -> Result<String, String> {
    let (home, exe) = (&env.home, &env.exe);
    if sleep_installed(home, exe, &["sleep"]) {
        return Ok("el sueño ya está instalado".into());
    }
    if sleep_present(home) && !sleep_is_clio_memorys(home) {
        return Ok("ya hay otro sueño instalado (de Clio u otro binario): no se cambió; `clio-memory setup sleep` lo reemplaza".into());
    }
    install_sleep(home, exe, &["sleep"], env.service)
        .map(|at| format!("sueño instalado: {}", at.display()))
        .map_err(|e| {
            format!("el sueño no se instaló ({e}); `clio-memory setup sleep` lo intenta de nuevo")
        })
}

/// Runs a service manager command (`systemctl --user …`, `launchctl …`, `schtasks …`).
pub fn service_command(args: &[&str]) -> Result<(), String> {
    let (program, rest) = args.split_first().ok_or("orden vacía")?;
    let out = Command::new(program)
        .args(rest)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "`{}` falló: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Installs the nightly sleep for `exe args` and turns it on; `run` executes the service
/// manager's commands. Returns the timer (or the launchd job) it wrote; on Windows, the task's
/// name in the Task Scheduler (`\clio-memory-sleep`), which keeps it with no file.
pub fn install_sleep(
    home: &Path,
    exe: &Path,
    args: &[&str],
    run: &dyn Fn(&[&str]) -> Result<(), String>,
) -> Result<PathBuf, String> {
    if cfg!(windows) {
        let create = schtasks_create(exe, args);
        run(&create.iter().map(String::as_str).collect::<Vec<_>>())?;
        return Ok(PathBuf::from(format!("\\{SLEEP_UNIT}")));
    }
    if cfg!(target_os = "macos") {
        let plist = home
            .join("Library/LaunchAgents")
            .join(format!("{SLEEP_LABEL}.plist"));
        write_private(&plist, &launchd_plist(exe, args))?;
        let path = plist.to_string_lossy();
        let _ = run(&["launchctl", "unload", &path]);
        run(&["launchctl", "load", "-w", &path])?;
        return Ok(plist);
    }
    if !cfg!(target_os = "linux") {
        return Err("este sistema no tiene un timer conocido (solo Linux, macOS y Windows)".into());
    }
    let dir = home.join(".config/systemd/user");
    let (service, timer) = sleep_units(exe, args);
    write_private(&dir.join(format!("{SLEEP_UNIT}.service")), &service)?;
    let at = dir.join(format!("{SLEEP_UNIT}.timer"));
    write_private(&at, &timer)?;
    run(&["systemctl", "--user", "daemon-reload"])?;
    run(&[
        "systemctl",
        "--user",
        "enable",
        "--now",
        &format!("{SLEEP_UNIT}.timer"),
    ])?;
    Ok(at)
}

/// Turns the nightly sleep off and deletes its files.
pub fn remove_sleep(
    home: &Path,
    run: &dyn Fn(&[&str]) -> Result<(), String>,
) -> Result<(), String> {
    let gone = |p: &Path| match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", p.display())),
        _ => Ok(()),
    };
    if cfg!(windows) {
        // A task already gone counts as removed; one still there says why it was not.
        return match run(&["schtasks", "/Delete", "/TN", SLEEP_UNIT, "/F"]) {
            Err(e) if scheduled_task().is_some() => Err(e),
            _ => Ok(()),
        };
    }
    if cfg!(target_os = "macos") {
        let plist = home
            .join("Library/LaunchAgents")
            .join(format!("{SLEEP_LABEL}.plist"));
        let _ = run(&["launchctl", "unload", "-w", &plist.to_string_lossy()]);
        return gone(&plist);
    }
    let dir = home.join(".config/systemd/user");
    let _ = run(&[
        "systemctl",
        "--user",
        "disable",
        "--now",
        &format!("{SLEEP_UNIT}.timer"),
    ]);
    gone(&dir.join(format!("{SLEEP_UNIT}.timer")))?;
    gone(&dir.join(format!("{SLEEP_UNIT}.service")))?;
    run(&["systemctl", "--user", "daemon-reload"])
}

/// Writes `text` whole (a temporary file, then rename), making the folders it needs.
pub(crate) fn write_private(path: &Path, text: &str) -> Result<(), String> {
    write_whole(path, text, None)
}

/// `write_private` for a file of the person's: one that exists keeps its permission bits (a
/// `CLAUDE.md` kept at 0600 stays so); a new one is written as `write_private` writes it.
pub(crate) fn write_keeping_mode(path: &Path, text: &str) -> Result<(), String> {
    let mode = std::fs::metadata(path).ok().map(|m| m.permissions());
    write_whole(path, text, mode)
}

fn write_whole(path: &Path, text: &str, mode: Option<std::fs::Permissions>) -> Result<(), String> {
    let dir = path.parent().ok_or("ruta sin carpeta")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = path.with_extension("tmp-clio-memory");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Some(mode) = mode {
        // On the temporary file, before the rename: the file is never seen with other bits.
        if let Err(e) = std::fs::set_permissions(&tmp, mode) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{}: {e}", tmp.display()));
        }
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Streamed: a model's hundreds of MB are never all in memory at once.
fn sha256_of(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let (mut hasher, mut buf) = (Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        match file.read(&mut buf).ok()? {
            0 => break,
            n => hasher.update(&buf[..n]),
        }
    }
    Some(hex(&hasher.finalize()))
}

/// The sha256 of `bytes`, as `ModelFile::sha256` spells it.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Installs `files` (name, sha256) in `dest`: a file already good is kept; any other is fetched
/// into a temporary file with `fetch(name, to)` and moved in only when its sha256 matches.
pub fn install_model(
    dest: &Path,
    files: &[(&str, &str)],
    fetch: &dyn Fn(&str, &Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut said = Vec::new();
    for (name, want) in files {
        let target = dest.join(name);
        if sha256_of(&target).as_deref() == Some(*want) {
            said.push(format!("ok        {name}"));
            continue;
        }
        let tmp = dest.join(format!(".{name}.download"));
        let fetched = fetch(name, &tmp).and_then(|()| {
            if sha256_of(&tmp).as_deref() == Some(*want) {
                Ok(())
            } else {
                Err(format!("sha256 distinto para {name}: no se reemplazó nada"))
            }
        });
        if let Err(e) = fetched {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        std::fs::rename(&tmp, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        said.push(format!("instalado {name}"));
    }
    Ok(said)
}

/// An archive of the runtime the model needs (ONNX Runtime for the CPU): where from, its sha256,
/// and the folder under the runtime's it unpacks into.
#[derive(Clone, Copy, Debug)]
pub struct Archive {
    pub url: &'static str,
    pub sha256: &'static str,
    pub into: &'static str,
}

/// Where `setup model` leaves the runtime, relative to the home: beside the models, where Granite
/// looks for it.
pub const RUNTIME_DIR: &str = ".cache/clio-models/onnxruntime";

const fn ort(url: &'static str, sha256: &'static str) -> Archive {
    Archive {
        url,
        sha256,
        into: "ort",
    }
}

// Microsoft's repository left GitHub (2026-11): these are our own archives, the library of the
// official PyPI wheels of 1.31.1 packed as the old `.tgz` (each carries a `SOURCE` file).
const ORT_LINUX_X64: Archive = ort(
    concat!(
        "https://github.com/i-montes/clio-memory/releases/download/onnxruntime-1.31.1/",
        "onnxruntime-linux-x64-1.31.1.tgz"
    ),
    "bb20c641987323783e3b624a22ff3b8bb00674cde63a785c86814737a3b8c3cb",
);
const ORT_LINUX_AARCH64: Archive = ort(
    concat!(
        "https://github.com/i-montes/clio-memory/releases/download/onnxruntime-1.31.1/",
        "onnxruntime-linux-aarch64-1.31.1.tgz"
    ),
    "10bb1df5776bb89940f122761b7c270d3de43606ef87a2d4c0a3d5623a969bc0",
);
const ORT_MACOS_ARM64: Archive = ort(
    concat!(
        "https://github.com/i-montes/clio-memory/releases/download/onnxruntime-1.31.1/",
        "onnxruntime-osx-arm64-1.31.1.tgz"
    ),
    "c89c6b07d6c8c426957890fc4aead8a32b007d29e6ee481714a27b798a10f238",
);
// Microsoft's own Windows zip of 1.31.1, mirrored unchanged: `<top>/lib/onnxruntime.dll`.
const ORT_WINDOWS_X64: Archive = ort(
    concat!(
        // its own release: `onnxruntime-1.31.1` is immutable
        "https://github.com/i-montes/clio-memory/releases/download/onnxruntime-1.31.1-windows/",
        "onnxruntime-win-x64-1.31.1.zip"
    ),
    "5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c",
);

/// What this system needs to run Granite: the CPU runtime. A system without a published runtime
/// gets nothing (the static model, or text). There is no GPU runtime: one query is a short text
/// the CPU turns into a vector in about 26 ms, and a GPU kept a copy of the model per agent.
pub fn runtime_for(os: &str, arch: &str) -> Vec<&'static Archive> {
    match (os, arch) {
        ("linux", "x86_64") => vec![&ORT_LINUX_X64],
        ("linux", "aarch64") => vec![&ORT_LINUX_AARCH64],
        ("macos", "aarch64") => vec![&ORT_MACOS_ARM64],
        ("windows", "x86_64") => vec![&ORT_WINDOWS_X64],
        _ => Vec::new(),
    }
}

/// The runtime's library as `setup model` leaves it under `home`: what Granite and Temis load.
pub fn runtime_library(home: &Path) -> PathBuf {
    let lib = format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    home.join(RUNTIME_DIR).join("ort/lib").join(lib)
}

/// What this machine needs.
pub fn runtime_here() -> Vec<&'static Archive> {
    runtime_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// What versions before 0.9 installed and nothing uses now, relative to the home: Granite's full
/// model (the quantized one took its place) and the CUDA libraries of the GPU runtime.
pub const OBSOLETE: [&str; 7] = [
    ".cache/clio-models/granite-embedding-311m-multilingual-r2/model.onnx",
    ".cache/clio-models/onnxruntime/cudnn",
    ".cache/clio-models/onnxruntime/cuda-cudart",
    ".cache/clio-models/onnxruntime/cuda-cublas",
    ".cache/clio-models/onnxruntime/cuda-nvrtc",
    ".cache/clio-models/onnxruntime/cuda-curand",
    ".cache/clio-models/onnxruntime/cuda-cufft",
];

/// Removes from `home` what is in `OBSOLETE` (after Granite and its runtime are in place): what
/// was removed, or why it could not be.
pub fn remove_obsolete(home: &Path) -> Vec<String> {
    let mut said = Vec::new();
    for rel in OBSOLETE {
        let path = home.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let gone = if meta.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        said.push(match gone {
            Ok(()) => format!("quitado   {}", path.display()),
            Err(e) => format!("no se pudo quitar {}: {e}", path.display()),
        });
    }
    said
}

/// Installs `archives` under `root`, each in its folder: one already there with the same sha256 is
/// kept; any other is fetched with `fetch(url, to)`, checked, unpacked with `unpack(file, into)`
/// beside it and only then put in place of the old one. A wrong archive replaces nothing.
pub fn install_runtime(
    root: &Path,
    archives: &[&Archive],
    fetch: &dyn Fn(&str, &Path) -> Result<(), String>,
    unpack: &dyn Fn(&Path, &Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    std::fs::create_dir_all(root).map_err(|e| err(root, e))?;
    let mut said = Vec::new();
    for a in archives {
        let dir = root.join(a.into);
        let mark = dir.join(".sha256");
        if std::fs::read_to_string(&mark).ok().as_deref() == Some(a.sha256) {
            said.push(format!("ok        {}", a.into));
            continue;
        }
        let file = root.join(format!(".{}.download", a.into));
        let staging = root.join(format!(".{}.new", a.into));
        let _ = std::fs::remove_dir_all(&staging);
        let done = fetch(a.url, &file)
            .and_then(|()| match sha256_of(&file) {
                Some(s) if s == a.sha256 => Ok(()),
                _ => Err(format!(
                    "sha256 distinto para {}: no se reemplazó nada",
                    a.url
                )),
            })
            .and_then(|()| std::fs::create_dir_all(&staging).map_err(|e| err(&staging, e)))
            .and_then(|()| unpack(&file, &staging))
            .and_then(|()| {
                std::fs::write(staging.join(".sha256"), a.sha256).map_err(|e| err(&staging, e))
            });
        let _ = std::fs::remove_file(&file);
        if let Err(e) = done {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::rename(&staging, &dir).map_err(|e| err(&dir, e))?;
        said.push(format!("instalado {}", a.into));
    }
    Ok(said)
}

/// Downloads `url` to `to` with `curl`.
pub fn curl_get(curl: &Path, url: &str, to: &Path) -> Result<(), String> {
    let ok = Command::new(curl)
        .args(["-q", "-fL", "--retry", "3", "--progress-bar", "-o"])
        .arg(to)
        .arg(url)
        .status()
        .map_err(|e| format!("curl: {e}"))?
        .success();
    if ok {
        Ok(())
    } else {
        Err(format!("no se pudo descargar {url}"))
    }
}

/// Kills and reaps its child when dropped: a return, an error or a panic of the caller's callback
/// never leaves a `curl` running.
struct KillOnDrop(Option<std::process::Child>);

impl KillOnDrop {
    fn child(&mut self) -> &mut std::process::Child {
        self.0.as_mut().expect("armed until it is dropped")
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Downloads `url` to `to` like `curl_get`, but silent (the caller draws the progress): while `curl`
/// runs, every 200 ms the size of `to` goes to `on_bytes`, and once more, with the final size, when
/// it ends well. No thread is started, and `curl` is killed and reaped on any early exit (an error,
/// or `on_bytes` panicking). On an error `to` may be left partial: removing it is the caller's.
pub fn curl_get_watching(
    curl: &Path,
    url: &str,
    to: &Path,
    on_bytes: &dyn Fn(u64),
) -> Result<(), String> {
    let mut cmd = Command::new(curl);
    cmd.args(["-q", "-fsSL", "--retry", "3", "-o"])
        .arg(to)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let spawned = retry_busy(|| cmd.spawn()).map_err(|e| format!("curl: {e}"))?;
    let mut guard = KillOnDrop(Some(spawned));
    let size = || std::fs::metadata(to).map(|m| m.len()).unwrap_or(0);
    let status = loop {
        match guard.child().try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                on_bytes(size());
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(e) => return Err(format!("curl: {e}")),
        }
    };
    if status.success() {
        on_bytes(size());
        return Ok(());
    }
    let mut why = String::new();
    if let Some(mut e) = guard.child().stderr.take() {
        let _ = std::io::Read::read_to_string(&mut e, &mut why);
    }
    Err(format!("no se pudo descargar {url}: {}", why.trim()))
}

/// Unpacks a `.tgz`, `.tar.xz` or (on Windows, whose `tar.exe` is bsdtar) `.zip` into `into`,
/// without its top folder, with the system's `tar`. Debug databases stay out: Microsoft's Windows
/// zip carries a 429 MB `onnxruntime.pdb` nothing loads.
pub fn tar_unpack(file: &Path, into: &Path) -> Result<(), String> {
    let ok = Command::new("tar")
        .arg("--exclude=*.pdb")
        .arg("-xf")
        .arg(file)
        .args(["--strip-components=1", "-C"])
        .arg(into)
        .status()
        .map_err(|e| format!("tar: {e}"))?
        .success();
    if ok {
        Ok(())
    } else {
        Err(format!("no se pudo abrir {}", file.display()))
    }
}

/// The real download, with `curl`, from the model's pinned revision.
pub fn curl_fetch<'a>(
    curl: &'a Path,
    spec: &'a ModelSpec,
) -> impl Fn(&str, &Path) -> Result<(), String> + 'a {
    move |name, to| {
        let url = spec
            .url(name)
            .ok_or_else(|| format!("{name} no es un archivo del modelo"))?;
        curl_get(curl, &url, to).map_err(|_| format!("no se pudo descargar {name}"))
    }
}

#[cfg(test)]
mod busy_tests {
    use super::retry_busy;

    #[test]
    fn a_busy_program_is_tried_again_and_other_errors_are_not() {
        let mut calls = 0;
        let r = retry_busy(|| {
            calls += 1;
            if calls < 3 {
                Err(std::io::Error::from_raw_os_error(26))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(r.unwrap(), 3);

        let mut calls = 0;
        let r: std::io::Result<()> = retry_busy(|| {
            calls += 1;
            Err(std::io::Error::from_raw_os_error(2))
        });
        assert!(r.is_err());
        assert_eq!(calls, 1);
    }
}

#[cfg(test)]
mod schtasks_tests {
    use super::{schtasks_create, task_command, task_is_clio_memorys};
    use std::path::Path;

    #[test]
    fn the_sleep_task_runs_every_half_hour_with_the_path_in_quotes() {
        let exe = Path::new(r"C:\Users\Ana María\.local\bin\clio-memory.exe");
        assert_eq!(
            schtasks_create(exe, &["sleep"]),
            [
                "schtasks",
                "/Create",
                "/SC",
                "MINUTE",
                "/MO",
                "30",
                "/TN",
                "clio-memory-sleep",
                "/TR",
                r#""C:\Users\Ana María\.local\bin\clio-memory.exe" sleep"#,
                "/F",
            ]
        );
        assert!(schtasks_create(exe, &["a b"])[9].ends_with(r#".exe" "a b""#));
    }

    #[test]
    fn the_sleep_task_xml_says_whose_sleep_it_is() {
        let xml = |command: &str, arguments: &str| {
            format!(
                "<Task><Actions Context=\"Author\"><Exec><Command>{command}</Command><Arguments>{arguments}</Arguments></Exec></Actions></Task>"
            )
        };
        let ours = xml(r#""C:\Program Files\A &amp; B\clio-memory.exe""#, "sleep");
        assert_eq!(
            task_command(&ours),
            Some((
                r"C:\Program Files\A & B\clio-memory.exe".to_owned(),
                "sleep".to_owned()
            ))
        );
        assert!(task_is_clio_memorys(&ours));
        assert!(task_is_clio_memorys(&xml(
            r"C:\bin\CLIO-MEMORY.EXE",
            "sleep"
        )));
        assert!(!task_is_clio_memorys(&xml(
            r"C:\bin\clio.exe",
            "memory sleep"
        )));
        assert!(!task_is_clio_memorys(&xml(
            r"C:\bin\clio-memory.exe",
            "doctor"
        )));
        assert!(!task_is_clio_memorys("<Task></Task>"));
    }
}
