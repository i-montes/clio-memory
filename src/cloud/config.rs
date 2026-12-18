//! `<data>/cloud.json` (0600, like `temis.json`) and the link code `<url>#<token>` that carries
//! the URL and the token to another machine. The token never goes into a message or a `Debug`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::temis::{check_url_of, remove_file, write_private};

pub const PROTOCOL: u32 = 1;
pub const WORKER_VERSION: u32 = 2;
/// What the hive speaks (delivery 2): one engine in the cloud answers every tool call.
pub const HIVE_PROTOCOL: u32 = 2;

#[derive(Clone, PartialEq)]
pub struct Config {
    pub url: String,
    pub token: String,
    pub device: String,
    /// The Cloudflare account the Worker was deployed to (chosen in `setup` when the session sees
    /// several): a deploy again runs there without asking. `None` with one account, or for a
    /// device that joined with the link code.
    pub account: Option<String>,
    /// The cloud is the hive: every tool call goes to it (`cloud::Remote`), and nothing is
    /// uploaded from the local file. Absent in a `cloud.json` of delivery 1.
    pub hive: bool,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("url", &self.url)
            .field("token", &"…")
            .field("device", &self.device)
            .field("account", &self.account)
            .field("hive", &self.hive)
            .finish()
    }
}

/// What the file says: a config, a "no, do not ask again", or nothing yet.
#[derive(Debug, PartialEq)]
pub enum Answer {
    Yes(Config),
    No,
    Unasked,
}

pub fn config_path(data: &Path) -> PathBuf {
    data.join("cloud.json")
}

/// Err: unreadable, not JSON, or reachable by group or others (the token is in it).
pub fn load(data: &Path) -> Result<Answer, String> {
    load_text(data).map(|(answer, _)| answer)
}

/// `load`, with the text it was read from (`None` without a file): what is derived from it
/// comes from one read, never from a second one a `save` may have changed.
pub fn load_text(data: &Path) -> Result<(Answer, Option<String>), String> {
    let path = config_path(data);
    let fail = |why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
    match crate::platform::check_db_file(&path) {
        Ok(()) => {}
        Err(crate::Error::NotFound) => return Ok((Answer::Unasked, None)),
        Err(e) => return Err(e.to_string()),
    }
    let text = std::fs::read_to_string(&path).map_err(|e| fail(&e))?;
    Ok((parse(&text).map_err(|e| fail(&e))?, Some(text)))
}

fn parse(text: &str) -> Result<Answer, String> {
    let fail = |why: &dyn std::fmt::Display| why.to_string();
    let v: Value = serde_json::from_str(text).map_err(|e| fail(&e))?;
    let field = |k: &str| {
        v.get(k)?
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    match v.get("answer").and_then(Value::as_str) {
        Some("no") => Ok(Answer::No),
        Some("yes") => Ok(Answer::Yes(Config {
            url: field("url").ok_or_else(|| fail(&"falta url"))?,
            token: field("token").ok_or_else(|| fail(&"falta token"))?,
            device: field("device").ok_or_else(|| fail(&"falta device"))?,
            account: field("account"),
            hive: v.get("hive").and_then(Value::as_bool).unwrap_or(false),
        })),
        _ => Err(fail(&"answer no es \"yes\" ni \"no\"")),
    }
}

/// Written whole, 0600, or not at all; answer "yes". Another cloud (another URL or token) than the
/// saved one starts its upload state over (`cloud-state.json` goes), so the next pass sends it
/// everything; that waits for a pass that runs, which would write the old cloud's state back.
pub fn save(data: &Path, cfg: &Config) -> Result<(), String> {
    let another = matches!(load(data), Ok(Answer::Yes(old)) if (&old.url, &old.token) != (&cfg.url, &cfg.token));
    let _lock = if another {
        Some(super::lock(data)?)
    } else {
        None
    };
    let mut value =
        json!({"url": cfg.url, "token": cfg.token, "device": cfg.device, "answer": "yes"});
    // absent rather than null: a file without an account reads, and hashes, as before
    if let Some(account) = &cfg.account {
        value["account"] = json!(account);
    }
    if cfg.hive {
        value["hive"] = json!(true);
    }
    write_private(data, &config_path(data), &value)?;
    if another {
        remove_file(&super::state_path(data))?;
    }
    Ok(())
}

/// Remembers a "no" so the setup does not ask again.
pub fn decline(data: &Path) -> Result<(), String> {
    write_private(data, &config_path(data), &json!({"answer": "no"}))
}

/// Whether there was a file to remove.
pub fn remove(data: &Path) -> Result<bool, String> {
    remove_file(&config_path(data))
}

/// `https` (or `http` to this machine, or anywhere with `allow_http`), without a trailing slash.
pub fn check_url(url: &str, allow_http: bool) -> Result<String, String> {
    check_url_of("la nube", url, allow_http)
}

/// 32 bytes from the system's random source, in hex.
pub fn new_token() -> Result<String, String> {
    let bytes = crate::platform::random_bytes().map_err(|e| format!("random: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The name of this machine in the cloud, cleaned like an agent's signature; "equipo" if empty.
pub fn device_name(raw: &str) -> String {
    match crate::mcp::clean_name(raw) {
        n if n.is_empty() => "equipo".into(),
        n => n,
    }
}

/// `name` with the number `n` after it (`<name>-<n>`), shortened first so the cleaning cannot cut
/// the number off; `n` 1 is the name itself.
pub fn numbered_name(name: &str, n: u32) -> String {
    if n <= 1 {
        return device_name(name);
    }
    let end = format!("-{n}");
    let mut stem = device_name(name);
    loop {
        let next = device_name(&format!("{stem}{end}"));
        if next.ends_with(&end) || stem.is_empty() {
            return next;
        }
        stem.pop();
    }
}

/// The names this machine tries in the cloud, in order: its own, then `-2`, `-3`… up to `-50`.
pub fn device_names(name: &str) -> impl Iterator<Item = String> + '_ {
    (1..=50).map(move |n| numbered_name(name, n))
}

/// What a person carries to another machine.
pub fn link(cfg: &Config) -> String {
    format!("{}#{}", cfg.url, cfg.token)
}

/// (url, token) of a pasted link: trimmed, with a checked URL and a 64-hex token.
pub fn parse_link(code: &str, allow_http: bool) -> Result<(String, String), String> {
    let (url, token) = code
        .trim()
        .split_once('#')
        .ok_or("el código no tiene la forma <url>#<clave>")?;
    let url = check_url(url, allow_http)?;
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("la clave del código no sirve".into());
    }
    Ok((url, token.to_owned()))
}
