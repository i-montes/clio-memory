//! Fake agent programs (`claude`, `codex`, `gemini`) for the setup tests. Each one appends its
//! arguments to `<dir>/<name>.log`, one per line and a `----` line after each call, so an argument
//! with a space in it is seen whole; and each answers `mcp get` the way the real one does.

use std::path::{Path, PathBuf};

/// The `sh` that logs the call and defines `json_args` (its arguments as a JSON array of strings).
fn prelude(dir: &Path, name: &str) -> String {
    format!(
        r#"#!/bin/sh
for a in "$@"; do printf '%s\n' "$a"; done >> '{log}'
echo ---- >> '{log}'
json_args() {{
  sep=''; printf '['
  for a in "$@"; do printf '%s"%s"' "$sep" "$a"; sep=','; done
  printf ']'
}}
"#,
        log = dir.join(format!("{name}.log")).display()
    )
}

fn write_program(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let bin = dir.join(name);
    std::fs::write(&bin, format!("{}{body}", prelude(dir, name))).unwrap();
    executable(&bin);
    bin
}

/// The calls a fake received, each one as its list of arguments.
pub fn calls(dir: &Path, name: &str) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(dir.join(format!("{name}.log"))).unwrap_or_default();
    text.split_terminator("----\n")
        .map(|call| call.lines().map(str::to_owned).collect())
        .collect()
}

/// Where the fake `claude` keeps what `mcp get` prints.
pub fn claude_registry(dir: &Path) -> PathBuf {
    dir.join("claude.registered")
}

/// The scope line `claude mcp get` prints for a server in the user's config.
pub const CLAUDE_USER_SCOPE: &str = "User config (available in all your projects)";
/// The same for one in the local config of the current directory.
pub const CLAUDE_LOCAL_SCOPE: &str = "Local config (private to you in this project)";

/// What Claude Code's `claude mcp get clio-memory` prints for a stdio server, as recorded (the
/// format in its bundle: `Command:` and `Args:` on lines of their own, the arguments joined by
/// spaces). `remove_scope` is the `-s` of the last line (`user`, `local`).
pub fn claude_get_output(scope: &str, remove_scope: &str, command: &str, args: &str) -> String {
    format!(
        "clio-memory:\n  Scope: {scope}\n  Status: ✔ Connected\n  Type: stdio\n  Command: {command}\n  Args: {args}\n  Environment:\n\nTo remove this server, run: claude mcp remove clio-memory -s {remove_scope}\n"
    )
}

/// A fake `claude`: `mcp add --scope user clio-memory -- <cmd> <args>` registers, `mcp get`
/// prints it (exit 1 when there is none), `mcp remove --scope user` forgets it (and fails, as the
/// real one does, when what is there is not in the user's scope).
pub fn fake_claude_mcp(dir: &Path) -> PathBuf {
    let reg = claude_registry(dir);
    write_program(
        dir,
        "claude",
        &format!(
            r#"reg='{reg}'
case "$1 $2" in
  "mcp get") [ -f "$reg" ] && cat "$reg" && exit 0
    echo "No MCP server found with name: $3" >&2; exit 1;;
  "mcp add") shift 6; cmd=$1; shift
    printf 'clio-memory:\n  Scope: User config (available in all your projects)\n  Status: ✔ Connected\n  Type: stdio\n  Command: %s\n  Args: %s\n  Environment:\n\nTo remove this server, run: claude mcp remove clio-memory -s user\n' "$cmd" "$*" > "$reg";;
  "mcp remove") grep -q 'Scope: User config' "$reg" 2>/dev/null \
      || {{ echo "No user-scoped MCP server found with name: $3" >&2; exit 1; }}
    rm -f "$reg";;
esac
"#,
            reg = reg.display()
        ),
    )
}

/// Where the fake `codex` keeps its server: in `CODEX_HOME`, as the real one keeps its config.
pub fn codex_registry(codex_home: &Path) -> PathBuf {
    codex_home.join("fake-mcp.json")
}

/// What `codex mcp get <name> --json` printed on codex-cli 0.159.2 for
/// `codex mcp add clio-memory-probe -- /bin/true mcp`.
pub fn codex_get_json(command: &str, args: &[&str]) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "name": "clio-memory",
        "enabled": true,
        "disabled_reason": null,
        "transport": {
            "type": "stdio",
            "command": command,
            "args": args,
            "env": null,
            "env_vars": [],
            "cwd": null
        },
        "enabled_tools": null,
        "disabled_tools": null,
        "startup_timeout_sec": null,
        "tool_timeout_sec": null
    }))
    .unwrap()
}

