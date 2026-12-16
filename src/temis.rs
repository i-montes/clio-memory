//! The client of Temis, the server that decides on pairs of memories with typed questions
//! (`POST <url>/v1/decide`). The token goes to `curl` in a config on its standard input, never as an
//! argument, and no error message carries it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

use crate::Relation;

pub const DEFAULT_MODEL: &str = "temis-latest";
/// Characters of each memory that leave the machine.
const MAX_CHARS: usize = 4000;
/// Consecutive failures that turn Temis off for this process.
const MAX_FAILURES: u32 = 3;

#[derive(Clone)]
pub struct Config {
    pub url: String,
    pub token: String,
    pub model: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("url", &self.url)
            .field("token", &"…")
            .field("model", &self.model)
            .finish()
    }
}

pub fn config_path(data: &Path) -> PathBuf {
    data.join("temis.json")
}

/// Where Temis is when no file says: the server whose key Clio's vault keeps.
pub const DEFAULT_URL: &str = "https://api.imontes.dev/temis";
/// Clio's vault keeps the key as this secret, for this tool towards the URL's server
/// (`clio vault put temis --dest jev:api.imontes.dev`).
#[cfg(unix)]
const VAULT_SECRET: &str = "temis";
#[cfg(unix)]
const VAULT_TOOL: &str = "jev";
/// Clio's gateway socket, under `XDG_RUNTIME_DIR`.
const VAULT_SOCKET: &str = "clio/vault-gateway.sock";
/// A vault that does not answer in this long is no vault: the sleep goes on with the file.
#[cfg(unix)]
const VAULT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

