//! Talking to the daemon: one request per connection, and starting it when nobody answers.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Conn, VERSION, proto};

/// Room for the path of a Unix socket, with margin under the system's (104 bytes on macOS).
const MAX_SOCKET_PATH: usize = 100;

/// How an error of [`request`] starts when no daemon took the request (and, with a launch, none
/// started): the daemon is not running, as opposed to something else going wrong.
pub const NO_DAEMON: &str = "no hay demonio";
/// How an error of [`request`] starts when the request is too long for any daemon.
pub const TOO_LONG: &str = "la petición es demasiado larga";
/// How an error of [`decide`] starts when the daemon has no Temis (not installed, not loading, or
/// a build without `granite`).
pub const NO_JUDGE: &str = "el demonio no tiene el juez";
/// How long a daemon may take to answer: one that hangs must not leave its client waiting.
const ANSWER_TIMEOUT: u64 = 120;

/// How to start the daemon: this binary, and what to add to its environment.
#[derive(Clone)]
pub struct Launch {
    pub exe: PathBuf,
    pub env: Vec<(String, String)>,
}

/// Where the daemon of `data` listens: `CLIO_MEMORY_SOCK` (given as `sock_env`) or
/// `<data>/daemon.sock`. On Windows it is the file that says where (`<data>/daemon.port`: the
/// port and the key).
pub fn socket_path(data: &Path, sock_env: Option<&OsStr>) -> Result<PathBuf, String> {
    let path = match sock_env.filter(|s| !s.is_empty()) {
        Some(s) if Path::new(s).is_absolute() => PathBuf::from(s),
        Some(_) => return Err("CLIO_MEMORY_SOCK debe ser una ruta absoluta".into()),
        None if cfg!(windows) => data.join("daemon.port"),
        None => data.join("daemon.sock"),
    };
    let len = path.as_os_str().len();
    // Only a Unix socket's path has a limit.
    if cfg!(unix) && len > MAX_SOCKET_PATH {
        return Err(format!(
            "la ruta del socket es demasiado larga ({len} bytes): pon CLIO_MEMORY_SOCK"
        ));
    }
    Ok(path)
}

/// Sends `body` (with the protocol, this binary's version and the data folder added) to the
/// daemon of `data` and returns its answer. With `launch`, a daemon that is not there is started,
/// and one older than this binary (it answers `stale` and leaves) is replaced.
pub fn request(data: &Path, launch: Option<&Launch>, body: &Value) -> Result<Value, String> {
    // `--db memory.db` gives a folder of "": this one.
    let data = if data.as_os_str().is_empty() {
        Path::new(".")
    } else {
        data
    };
    // Absolute: the daemon has its own working folder, and checks the folder is its own.
    let data = &std::path::absolute(data).map_err(|e| format!("{}: {e}", data.display()))?;
    let sock = socket_path(data, std::env::var_os("CLIO_MEMORY_SOCK").as_deref())?;
    let mut body = body.clone();
    body["v"] = proto::PROTOCOL.into();
    body["bin"] = VERSION.into();
    body["data"] = data.to_string_lossy().into();
    let line = body.to_string();
    // The daemon would refuse it and close: never worth launching one for.
    if line.len() > proto::MAX_LINE {
        return Err(format!(
            "{TOO_LONG} ({} bytes; el máximo es {})",
            line.len(),
            proto::MAX_LINE
        ));
    }
    let Some(launch) = launch else {
        return ask(&sock, &line).map_err(|e| no_daemon(&sock, &e));
    };
    let answer = match ask(&sock, &line) {
        Err(e) if nobody(&e) => start_and_ask(launch, data, &sock, &line, !not_there(&e))?,
        other => other.map_err(|e| no_daemon(&sock, &e))?,
    };
    if answer["error"] != "stale" {
        return Ok(answer);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while sock.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    start_and_ask(launch, data, &sock, &line, false)
}

/// Starts the daemon and asks until it answers, for up to 3 seconds (6 on Windows, where it starts
/// through PowerShell). It is started again every 250 ms (2 s on Windows): a daemon that is leaving may still hold the lock, and one launched then steps aside.
/// A request that reached a daemon and got no answer (`dropped`: it already happened once) is
/// sent again only once: that daemon may have done part of it.
fn start_and_ask(
    launch: &Launch,
    data: &Path,
    sock: &Path,
    line: &str,
    mut dropped: bool,
) -> Result<Value, String> {
    crate::agent::memory::private_dir(data)?;
    let start = Instant::now();
    let mut next = start;
    loop {
        if Instant::now() >= next {
            spawn(launch, data)?;
            next += Duration::from_millis(if cfg!(windows) { 2000 } else { 250 });
        }
        match ask(sock, line) {
            Err(e)
                if nobody(&e)
                    && (not_there(&e) || !dropped)
                    && start.elapsed() < Duration::from_secs(if cfg!(windows) { 6 } else { 3 }) =>
            {
                dropped |= !not_there(&e);
                std::thread::sleep(Duration::from_millis(25));
            }
            other => {
                return other.map_err(|e| {
                    let log = data.join("daemon.log");
                    format!("{} (mira {})", no_daemon(sock, &e), log.display())
                });
            }
        }
    }
}

/// No daemon took the request: no socket file, one nobody accepts on, or a daemon that was
/// leaving and closed the connection without reading it.
fn nobody(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::NotFound
            | ErrorKind::ConnectionRefused
            | ErrorKind::BrokenPipe
            | ErrorKind::ConnectionReset
            | ErrorKind::UnexpectedEof
    )
}