/// A fake `codex` keeping its one server under `$CODEX_HOME`. With `fail_add`, `mcp add` exits 1.
pub fn fake_codex(dir: &Path, fail_add: bool) -> PathBuf {
    let add = if fail_add {
        r#"echo "Error: could not write config.toml" >&2; exit 1"#
    } else {
        r#"shift 4; cmd=$1; shift
    printf '{"name":"clio-memory","enabled":true,"disabled_reason":null,"transport":{"type":"stdio","command":"%s","args":%s,"env":null,"env_vars":[],"cwd":null},"enabled_tools":null,"disabled_tools":null,"startup_timeout_sec":null,"tool_timeout_sec":null}\n' "$cmd" "$(json_args "$@")" > "$reg""#
    };
    write_program(
        dir,
        "codex",
        &format!(
            r#"[ -n "$CODEX_HOME" ] || {{ echo "CODEX_HOME not passed" >&2; exit 3; }}
reg="$CODEX_HOME/fake-mcp.json"
case "$1 $2" in
  "mcp get") [ -f "$reg" ] && cat "$reg" && exit 0
    echo "Error: No MCP server named '$3' found." >&2; exit 1;;
  "mcp add") {add};;
  "mcp remove") rm -f "$reg"; echo "Removed global MCP server '$3'.";;
esac
"#
        ),
    )
}

/// A fake `gemini`: `mcp add -s user clio-memory <cmd> <args>` writes `~/.gemini/settings.json`
/// (the documented `mcpServers.<name>.{command,args}`), `mcp remove -s user clio-memory` empties it.
pub fn fake_gemini(dir: &Path, home: &Path) -> PathBuf {
    let settings = home.join(".gemini/settings.json");
    write_program(
        dir,
        "gemini",
        &format!(
            r#"settings='{settings}'
mkdir -p "$(dirname "$settings")"
case "$1 $2" in
  "mcp add") shift 5; cmd=$1; shift
    printf '{{"mcpServers":{{"clio-memory":{{"command":"%s","args":%s}}}}}}\n' "$cmd" "$(json_args "$@")" > "$settings";;
  "mcp remove") printf '{{"mcpServers":{{}}}}\n' > "$settings";;
esac
"#,
            settings = settings.display()
        ),
    )
}

/// A fake `curl` that answers as the cloud's Worker: it appends what it reads on stdin (its
/// `--config`) to `<dir>/curl.log`, with a `----` line after each call, runs `before` (shell,
/// e.g. `sleep 2`, `exit 6`, `writer='"otro"'` for another device writing, `worker_version=0`
/// for an older Worker, `protocol=0` for one of another protocol, or `last_op=9` and
/// `last_op_hash='"h"'` for a log that far), then answers a `GET` with an empty cloud and anything
/// else with `{"ok":true}`. Its `PATH` is its own, so
/// the `PATH` it is found on can be its folder alone.
pub fn fake_cloud_curl(dir: &Path, before: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let bin = dir.join("curl");
    std::fs::write(
        &bin,
        format!(
            r#"#!/bin/sh
PATH=/usr/bin:/bin
config=$(cat)
printf '%s\n----\n' "$config" >> '{log}'
writer=null
worker_version=3
protocol=1
last_op=0
last_op_hash=null
{before}
case "$config" in
  *'request = "GET"'*) printf '%s\n200' "{{\"protocol\":$protocol,\"worker_version\":$worker_version,\"writer\":$writer,\"last_op\":$last_op,\"last_decision\":0,\"last_op_hash\":$last_op_hash,\"tables\":{{}}}}";;
  *) printf '%s\n200' '{{"ok":true}}';;
esac
"#,
            log = dir.join("curl.log").display()
        ),
    )
    .unwrap();
    executable(&bin);
    bin
}

/// The `--config` of each call the fake `curl` received.
pub fn cloud_calls(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join("curl.log")).unwrap_or_default();
    text.split_terminator("----\n").map(str::to_owned).collect()
}

/// The calls that uploaded operations (`POST /v1/ops`).
pub fn posted_ops(dir: &Path) -> Vec<String> {
    cloud_calls(dir)
        .into_iter()
        .filter(|c| c.contains("/v1/ops\""))
        .collect()
}