fn var(env: &dyn Fn(&str) -> Option<String>, k: &str) -> Option<String> {
    env(k)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn file_config(data: &Path) -> Option<Config> {
    let v =
        serde_json::from_str::<Value>(&std::fs::read_to_string(config_path(data)).ok()?).ok()?;
    let s = |k: &str| {
        v.get(k)?
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    Some(Config {
        url: s("url")?,
        token: s("token")?,
        model: s("model").unwrap_or_else(|| DEFAULT_MODEL.into()),
    })
}

/// The environment's URL and token. The URL is checked like `setup temis` checks one (the file's
/// was, when it was saved, and may carry `--allow-http`): a bad one is as if the variables were
/// not set.
fn env_pair(env: &dyn Fn(&str) -> Option<String>) -> Option<(String, String)> {
    let (url, token) = (
        var(env, "CLIO_MEMORY_TEMIS_URL")?,
        var(env, "CLIO_MEMORY_TEMIS_TOKEN")?,
    );
    Some((check_url(&url, false).ok()?, token))
}

/// Whether the person pointed at a server of their own: both variables, or a file whose URL is not
/// `DEFAULT_URL`. Such a server wins over the local model.
pub fn is_explicit(data: &Path, env: &dyn Fn(&str) -> Option<String>) -> bool {
    env_pair(env).is_some() || file_config(data).is_some_and(|c| c.url != DEFAULT_URL)
}

/// The configuration, first that is there: both variables; the key from Clio's vault (for the
/// file's URL, or `DEFAULT_URL` with no file); the file.
pub fn load(data: &Path, env: &dyn Fn(&str) -> Option<String>) -> Option<Config> {
    let file = file_config(data);
    let model = file
        .as_ref()
        .map_or_else(|| DEFAULT_MODEL.into(), |c| c.model.clone());
    if let Some((url, token)) = env_pair(env) {
        return Some(Config { url, token, model });
    }
    let url = file.as_ref().map_or(DEFAULT_URL, |c| c.url.as_str());
    let vault = var(env, "XDG_RUNTIME_DIR")
        .and_then(|run| from_vault(&Path::new(&run).join(VAULT_SOCKET), host_of(url)?));
    match vault {
        Some(token) => Some(Config {
            url: url.to_owned(),
            token,
            model,
        }),
        None => file,
    }
}

/// The server of a checked URL, without its port.
fn host_of(url: &str) -> Option<&str> {
    let authority = url.split_once("://")?.1.split('/').next()?;
    let host = match authority.rsplit_once(':') {
        Some((h, port))
            if !authority.ends_with(']') && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            h
        }
        _ => authority,
    };
    (!host.is_empty()).then_some(host)
}

/// The key Clio's vault gives Jev's tool towards `domain` (one JSON line each way, as
/// `clio-vault`'s client speaks), or `None`: no vault, locked, refused, slow or unreadable. No
/// error leaves here, so none can carry the key.
#[cfg(unix)]
fn from_vault(socket: &Path, domain: &str) -> Option<String> {
    use std::io::{BufRead, BufReader, Read};
    let mut stream = std::os::unix::net::UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(VAULT_WAIT)).ok()?;
    stream.set_write_timeout(Some(VAULT_WAIT)).ok()?;
    let ask = json!({"op": "resolve", "name": VAULT_SECRET, "tool": VAULT_TOOL,
                     "domain": domain, "trace_id": ""});
    writeln!(stream, "{ask}")
        .and_then(|()| stream.flush())
        .ok()?;
    let mut line = String::new();
    BufReader::new(stream.take(64 * 1024))
        .read_line(&mut line)
        .ok()?;
    let v: Value = serde_json::from_str(&line).ok()?;
    if v["ok"] != true {
        return None;
    }
    let token = v["data"]["value"].as_str()?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

/// No Clio on Windows, so no vault (its socket is a Unix one): Temis goes on without it.
#[cfg(windows)]
fn from_vault(_socket: &Path, _domain: &str) -> Option<String> {
    None
}

/// What the hosts use: a server the person named (`is_explicit`) as today; else the local Temis
/// when it is installed under `home` and loads (building it reads no model); else the rest of the
/// configuration. Building it makes no call.
pub fn from_data(data: &Path, home: &Path) -> Option<Temis> {
    #[cfg(feature = "granite")]
    if !is_explicit(data, &|k| std::env::var(k).ok()) {
        use crate::setup::{TEMIS, model_choice::is_installed};
        if is_installed(home, &TEMIS)
            && let Ok(judge) = crate::temis_local::shared(&home.join(TEMIS.dir))
        {
            return Some(Temis::local(judge));
        }
    }
    let _ = home;
    from_config(data)
}

/// The configured server, with the real environment and the real `curl`; no local model.
pub fn from_config(data: &Path) -> Option<Temis> {
    let cfg = load(data, &|k| std::env::var(k).ok())?;
    Some(Temis::new(cfg, curl_post(PathBuf::from("curl"))))
}

/// Written whole, 0600, or not at all.
pub fn save(data: &Path, cfg: &Config) -> Result<(), String> {
    write_private(
        data,
        &config_path(data),
        &json!({"url": cfg.url, "token": cfg.token, "model": cfg.model}),
    )
}

/// `value` as pretty JSON in `path` (in the private folder `data`): written whole, 0600, or not at all.
pub(crate) fn write_private(data: &Path, path: &Path, value: &Value) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    crate::agent::memory::private_dir(data)?;
    let mut text = serde_json::to_string_pretty(value).map_err(|e| fail(&e))?;
    text.push('\n');
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let written = crate::platform::create_private_file(&tmp)
        .map_err(|e| fail(&e))
        .and_then(|mut f| {
            f.write_all(text.as_bytes()).map_err(|e| fail(&e))?;
            f.sync_all().map_err(|e| fail(&e))?;
            std::fs::rename(&tmp, path).map_err(|e| fail(&e))
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Whether there was a file to remove.
pub fn remove(data: &Path) -> Result<bool, String> {
    remove_file(&config_path(data))
}

pub(crate) fn remove_file(path: &Path) -> Result<bool, String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `https`, or `http` to this machine (or anywhere with `allow_http`); the URL without its trailing
/// slash. Nothing that could change what `curl` reads from its config (quotes, spaces, `@`, `?`).
pub fn check_url(url: &str, allow_http: bool) -> Result<String, String> {
    check_url_of("Temis", url, allow_http)
}

/// `check_url` for the server called `who` in its messages.
pub(crate) fn check_url_of(who: &str, url: &str, allow_http: bool) -> Result<String, String> {
    let bad = |why: &str| format!("la URL de {who} no sirve: {why}");
    let url = url.trim();
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || "\"\\@?#".contains(c))
    {
        return Err(bad("tiene espacios, comillas, @, ? o #"));
    }
    let (https, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return Err(bad("debe empezar por https://")),
    };
    let authority = rest.split('/').next().unwrap_or("");
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((h, p)) => (format!("[{h}]"), p.strip_prefix(':').unwrap_or(p)),
            None => return Err(bad("el servidor no se entiende")),
        },
        None => match authority.split_once(':') {
            Some((h, p)) => (h.to_owned(), p),
            None => (authority.to_owned(), ""),
        },
    };
    if host.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("el servidor o el puerto no se entienden"));
    }
    let here = ["localhost", "127.0.0.1", "[::1]"].contains(&host.as_str());
    if !https && !here && !allow_http {
        return Err(bad("solo se admite https (http solo para esta máquina)"));
    }
    Ok(url.trim_end_matches('/').to_owned())
}