/// Nothing listens there: the request never left.
fn not_there(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused)
}

fn no_daemon(sock: &Path, e: &std::io::Error) -> String {
    if nobody(e) {
        format!("{NO_DAEMON} en {} ({e})", sock.display())
    } else {
        format!(
            "no se pudo hablar con el demonio en {}: {e}",
            sock.display()
        )
    }
}

/// A connection to the daemon listening at `sock`.
#[cfg(unix)]
pub(super) fn connect(sock: &Path) -> std::io::Result<Conn> {
    Conn::connect(sock).map_err(|e| {
        // A leftover file that is not a socket: Linux says ECONNREFUSED, macOS ENOTSOCK.
        use std::os::unix::fs::FileTypeExt;
        match std::fs::symlink_metadata(sock) {
            Ok(m) if !m.file_type().is_socket() => ErrorKind::ConnectionRefused.into(),
            _ => e,
        }
    })
}

/// A connection to the daemon whose port and key are in `sock` (`daemon.port`), the key already
/// sent: no file is no daemon (`NotFound`), and one that does not lead to it is refused.
/// shortcut: after a crash, a stale `daemon.port` whose port another local process took gets the
/// key (useless: each daemon makes its own) and one request; have the daemon prove it knows the
/// key first if requests ever carry what another user must not read.
#[cfg(windows)]
pub(super) fn connect(sock: &Path) -> std::io::Result<Conn> {
    let refused = || std::io::Error::from(ErrorKind::ConnectionRefused);
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(sock)?).map_err(|_| refused())?;
    let port = file["port"].as_u64().and_then(|p| u16::try_from(p).ok());
    let (Some(port), Some(key)) = (port, file["key"].as_str()) else {
        return Err(refused());
    };
    let mut stream = Conn::connect((std::net::Ipv4Addr::LOCALHOST, port))?;
    // Nothing of the request was sent yet: a daemon that closed is one that is not there.
    stream
        .write_all(format!("{key}\n").as_bytes())
        .map_err(|_| refused())?;
    Ok(stream)
}

/// One request line out, one answer line back.
fn ask(sock: &Path, line: &str) -> std::io::Result<Value> {
    let mut stream = connect(sock)?;
    let secs = std::env::var("CLIO_MEMORY_DAEMON_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&s| s > 0)
        .unwrap_or(ANSWER_TIMEOUT);
    // macOS refuses these with EINVAL when the daemon already closed (it was leaving): nothing
    // was sent yet, so it is a daemon that is not there.
    let gone = |_| std::io::Error::from(ErrorKind::ConnectionRefused);
    stream
        .set_read_timeout(Some(Duration::from_secs(secs)))
        .map_err(gone)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(secs)))
        .map_err(gone)?;
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut answer = String::new();
    if BufReader::new(stream).read_line(&mut answer)? == 0 {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    serde_json::from_str(&answer).map_err(std::io::Error::other)
}

