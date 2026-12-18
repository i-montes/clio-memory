//! Wrangler, Cloudflare's command line, as `setup cloud` drives it in the person's own account: the
//! database `clio-memory` and the Worker `clio-memory`. Every call runs in a private folder of its
//! own (so no Wrangler config of wherever the person stands is read), and the token only ever goes
//! on `secret put`'s standard input.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::cloud::{DATABASE_ID_PLACEHOLDER, HIVE_FILES, WORKER_FILES};

/// The name of the database and of the Worker in the person's account.
pub const NAME: &str = "clio-memory";

/// How Wrangler is run: `wrangler`, or `npx` with `["--yes", "wrangler@4"]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Wrangler {
    pub program: PathBuf,
    pub prefix: Vec<String>,
    /// The account every call runs in (`CLOUDFLARE_ACCOUNT_ID`): without a terminal, Wrangler
    /// refuses to choose one when the session sees several.
    pub account: Option<String>,
}

/// `wrangler` on the `PATH`, else `npx --yes wrangler@4`; `None` with neither.
pub fn find_wrangler(path_env: &OsStr) -> Option<Wrangler> {
    let find = |name: &str| crate::platform::program(std::env::split_paths(path_env), name);
    if let Some(program) = find("wrangler") {
        return Some(Wrangler {
            program,
            prefix: Vec::new(),
            account: None,
        });
    }
    find("npx").map(|program| Wrangler {
        program,
        prefix: vec!["--yes".into(), "wrangler@4".into()],
        account: None,
    })
}