/// `<data>/cloud.json` linking `data` to a cloud the fake `curl` plays, as the device `portatil`.
pub fn link_fake_cloud(data: &Path) {
    clio_memory::cloud::save(
        data,
        &clio_memory::cloud::Config {
            url: "https://nube.test".into(),
            token: "ab".repeat(32),
            device: "portatil".into(),
            account: None,
            hive: false,
        },
    )
    .unwrap();
}

/// What the fake `wrangler` finds when it starts. Each is a file in its folder (`session`,
/// `database`, `deploy-fails`, `writer`), so a test can add or take one away between runs; so is
/// D1's last operation, `<dir>/last_op` (`<id> <last_op_hash>`; none: an empty log), what the
/// last deploy wrote in `meta` (`<dir>/meta_url`, `<dir>/meta_version`) and the device names
/// `device_keys` already holds (`<dir>/taken`, one a line). The keys it was given go to
/// `<dir>/keys` (and those taken out again to `<dir>/removed`), the writes to `meta` to
/// `<dir>/meta`; the hashes `device_keys` holds, as a
/// lookup sees them, are in `<dir>/own_keys` (one a line).
#[derive(Default)]
pub struct WranglerOpts {
    /// `whoami` answers (else only after `login`).
    pub session: bool,
    /// `d1 list` has the database `clio-memory`.
    pub database: bool,
    /// `deploy` fails.
    pub deploy_fails: bool,
    /// The device D1's `devices` names as the writer.
    pub writer: Option<&'static str>,
    /// The session sees two accounts (`FAKE_ACCOUNT_A`, `FAKE_ACCOUNT_B`): like Wrangler, every
    /// call but `whoami` then fails without `CLOUDFLARE_ACCOUNT_ID`, naming both, and the one it got
    /// goes to `<dir>/account`. Like Wrangler 4.83 on a Mac, `whoami` lists only the first.
    pub accounts: bool,
}

/// The accounts of `WranglerOpts::accounts`.
pub const FAKE_ACCOUNT_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const FAKE_ACCOUNT_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// The id of the database the fake `wrangler` lists.
pub const FAKE_DATABASE_ID: &str = "0f0e0d0c-1111-2222-3333-444455556666";
/// The Worker's address the fake `wrangler deploy` prints.
pub const FAKE_WORKER_URL: &str = "https://clio-memory.una-cuenta.workers.dev";

/// A fake `wrangler` (Wrangler 4's commands and answers): it logs its arguments to
/// `<dir>/wrangler.log` like the other fakes, keeps what `secret put` read on its standard input in
/// `<dir>/secret`, and the `wrangler.jsonc` it deployed in `<dir>/deployed.jsonc`.
pub fn fake_wrangler(dir: &Path, opts: WranglerOpts) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let mark = |name: &str, on: bool| {
        if on {
            std::fs::write(dir.join(name), "").unwrap();
        }
    };
    mark("session", opts.session);
    mark("database", opts.database);
    mark("deploy-fails", opts.deploy_fails);
    mark("accounts", opts.accounts);
    if let Some(w) = opts.writer {
        std::fs::write(dir.join("writer"), w).unwrap();
    }
    write_program(
        dir,
        "wrangler",
        &format!(
            r#"PATH=/usr/bin:/bin
d='{dir}'
if [ -f "$d/accounts" ]; then
  case "$1 $2" in
    "whoami --json") [ -f "$d/session" ] && {{ echo '{{"loggedIn":true,"accounts":[{{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":"Cuenta A"}}]}}'; exit 0; }};;
    "login "*) ;;
    *) [ -n "$CLOUDFLARE_ACCOUNT_ID" ] || {{ printf '%s\\n' "More than one account available but unable to select one in non-interactive mode." 'Available accounts are (`<name>`: `<account_id>`):' '  `Cuenta A`: `aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa`' '  `Cuenta B`: `bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb`' >&2; exit 1; }}
      echo "$CLOUDFLARE_ACCOUNT_ID" >> "$d/account";;
  esac