/// Temis' answer to `body` (the remote API's request body), from the daemon of `data`. An error
/// starts with [`NO_DAEMON`] or [`NO_JUDGE`], or is the daemon's own words.
pub fn decide(data: &Path, launch: Option<&Launch>, body: &Value) -> Result<Value, String> {
    let answer = request(data, launch, &json!({"op": "decide", "body": body}))?;
    let why = answer["text"].as_str().unwrap_or("sin motivo");
    match answer.get("answer") {
        Some(a) if answer["ok"] == true => Ok(a.clone()),
        _ if answer["error"] == "no-judge" => Err(format!("{NO_JUDGE}: {why}")),
        // An older daemon that leaves (only a `launch` replaces it): there is none to ask.
        _ if answer["error"] == "stale" => Err(format!("{NO_DAEMON}: {why}")),
        _ => Err(why.to_owned()),
    }
}

/// The program to launch: a relative path is the client's, not the daemon's working folder's; a
/// bare name is still looked up in the `PATH`.
fn daemon_exe(launch: &Launch) -> Result<PathBuf, String> {
    match launch.exe.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            std::path::absolute(&launch.exe).map_err(|e| format!("{}: {e}", launch.exe.display()))
        }
        _ => Ok(launch.exe.clone()),
    }
}

/// Starts the daemon detached: `sh` backgrounds it and leaves, so init adopts it (no zombie under
/// a long-lived client), and its own process group keeps an agent that kills its children's
/// group from taking it down.
#[cfg(unix)]
fn spawn(launch: &Launch, data: &Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let exe = daemon_exe(launch)?;
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(r#""$0" --db "$1" daemon </dev/null >/dev/null 2>>"$2" &"#)
        .arg(&exe)
        .arg(data.join(crate::agent::memory::DB_FILE))
        .arg(data.join("daemon.log"))
        .envs(launch.env.iter().map(|(k, v)| (k, v)))
        .process_group(0)
        // It outlives its client: it must not keep that client's folder (a mount) busy.
        .current_dir("/")
        .status()
        .map_err(|e| format!("no se pudo lanzar el demonio: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| "no se pudo lanzar el demonio".to_owned())
}

/// Starts the daemon detached through PowerShell's `Start-Process`, which goes through the shell
/// and so hands the daemon none of this process's handles. A plain spawn would give it every
/// inheritable handle there is, among them the pipes this process was started with: whoever reads
/// them (an agent's shell, an MCP client) would then wait for the daemon to leave, not for us.
/// Not waited for: PowerShell takes a second or more to start.
// shortcut: the daemon's errors go nowhere on Windows (no daemon.log); give it a hidden
// subcommand that opens its own log if they are needed.
#[cfg(windows)]
fn spawn(launch: &Launch, data: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = daemon_exe(launch)?;
    let db = data.join(crate::agent::memory::DB_FILE);
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(start_process(&exe, &db, &std::env::temp_dir()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .envs(launch.env.iter().map(|(k, v)| (k, v)))
        // Without it the daemon runs itself again as a child (no `exec` on Windows): one process.
        .env(crate::privacy::ORT_TELEMETRY_VAR, "1")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(drop)
        .map_err(|e| format!("no se pudo lanzar el demonio: {e}"))
}

/// The PowerShell line that starts `exe --db db daemon`, hidden, working in `cwd` (it outlives its
/// client, and Windows cannot delete a folder a process works in: never the data folder).
/// `-ArgumentList` goes as one string with the paths in double quotes: PowerShell 5.1 joins a list
/// without quoting.
#[cfg_attr(not(windows), allow(dead_code))]
fn start_process(exe: &Path, db: &Path, cwd: &Path) -> String {
    let ps = |s: &str| format!("'{}'", s.replace('\'', "''"));
    format!(
        "Start-Process -WindowStyle Hidden -FilePath {} -WorkingDirectory {} -ArgumentList {}",
        ps(&exe.to_string_lossy()),
        ps(&cwd.to_string_lossy()),
        ps(&format!("--db \"{}\" daemon", db.display()))
    )
}

/// Vectors from the daemon of a data folder, for a host program that would rather not load its
/// own copy of the model.
pub struct RemoteEmbedder {
    data: PathBuf,
    launch: Launch,
    model: String,
    dim: usize,
}

impl RemoteEmbedder {
    /// Asks the daemon (starting it if needed) which model it has. An error says why not, in words
    /// for the person: the host keeps its own model then.
    pub fn connect(data: &Path, launch: Launch) -> Result<Self, String> {
        let answer = request(data, Some(&launch), &json!({"op": "model"}))?;
        if answer["ok"] != true {
            let why = answer["text"].as_str().unwrap_or("sin motivo");
            return Err(if answer["error"] == "no-model" {
                format!("el demonio no tiene modelo de vectores: {why}")
            } else {
                format!("el demonio no dijo su modelo: {why}")
            });
        }
        let (Some(model), Some(dim)) = (answer["model"].as_str(), answer["dim"].as_u64()) else {
            return Err(format!("respuesta inesperada del demonio: {answer}"));
        };
        Ok(Self {
            data: data.to_owned(),
            launch,
            model: model.to_owned(),
            dim: dim as usize,
        })
    }

    fn ask_embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let answer = request(
            &self.data,
            Some(&self.launch),
            &json!({"op": "embed", "texts": texts}),
        )?;
        if answer["ok"] != true {
            return Err(answer["text"].as_str().unwrap_or("sin motivo").to_owned());
        }
        // A daemon replaced by another version may have another model: never mix vectors.
        if answer["model"] != self.model || answer["dim"] != self.dim {
            return Err(format!(
                "el demonio ahora usa «{}» de {} números, no «{}» de {}",
                answer["model"].as_str().unwrap_or("?"),
                answer["dim"],
                self.model,
                self.dim
            ));
        }
        let vectors: Vec<Vec<f32>> = answer["vectors"]
            .as_array()
            .ok_or("la respuesta no trae vectores")?
            .iter()
            .map(|v| {
                let v = v.as_array()?;
                v.iter().map(|x| x.as_f64().map(|x| x as f32)).collect()
            })
            .collect::<Option<_>>()
            .ok_or("los vectores no son números")?;
        if vectors.len() != texts.len() {
            return Err(format!(
                "se pidieron {} textos, {} vectores",
                texts.len(),
                vectors.len()
            ));
        }
        match vectors.iter().find(|v| v.len() != self.dim) {
            Some(v) => Err(format!(
                "un vector de {} números, no de {}",
                v.len(),
                self.dim
            )),
            None => Ok(vectors),
        }
    }
}

impl crate::Embedder for RemoteEmbedder {
    fn model_id(&self) -> &str {
        &self.model
    }
    fn dim(&self) -> usize {
        self.dim
    }
    fn embed(&self, texts: &[&str]) -> crate::Result<Vec<Vec<f32>>> {
        match self.ask_embed(texts) {
            // Too long for one request: in halves, until each fits (one text alone may not).
            Err(why) if why.starts_with(TOO_LONG) && texts.len() > 1 => {
                let (a, b) = texts.split_at(texts.len() / 2);
                let mut vectors = self.embed(a)?;
                vectors.extend(self.embed(b)?);
                Ok(vectors)
            }
            done => done.map_err(|why| crate::Error::Embedding(format!("demonio: {why}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_process_line_quotes_paths_for_powershell() {
        let line = start_process(
            Path::new(r"C:\Users\Ana María\bin\clio-memory.exe"),
            Path::new(r"C:\Users\O'Neil\data\memory.db"),
            Path::new(r"C:\Temp"),
        );
        assert_eq!(
            line,
            r#"Start-Process -WindowStyle Hidden -FilePath 'C:\Users\Ana María\bin\clio-memory.exe' -WorkingDirectory 'C:\Temp' -ArgumentList '--db "C:\Users\O''Neil\data\memory.db" daemon'"#
        );
    }
}