/// A private folder (0700) removed on drop; with a database id, the Worker's files in it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(database_id: Option<&str>) -> Result<Self, String> {
        let files: Vec<(&str, &[u8])> = WORKER_FILES
            .iter()
            .map(|(name, text)| (*name, text.as_bytes()))
            .collect();
        Self::with(&files, database_id)
    }

    fn with(files: &[(&str, &[u8])], database_id: Option<&str>) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "clio-memory-cloud-{}-{nanos}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        // not recursive: a folder already there (someone else's) is an error, never reused
        crate::platform::private_dir_builder()
            .create(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let scratch = Scratch(dir);
        if let Some(id) = database_id {
            for (name, bytes) in files {
                let path = scratch.0.join(name);
                let bytes = if name.ends_with(".jsonc") {
                    String::from_utf8_lossy(bytes)
                        .replace(DATABASE_ID_PLACEHOLDER, id)
                        .into_bytes()
                } else {
                    bytes.to_vec()
                };
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        Ok(scratch)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Wrangler {
    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.prefix).args(args).current_dir(dir);
        if let Some(id) = &self.account {
            cmd.env("CLOUDFLARE_ACCOUNT_ID", id);
        }
        cmd
    }

    /// Its standard output, or why it failed: its last lines, which say it.
    fn run(&self, dir: &Path, args: &[&str], input: Option<&str>) -> Result<String, String> {
        let mut cmd = self.command(dir, args);
        cmd.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let what = format!("wrangler {}", args[..args.len().min(2)].join(" "));
        let mut child = super::retry_busy(|| cmd.spawn())
            .map_err(|e| format!("{what}: no se pudo correr: {e}"))?;
        if let (Some(text), Some(mut pipe)) = (input, child.stdin.take()) {
            // one that exits early closes the pipe: its status says why
            let _ = pipe.write_all(text.as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("{what}: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if out.status.success() {
            return Ok(stdout);
        }
        // with --json, Wrangler says why on stdout, as JSON (its notes first: the error's own text
        // is only "a request failed"), and its stderr has only the log's path
        if let Some(why) = json_error(&stdout) {
            return Err(format!("{what}: {why}"));
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        let text = if stderr.trim().is_empty() {
            stdout.as_str()
        } else {
            &stderr
        };
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let last = lines[lines.len().saturating_sub(3)..].join(" / ");
        Err(format!(
            "{what}: {}",
            last.chars().take(300).collect::<String>()
        ))
    }
}

/// The reason in a `--json` error of Wrangler (`{"error": {"text", "notes": [{"text"}]}}`).
fn json_error(stdout: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    let e = v.get("error")?;
    let notes = e["notes"].as_array().into_iter().flatten();
    let said: Vec<&str> = notes
        .filter_map(|n| n["text"].as_str())
        .chain(e["text"].as_str())
        .collect();
    (!said.is_empty()).then(|| said.join(" / "))
}

impl Wrangler {
    /// A fresh empty folder to run in.
    fn bare(&self, args: &[&str]) -> Result<String, String> {
        self.run(&Scratch::new(None)?.0, args, None)
    }
}

/// `whoami --json` exits 0: there is a session (or `CLOUDFLARE_API_TOKEN`).
pub fn logged_in(w: &Wrangler) -> bool {
    Scratch::new(None).is_ok_and(|dir| {
        w.command(&dir.0, &["whoami", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// `wrangler login`: it opens the browser itself. Its output goes through a pipe (standard output
/// may be `--protocol jsonl`'s), and the first `https://` link it prints goes to `on_url`.
pub fn login(w: &Wrangler, on_url: &mut dyn FnMut(&str)) -> Result<(), String> {
    use std::io::{BufRead, BufReader};
    let dir = Scratch::new(None)?;
    let mut child = w
        .command(&dir.0, &["login"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("wrangler login: no se pudo correr: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|pipe| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        })
    })
    .collect();
    drop(tx);
    let mut said = false;
    let mut last = Vec::new();
    for line in rx {
        if !said && let Some(url) = url_in(&line) {
            on_url(url);
            said = true;
        }
        last.push(line);
    }
    readers.into_iter().for_each(|r| drop(r.join()));
    let status = child.wait().map_err(|e| format!("wrangler login: {e}"))?;
    if status.success() {
        return Ok(());
    }
    let lines: Vec<&str> = last
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let tail = lines[lines.len().saturating_sub(2)..].join(" / ");
    Err(format!(
        "wrangler login no abrió la sesión ({status}): {tail}"
    ))
}

/// The first `https://` link in `line`, up to the first space.
fn url_in(line: &str) -> Option<&str> {
    let start = line.find("https://")?;
    line[start..].split_whitespace().next()
}

/// The accounts the session sees, as (name, id), from `whoami --json`.
pub fn accounts(w: &Wrangler) -> Result<Vec<(String, String)>, String> {
    let me = json_of(&w.bare(&["whoami", "--json"])?)?;
    Ok(me["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["name"].as_str()?.to_owned(), a["id"].as_str()?.to_owned())))
        .collect())
}

/// The accounts a Wrangler that cannot choose one names when it refuses: `d1 list` with no
/// terminal and several accounts says them as `` `name`: `id` ``; none when it lists the databases.
/// `whoami --json` can list fewer accounts than D1 sees, so the person is still asked.
pub fn accounts_from_refusal(w: &Wrangler) -> Vec<(String, String)> {
    let Ok(dir) = Scratch::new(None) else {
        return Vec::new();
    };
    w.command(&dir.0, &["d1", "list", "--json"])
        .stdin(Stdio::null())
        .output()
        .map(|o| {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&o.stderr),
                String::from_utf8_lossy(&o.stdout)
            );
            named_accounts(&text)
        })
        .unwrap_or_default()
}

/// `` `name`: `id` `` pairs in Wrangler's words, the id being 32 hex digits (not a placeholder
/// like `` `<account_id>` ``); each account once.
fn named_accounts(text: &str) -> Vec<(String, String)> {
    let parts: Vec<&str> = text.split('`').collect();
    let mut found: Vec<(String, String)> = Vec::new();
    // Inside backticks are the odd parts: name, then `: `, then the id.
    for i in (1..parts.len().saturating_sub(2)).step_by(2) {
        let (name, between, id) = (parts[i].trim(), parts[i + 1].trim(), parts[i + 2]);
        let is_id = id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit());
        if between == ":" && is_id && !name.is_empty() && !found.iter().any(|(_, x)| x == id) {
            found.push((name.to_owned(), id.to_owned()));
        }
    }
    found
}

/// The JSON a `--json` command printed: from the first line that starts with `[` or `{` (some
/// print a line before it, which may hold a `[` of its own).
fn json_of(out: &str) -> Result<Value, String> {
    let from = out
        .match_indices(['[', '{'])
        .map(|(i, _)| i)
        .find(|&i| i == 0 || out[..i].ends_with('\n'))
        .unwrap_or(0);
    serde_json::from_str(&out[from..])
        .map_err(|e| format!("wrangler contestó algo que no se entiende: {e}"))
}

/// The id (`uuid`) of the database `clio-memory` in `d1 list --json`, if there is one.
pub fn database_id(w: &Wrangler) -> Result<Option<String>, String> {
    let list = json_of(&w.bare(&["d1", "list", "--json"])?)?;
    Ok(list
        .as_array()
        .into_iter()
        .flatten()
        .find(|db| db["name"] == NAME)
        .and_then(|db| db["uuid"].as_str())
        .map(str::to_owned))
}

/// `d1 create clio-memory`; its id, as `d1 list` then says it.
pub fn create_database(w: &Wrangler) -> Result<String, String> {
    w.bare(&["d1", "create", NAME])?;
    database_id(w)?.ok_or_else(|| format!("wrangler d1 create no dejó la base {NAME}"))
}

/// Where D1's log stands, read before any Wrangler write: whose it is is told by its last operation
/// (and the writer it names), never by a device's name alone.
#[derive(Debug, Default, PartialEq)]
pub struct D1Head {
    /// The device D1 names as the writer, if any.
    pub writer: Option<String>,
    /// Its last operation (0 without one) and that operation's hash (`meta.last_op_hash`).
    pub last_op: i64,
    pub last_op_hash: Option<String>,
    /// The Worker's address and version, as its last deploy wrote them in `meta` (v0.21.0 on;
    /// none from an older deploy).
    pub url: Option<String>,
    pub worker_version: Option<u32>,
}

/// D1's writer and last operation, with a read-only `--command`. A database without the tables yet
/// has none of them.
pub fn d1_head(w: &Wrangler, database_id: &str) -> Result<D1Head, String> {
    let dir = Scratch::new(Some(database_id))?;
    let sql = "SELECT (SELECT name FROM devices WHERE writer = 1) AS writer, \
               (SELECT COALESCE(MAX(id), 0) FROM operations) AS last_op, \
               (SELECT value FROM meta WHERE key = 'last_op_hash') AS last_op_hash, \
               (SELECT value FROM meta WHERE key = 'url') AS url, \
               (SELECT value FROM meta WHERE key = 'worker_version') AS worker_version";
    let out = match w.run(
        &dir.0,
        &[
            "d1",
            "execute",
            NAME,
            "--remote",
            "--json",
            "--yes",
            "--command",
            sql,
        ],
        None,
    ) {
        Ok(out) => out,
        Err(e) if e.contains("no such table") => return Ok(D1Head::default()),
        Err(e) => return Err(e),
    };
    let row = &json_of(&out)?[0]["results"][0];
    let text = |k: &str| row[k].as_str().map(str::to_owned);
    Ok(D1Head {
        writer: text("writer"),
        last_op: row["last_op"]
            .as_i64()
            .ok_or("wrangler contestó algo que no se entiende: sin last_op")?,
        last_op_hash: text("last_op_hash"),
        url: text("url"),
        worker_version: text("worker_version").and_then(|v| v.parse().ok()),
    })
}

/// SQL's quoting of `text` as a string literal.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// One write to the database with `--command`, in a folder bound to it.
fn execute(w: &Wrangler, database_id: &str, sql: &str) -> Result<String, String> {
    let dir = Scratch::new(Some(database_id))?;
    w.run(
        &dir.0,
        &[
            "d1",
            "execute",
            NAME,
            "--remote",
            "--json",
            "--yes",
            "--command",
            sql,
        ],
        None,
    )
}

/// The schema of this binary applied to the database (`CREATE … IF NOT EXISTS`: safe again).
pub fn apply_schema(w: &Wrangler, database_id: &str) -> Result<(), String> {
    let dir = Scratch::new(Some(database_id))?;
    w.run(
        &dir.0,
        &[
            "d1",
            "execute",
            NAME,
            "--remote",
            "--file",
            "schema.sql",
            "--yes",
        ],
        None,
    )
    .map(drop)
}

/// A device's own key into `device_keys`: only `hash` (the key's sha256, hex), under the first
/// of `names` no other key holds. The name it got.
pub fn add_key(
    w: &Wrangler,
    database_id: &str,
    hash: &str,
    names: impl IntoIterator<Item = String>,
) -> Result<String, String> {
    let mut last = String::new();
    for name in names {
        let sql = format!(
            "INSERT INTO device_keys(hash, device, at) VALUES ({}, {}, unixepoch())",
            quoted(hash),
            quoted(&name)
        );
        match execute(w, database_id, &sql) {
            Ok(_) => return Ok(name),
            // another device has that name: the next one
            Err(e) if e.contains("UNIQUE") && e.contains("device_keys.device") => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(format!("no quedó un nombre libre para este equipo: {last}"))
}

/// Whether `hash` (a key's sha256, hex) is a device's own key in `device_keys`: a device that
/// joined with one never sets it as the Worker's `CLIO_TOKEN` (that would cut off every device
/// holding the Worker's own). A database without the table has none.
pub fn has_key(w: &Wrangler, database_id: &str, hash: &str) -> Result<bool, String> {
    let sql = format!(
        "SELECT COUNT(*) AS n FROM device_keys WHERE hash = {}",
        quoted(hash)
    );
    match execute(w, database_id, &sql) {
        Ok(out) => Ok(json_of(&out)?[0]["results"][0]["n"].as_i64().unwrap_or(0) > 0),
        Err(e) if e.contains("no such table") => Ok(false),
        Err(e) => Err(e),
    }
}

/// A device's key out of `device_keys` again (a join that did not end with it).
pub fn remove_key(w: &Wrangler, database_id: &str, hash: &str) -> Result<(), String> {
    let sql = format!("DELETE FROM device_keys WHERE hash = {}", quoted(hash));
    execute(w, database_id, &sql).map(drop)
}

/// A key's sha256, in hex: what `device_keys` keeps of it.
pub fn key_hash(token: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What a deploy notes in `meta` for a device that joins through Wrangler: the Worker's address
/// and its version.
fn note_deploy(w: &Wrangler, database_id: &str, url: &str) -> Result<(), String> {
    let sql = format!(
        "INSERT INTO meta(key, value) VALUES ('url', {}), ('worker_version', '{}') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        quoted(url),
        crate::cloud::WORKER_VERSION
    );
    execute(w, database_id, &sql).map(drop)
}

/// How a deploy goes: the token, set as the secret `CLIO_TOKEN` (none: the secret already there
/// stays, as for a device that joins with its own key and never holds it), and the address the
/// cloud is known by (none: the one `deploy` printed), which goes into `meta`.
#[derive(Clone, Copy, Default)]
pub struct Deploy<'a> {
    pub token: Option<&'a str>,
    pub url: Option<&'a str>,
}

/// The Worker, deployed with the files of this binary bound to `database_id`: the schema applied
/// (`CREATE … IF NOT EXISTS`), `deploy`, the token as the secret `CLIO_TOKEN`, then its address
/// and version in `meta`. Its address: the first `https://….workers.dev` `deploy` printed.
pub fn deploy(w: &Wrangler, database_id: &str, how: Deploy) -> Result<String, String> {
    deploy_in(w, &Scratch::new(Some(database_id))?, database_id, how)
}

/// Whether this binary carries the hive's files.
pub fn has_hive() -> bool {
    HIVE_FILES.is_some()
}

/// `deploy`, with the hive (delivery 2) in place of the Worker of delivery 1, under the same
/// name: its Durable Object keeps the memory, and the database stays its readable copy.
pub fn deploy_hive(w: &Wrangler, database_id: &str, how: Deploy) -> Result<String, String> {
    let files = HIVE_FILES.ok_or(
        "este clio-memory no trae la colmena: compílalo con `--features hive-worker` (cloud/hive/package.sh primero)",
    )?;
    deploy_in(
        w,
        &Scratch::with(&files, Some(database_id))?,
        database_id,
        how,
    )
}

fn deploy_in(
    w: &Wrangler,
    dir: &Scratch,
    database_id: &str,
    how: Deploy,
) -> Result<String, String> {
    w.run(
        &dir.0,
        &[
            "d1",
            "execute",
            NAME,
            "--remote",
            "--file",
            "schema.sql",
            "--yes",
        ],
        None,
    )?;
    let out = w.run(&dir.0, &["deploy"], None)?;
    let url =
        worker_url(&out).ok_or("wrangler deploy no dijo la dirección del Worker (…workers.dev)")?;
    if let Some(token) = how.token {
        w.run(&dir.0, &["secret", "put", "CLIO_TOKEN"], Some(token))?;
    }
    note_deploy(w, database_id, how.url.unwrap_or(&url))?;
    Ok(url)
}

/// The first `https://<…>.workers.dev` in `out`.
fn worker_url(out: &str) -> Option<String> {
    out.split_whitespace()
        .filter(|w| w.starts_with("https://"))
        .map(|w| w.trim_end_matches(|c: char| !c.is_ascii_alphanumeric()))
        .find(|w| w.ends_with(".workers.dev"))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_json_error_says_its_notes() {
        // as Wrangler 4.169 prints a refused INSERT with --json
        let out = r#"{
  "error": {
    "text": "A request to the Cloudflare API (/accounts/x/d1/database/y/query) failed.",
    "notes": [{ "text": "UNIQUE constraint failed: device_keys.device: SQLITE_CONSTRAINT" }],
    "kind": "error",
    "code": 7500
  }
}"#;
        let said = json_error(out).expect("an error");
        assert!(
            said.starts_with("UNIQUE constraint failed: device_keys.device"),
            "{said}"
        );
        assert_eq!(json_error(r#"[{"results":[],"success":true}]"#), None);
        assert_eq!(json_error("✘ [ERROR] no"), None);
    }

    #[test]
    fn sql_strings_are_quoted() {
        assert_eq!(quoted("ana"), "'ana'");
        assert_eq!(quoted("o'neil"), "'o''neil'");
    }

    #[test]
    fn the_workers_address_is_the_first_workers_dev() {
        let out = "Uploaded clio-memory (1.2 sec)\nSee https://developers.cloudflare.com/x\nDeployed clio-memory triggers (0.3 sec)\n  https://clio-memory.ana.workers.dev\n  https://otro.ana.workers.dev\n";
        assert_eq!(
            worker_url(out).as_deref(),
            Some("https://clio-memory.ana.workers.dev")
        );
        assert_eq!(
            worker_url("at https://clio-memory.ana.workers.dev/.").as_deref(),
            Some("https://clio-memory.ana.workers.dev")
        );
        assert_eq!(worker_url("https://example.com only"), None);
    }

    #[test]
    fn the_login_link_is_the_first_https_word() {
        assert_eq!(
            url_in(
                "Opening a link in your default browser: https://dash.cloudflare.com/oauth2/auth?a=b&c=d"
            ),
            Some("https://dash.cloudflare.com/oauth2/auth?a=b&c=d")
        );
        assert_eq!(url_in("Attempting to login via OAuth..."), None);
    }

    #[test]
    fn the_json_starts_at_a_line_that_opens_with_a_bracket() {
        let out =
            "▲ [WARNING] a newer wrangler is out\n[{\"uuid\":\"u\",\"name\":\"clio-memory\"}]\n";
        assert_eq!(json_of(out).expect("json")[0]["uuid"], "u");
        assert!(json_of("[WARNING] only words").is_err());
        let me = "▲ [WARNING] old\n{\"loggedIn\":true,\"accounts\":[]}\n";
        assert_eq!(json_of(me).expect("json")["loggedIn"], true);
    }

    #[test]
    fn the_accounts_are_read_from_wranglers_refusal() {
        let a = "0123456789abcdef0123456789abcdef";
        let b = "fedcba9876543210fedcba9876543210";
        let refusal = format!(
            "✘ [ERROR] More than one account available but unable to select one in non-interactive mode.\n\
             Available accounts are (`<name>`: `<account_id>`):\n  `Mi cuenta`: `{a}`\n  `Medio`: `{b}`\n"
        );
        let want = vec![
            ("Mi cuenta".to_owned(), a.to_owned()),
            ("Medio".to_owned(), b.to_owned()),
        ];
        assert_eq!(named_accounts(&refusal), want);
        // As one line, the way a step shows it.
        assert_eq!(
            named_accounts(&format!("`Mi cuenta`: `{a}` / `Medio`: `{b}`")),
            want
        );
        assert!(named_accounts("no accounts here: `x`").is_empty());
    }

    #[test]
    fn npx_stands_in_for_wrangler() {
        let t = std::env::temp_dir().join(format!("clio-wr-{}", std::process::id()));
        let (a, b) = (t.join("a"), t.join("b"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d).expect("dir");
        }
        // npm's programs on Windows are `.cmd`
        let exe = |name: &str| {
            let p = b.join(if cfg!(windows) {
                format!("{name}.cmd")
            } else {
                name.to_owned()
            });
            std::fs::write(&p, "#!/bin/sh\n").expect("write");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("mode");
            }
            p
        };
        let path = std::env::join_paths([&a, &b]).expect("path");
        assert_eq!(find_wrangler(&path), None);
        let npx = exe("npx");
        let w = find_wrangler(&path).expect("npx");
        assert_eq!(
            (w.program, w.prefix),
            (npx, vec!["--yes".into(), "wrangler@4".to_owned()])
        );
        let wrangler = exe("wrangler");
        assert_eq!(find_wrangler(&path).expect("wrangler").program, wrangler);
        let _ = std::fs::remove_dir_all(&t);
    }
}