fi
case "$1 $2" in
  "whoami --json") [ -f "$d/session" ] || {{ echo "You are not authenticated. Please run wrangler login." >&2; exit 1; }}
    echo '{{"loggedIn":true}}';;
  "login "*) echo "Opening a link in your default browser: https://dash.cloudflare.com/oauth2/auth?state=prueba"; touch "$d/session";;
  "d1 list") if [ -f "$d/database" ]; then echo '[{{"uuid":"{id}","name":"clio-memory"}}]'; else echo '[]'; fi;;
  "d1 create") touch "$d/database"; echo "Successfully created DB 'clio-memory'";;
  "d1 execute") case "$*" in
      *"INSERT INTO device_keys"*) printf '%s\n' "$*" >> "$d/keys"
        if [ -f "$d/taken" ]; then while read -r name; do
          case "$*" in *"'$name', unixepoch()"*)
            # as the real one with --json: the reason in a note of a JSON error on stdout, and
            # only the log's path on stderr
            printf '{{\n  "error": {{\n    "text": "A request to the Cloudflare API (/accounts/a/d1/database/{id}/query) failed.",\n    "notes": [\n      {{\n        "text": "UNIQUE constraint failed: device_keys.device: SQLITE_CONSTRAINT (extended: SQLITE_CONSTRAINT_UNIQUE) [code: 7500]"\n      }}\n    ],\n    "kind": "error",\n    "code": 7500,\n    "accountTag": "a"\n  }}\n}}\n'
            echo "🪵  Logs were written to \"/tmp/wrangler.log\"" >&2; exit 1;; esac
        done < "$d/taken"; fi
        echo '[{{"results":[],"success":true}}]';;
      *"DELETE FROM device_keys"*) printf '%s\n' "$*" >> "$d/removed"; echo '[{{"results":[],"success":true}}]';;
      *"FROM device_keys WHERE hash"*) n=0
        for h in $(cat "$d/own_keys" 2>/dev/null); do case "$*" in *"'$h'"*) n=1;; esac; done
        printf '[{{"results":[{{"n":%s}}],"success":true}}]' "$n";;
      *"INSERT INTO meta"*) printf '%s\n' "$*" >> "$d/meta"; echo '[{{"results":[],"success":true}}]';;
      *--command*) w=$(cat "$d/writer" 2>/dev/null); n=0; h=null; u=null; v=null
        if [ -n "$w" ]; then w="\"$w\""; else w=null; fi
        if [ -f "$d/last_op" ]; then read -r n h < "$d/last_op"; h="\"$h\""; fi
        if [ -f "$d/meta_url" ]; then u="\"$(cat "$d/meta_url")\""; fi
        if [ -f "$d/meta_version" ]; then v="\"$(cat "$d/meta_version")\""; fi
        printf '[{{"results":[{{"writer":%s,"last_op":%s,"last_op_hash":%s,"url":%s,"worker_version":%s}}],"success":true}}]' "$w" "$n" "$h" "$u" "$v";;
      *) cp schema.sql "$d/schema.applied";;
    esac;;
  "deploy ") if [ -f "$d/deploy-fails" ]; then echo "A request to the Cloudflare API failed." >&2; exit 1; fi
    cp wrangler.jsonc "$d/deployed.jsonc"
    printf 'Uploaded clio-memory
Deployed clio-memory triggers
  {url}
Current Version ID: 1
';;
  "secret put") cat > "$d/secret"; echo "Success! Uploaded secret CLIO_TOKEN";;
  *) echo "fake wrangler: $*" >&2; exit 2;;
esac
"#,
            dir = dir.display(),
            id = FAKE_DATABASE_ID,
            url = FAKE_WORKER_URL,
        ),
    )
}

/// `node cloud/dev-server.mjs` on a free port of this machine, stopped on drop.
pub struct DevCloud {
    child: std::process::Child,
    pub url: String,
    pub token: String,
}

impl Drop for DevCloud {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A dev cloud, or `None` with a notice when `node` is missing; with `CLIO_MEMORY_REQUIRE_NODE=1`
/// a missing `node` fails the test instead.
pub fn dev_cloud() -> Option<DevCloud> {
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    let has_node = Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_node {
        assert!(
            std::env::var("CLIO_MEMORY_REQUIRE_NODE").as_deref() != Ok("1"),
            "CLIO_MEMORY_REQUIRE_NODE=1 and there is no node"
        );
        eprintln!("skipped: no node on the PATH to serve cloud/dev-server.mjs");
        return None;
    }
    // built at run time so no token-shaped literal sits in the repository
    let token = "ef".repeat(32);
    let mut child = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/cloud/dev-server.mjs"))
        .env("CLIO_TOKEN", &token)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    // keep reading what it prints, so a later line cannot fail on a closed pipe
    std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
    let url = line
        .trim()
        .strip_prefix("listening ")
        .unwrap_or_else(|| panic!("dev-server said {line:?}"))
        .to_owned();
    Some(DevCloud { child, url, token })
}

/// A fake program is a `sh` script: runnable on Unix only (the tests that call one are skipped on
/// Windows).
fn executable(bin: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = bin;
}