/// (configuration, path such as `/v1/decide`, JSON body or `None` for a GET) -> (HTTP code, body).
pub type Post = dyn Fn(&Config, &str, Option<&str>) -> Result<(u16, String), String> + Send + Sync;

/// A `\` or `"` in a `curl` config value would end or bend it; so would a line break.
pub(crate) fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

/// The text `curl --config -` reads from its standard input.
pub fn curl_config(cfg: &Config, path: &str, body: Option<&str>) -> String {
    let mut lines = vec![format!(
        r#"url = "{}{}""#,
        esc(cfg.url.trim_end_matches('/')),
        esc(path)
    )];
    if body.is_some() {
        lines.push(r#"request = "POST""#.into());
    }
    lines.extend([
        "max-time = 10".into(),
        "silent".into(),
        "show-error".into(),
        // `[]` and `{}` in the URL are not curl's ranges.
        "globoff".into(),
    ]);
    if body.is_some() {
        lines.push(r#"header = "Content-Type: application/json""#.into());
    }
    if path != "/health" {
        lines.push(format!(
            r#"header = "Authorization: Bearer {}""#,
            esc(&cfg.token)
        ));
    }
    if let Some(b) = body {
        lines.push(format!(r#"data-binary = "{}""#, esc(b)));
    }
    lines.push(r#"write-out = "\n%{http_code}""#.into());
    lines.join("\n") + "\n"
}

/// The real `Post`: `curl --config -` with the config on its standard input.
pub fn curl_post(curl: PathBuf) -> Box<Post> {
    Box::new(move |cfg, path, body| run_curl(&curl, &curl_config(cfg, path, body), &cfg.token))
}

/// The most a call to the cloud or to Temis reads of an answer.
pub(crate) const MAX_BODY: u64 = 64 * 1024 * 1024;

/// Runs `curl --config -` with `config` on its standard input: (status, body), or a short reason
/// without `token` (raw or escaped). The config must end with `write-out = "\n%{http_code}"`.
pub(crate) fn run_curl(curl: &Path, config: &str, token: &str) -> Result<(u16, String), String> {
    use std::io::Read;
    // What curl says on stderr, one short line, without the token.
    let scrub = |s: &str| {
        let line = s.lines().next().unwrap_or("").trim();
        let line = line.replace(token, "…").replace(&esc(token), "…");
        line.chars().take(120).collect::<String>()
    };
    let mut cmd = Command::new(curl);
    // `-q` first: the person's ~/.curlrc is not read (a `trace-ascii` there would write the token)
    cmd.args(["-q", "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = crate::setup::retry_busy(|| cmd.spawn())
        .map_err(|e| format!("no se pudo ejecutar curl: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A curl that exits early closes the pipe: its status says why.
        let _ = stdin.write_all(config.as_bytes());
    }
    // `max-filesize` stops a body that says its size; this, one that does not
    let mut body = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        stdout
            .take(MAX_BODY + 16)
            .read_to_end(&mut body)
            .map_err(|e| format!("curl: {e}"))?;
    }
    if body.len() as u64 > MAX_BODY {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("la respuesta pasa de {} MB", MAX_BODY >> 20));
    }
    let mut stderr = Vec::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_end(&mut stderr);
    }
    let status = child.wait().map_err(|e| format!("curl: {e}"))?;
    if !status.success() {
        let said = scrub(&String::from_utf8_lossy(&stderr));
        return Err(format!("curl falló ({status}): {said}"));
    }
    let text = String::from_utf8_lossy(&body);
    let (body, code) = text.rsplit_once('\n').ok_or("curl no devolvió un código")?;
    let code = code
        .trim()
        .parse()
        .map_err(|_| "curl no devolvió un código")?;
    Ok((code, body.to_owned()))
}

pub struct Temis {
    cfg: Config,
    post: Box<Post>,
    /// The model on this machine: it answers in place of `post`.
    #[cfg(feature = "granite")]
    local: Option<std::sync::Arc<crate::temis_local::LocalTemis>>,
    /// Failures in a row; a success sets it back to 0.
    failures: AtomicU32,
}

impl Temis {
    pub fn new(cfg: Config, post: Box<Post>) -> Self {
        Temis {
            cfg,
            post,
            #[cfg(feature = "granite")]
            local: None,
            failures: AtomicU32::new(0),
        }
    }

    /// Whether it decides on this machine, with no server (never without `granite`).
    pub fn is_local(&self) -> bool {
        #[cfg(feature = "granite")]
        return self.local.is_some();
        #[cfg(not(feature = "granite"))]
        false
    }

    /// A Temis that decides with `judge`, in this process: no URL, token or `curl`. `health` and
    /// `model` have no server to ask.
    #[cfg(feature = "granite")]
    pub fn local(judge: std::sync::Arc<crate::temis_local::LocalTemis>) -> Self {
        let cfg = Config {
            url: String::new(),
            token: String::new(),
            model: DEFAULT_MODEL.into(),
        };
        let post: Box<Post> = Box::new(|_, _, _| Err("Temis local no tiene servidor".into()));
        Temis {
            local: Some(judge),
            ..Temis::new(cfg, post)
        }
    }

    fn off(&self) -> bool {
        self.failures.load(Ordering::Relaxed) >= MAX_FAILURES
    }

    fn record(&self, ok: bool) {
        if ok {
            self.failures.store(0, Ordering::Relaxed);
        } else {
            self.failures.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// One call to `/v1/decide`: the `answers` object. Does not touch the failure count.
    fn call(&self, state: &Value, questions: &Value) -> Result<Value, String> {
        let body = json!({"model": self.cfg.model, "state": state, "questions": questions});
        #[cfg(feature = "granite")]
        let local = self.local.as_ref().map(|j| j.decide(&body));
        #[cfg(not(feature = "granite"))]
        let local: Option<crate::Result<Value>> = None;
        let parsed: Option<Value> = match local {
            Some(r) => Some(r.map_err(|e| e.to_string())?),
            None => {
                let (code, text) = (self.post)(&self.cfg, "/v1/decide", Some(&body.to_string()))?;
                let parsed: Option<Value> = serde_json::from_str(&text).ok();
                if code != 200 {
                    return Err(refusal(code, parsed.as_ref()));
                }
                parsed
            }
        };
        parsed
            .and_then(|mut v| v.get_mut("answers").map(Value::take))
            .filter(Value::is_object)
            .ok_or_else(|| "Temis respondió con algo que no se entiende".into())
    }

    /// The `answers` of Temis to `questions` about `state`. After three failures in a row it
    /// answers without calling.
    pub fn decide(&self, state: &Value, questions: &Value) -> Result<Value, String> {
        if self.off() {
            return Err("Temis no respondió tres veces seguidas: se deja para después".into());
        }
        let r = self.call(state, questions);
        self.record(r.is_ok());
        r
    }

    /// `decide`, and the answer to `id` read by `parse`; an odd answer is no answer, and counts as
    /// a failure like a refusal does.
    fn ask<T>(
        &self,
        state: Value,
        questions: Value,
        id: &str,
        parse: impl FnOnce(&Value) -> Option<T>,
    ) -> Option<T> {
        if self.off() {
            return None;
        }
        let got = self
            .call(&state, &questions)
            .ok()
            .and_then(|answers| parse(answers.get(id)?));
        self.record(got.is_some());
        got
    }

    /// How much of `original` is in `merged` (0 to 1), as Temis sees it.
    pub fn preserved(&self, original: &str, merged: &str) -> Option<f32> {
        self.ask(
            json!({"original": cut(original), "unido": cut(merged)}),
            json!({"se_conserva": {
                "type": "noul",
                "instructions": "Todo lo que dice `original` está también en `unido`, aunque sea con otras palabras."
            }}),
            "se_conserva",
            |a| {
                (a.get("type")? == "noul").then_some(())?;
                unit(a.get("noul")?)
            },
        )
    }

    /// How `proposal` stands to `other`, and how sure Temis is.
    pub fn relation(&self, proposal: &str, other: &str) -> Option<(Relation, f32)> {
        self.ask(
            json!({"propuesta": cut(proposal), "otra": cut(other)}),
            json!({"relacion": {
                "type": "choice",
                "instructions": "Decide cómo se relaciona `propuesta` con `otra`.",
                "criteria": {
                    "conflicts_with": "Se contradicen: no pueden ser ciertas a la vez.",
                    "scoped": "`propuesta` vale en un caso más concreto que `otra` (este proyecto, este caso).",
                    "compatible": "Hablan de lo mismo y pueden ser ciertas a la vez.",
                    "related": "Tratan un tema cercano, sin más.",
                    "ninguna": "No tienen que ver."
                }
            }}),
            "relacion",
            |a| {
                (a.get("type")? == "choice").then_some(())?;
                let relation = match a.get("choice")?.as_str()? {
                    "conflicts_with" => Relation::ConflictsWith,
                    "scoped" => Relation::Scoped,
                    "compatible" => Relation::Compatible,
                    "related" => Relation::Related,
                    "ninguna" => Relation::NotConflict,
                    _ => return None,
                };
                Some((relation, unit(a.get("confidence")?)?))
            },
        )
    }

    /// The model Temis names on `/health` (no token).
    pub fn health(&self) -> Result<String, String> {
        self.model_of("/health")
    }

    /// The model Temis names on `/v1/model` (with the token: it proves the token works).
    pub fn model(&self) -> Result<String, String> {
        self.model_of("/v1/model")
    }

    fn model_of(&self, path: &str) -> Result<String, String> {
        let (code, text) = (self.post)(&self.cfg, path, None)?;
        let v: Option<Value> = serde_json::from_str(&text).ok();
        if code != 200 {
            return Err(refusal(code, v.as_ref()));
        }
        ["model", "id"]
            .iter()
            .find_map(|k| v.as_ref()?.get(k)?.as_str().map(str::to_owned))
            .ok_or_else(|| "Temis respondió con algo que no se entiende".into())
    }
}

fn cut(s: &str) -> String {
    s.chars().take(MAX_CHARS).collect()
}

/// A number from 0 to 1.
fn unit(v: &Value) -> Option<f32> {
    v.as_f64()
        .filter(|n| (0.0..=1.0).contains(n))
        .map(|n| n as f32)
}

/// Only the kind of error, in a plain alphabet: never its message nor anything echoed.
fn refusal(code: u16, body: Option<&Value>) -> String {
    let kind = body
        .and_then(|v| v.pointer("/detail/error_type")?.as_str())
        .filter(|k| k.len() <= 40 && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        .unwrap_or("desconocido");
    format!("Temis respondió {code} ({kind})")
}

impl crate::sleep::PairJudge for Temis {
    fn preserved(&self, original: &str, merged: &str) -> Option<f32> {
        Temis::preserved(self, original, merged)
    }
    fn relation(&self, proposal: &str, other: &str) -> Option<(Relation, f32)> {
        Temis::relation(self, proposal, other)
    }
}
