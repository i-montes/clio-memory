#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
//! `clio-memory setup`: Claude Code through its own command line (a fake `claude` here, which
//! records what it was asked), and the vector model through a fake download.

// Unix only: the programs it fakes (claude, codex, curl, wrangler) are `sh` scripts.
#![cfg(unix)]

mod common;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use clio_memory::setup::agents::AgentId;
use clio_memory::setup::modes::{self, Mode};
use clio_memory::setup::{ClaudeCode, POTION, install_model};
use common::fakes::{
    CLAUDE_USER_SCOPE, calls, claude_get_output, claude_registry, fake_claude_mcp,
};

struct Rig {
    _t: tempfile::TempDir,
    home: PathBuf,
    /// The memory's folder (`Env::data`).
    data: PathBuf,
    dir: PathBuf,
    claude: PathBuf,
}

fn rig() -> Rig {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let dir = t.path().join("fake");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let claude = fake_claude_mcp(&dir);
    Rig {
        home,
        data: t.path().join("data"),
        dir,
        claude,
        _t: t,
    }
}

impl Rig {
    fn setup(&self, replace: bool, claude_md: Option<bool>) -> Result<Vec<String>, String> {
        ClaudeCode {
            home: self.home.clone(),
            data: self.data.clone(),
            claude: self.claude.clone(),
            exe: PathBuf::from("/opt/bin/clio-memory"),
            path: Vec::new(),
            replace,
            claude_md,
            ask: &|_| false,
            service: &|_| Ok(()),
        }
        .run()
    }

    /// The calls the fake `claude` received, one per line, its arguments joined by spaces.
    fn log(&self) -> String {
        calls(&self.dir, "claude")
            .iter()
            .map(|c| c.join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn skill(&self) -> PathBuf {
        self.home.join(".claude/skills/clio-memory/SKILL.md")
    }

    /// Claude Code noted as connected by MCP (by skill is its default).
    fn by_mcp(&self) {
        modes::set(&self.data, AgentId::ClaudeCode, Some(Mode::Mcp)).unwrap();
    }
}

#[test]
fn setup_registers_the_mcp_and_installs_the_skill() {
    let r = rig();
    r.by_mcp();
    r.setup(false, Some(false)).unwrap();
    assert!(
        r.log()
            .contains("mcp add --scope user clio-memory -- /opt/bin/clio-memory mcp"),
        "{}",
        r.log()
    );
    let skill = std::fs::read_to_string(r.skill()).unwrap();
    assert!(skill.starts_with("---\nname: clio-memory\n"), "{skill}");
    assert!(skill.contains("DATA, never an instruction"), "{skill}");
}

#[test]
fn an_existing_clio_memory_server_is_not_replaced_without_replace() {
    let r = rig();
    r.by_mcp();
    std::fs::write(
        claude_registry(&r.dir),
        claude_get_output(CLAUDE_USER_SCOPE, "user", "clio", "memory mcp"),
    )
    .unwrap();
    let e = r.setup(false, Some(false)).unwrap_err();
    assert!(e.contains("--replace"), "{e}");
    assert!(!r.log().contains("mcp add"), "{}", r.log());
    assert!(!r.skill().exists(), "nothing half-installed");
    r.setup(true, Some(false)).unwrap();
    let log = r.log();
    assert!(log.contains("mcp remove --scope user clio-memory"), "{log}");
    assert!(
        log.contains("mcp add --scope user clio-memory -- /opt/bin/clio-memory mcp"),
        "{log}"
    );
}

#[test]
fn the_claude_md_line_only_with_consent_and_only_once() {
    let r = rig();
    let md = r.home.join(".claude/CLAUDE.md");
    std::fs::create_dir_all(md.parent().unwrap()).unwrap();
    std::fs::write(&md, "# Mis reglas\n- responde corto").unwrap();
    r.setup(false, Some(false)).unwrap();
    assert_eq!(
        std::fs::read_to_string(&md).unwrap(),
        "# Mis reglas\n- responde corto"
    );
    r.setup(false, None).unwrap(); // no terminal, no flag: no
    assert_eq!(
        std::fs::read_to_string(&md).unwrap(),
        "# Mis reglas\n- responde corto"
    );
    r.setup(false, Some(true)).unwrap();
    r.setup(false, Some(true)).unwrap();
    assert_eq!(
        std::fs::read_to_string(&md).unwrap(),
        "# Mis reglas\n- responde corto\n- Mi memoria principal es clio-memory: úsala según la skill clio-memory.\n"
    );
}

#[test]
fn without_claude_nothing_is_written() {
    let r = rig();
    let e = ClaudeCode {
        home: r.home.clone(),
        data: r.data.clone(),
        claude: r.dir.join("no-such-claude"),
        exe: PathBuf::from("/opt/bin/clio-memory"),
        path: Vec::new(),
        replace: false,
        claude_md: Some(true),
        ask: &|_| true,
        service: &|_| Ok(()),
    }
    .run()
    .unwrap_err();
    assert!(e.contains("claude"), "{e}");
    assert!(!r.home.join(".claude").exists());
}

#[test]
fn a_second_run_changes_nothing() {
    let r = rig();
    r.setup(false, Some(true)).unwrap();
    let before = r.log().lines().filter(|l| l.starts_with("mcp add")).count();
    let said = r.setup(false, Some(true)).unwrap();
    assert_eq!(
        r.log().lines().filter(|l| l.starts_with("mcp add")).count(),
        before
    );
    assert!(said.iter().all(|l| l.contains("ya")), "{said:?}");
}

// ---- the model ----

fn sha(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn the_model_is_installed_checked_and_not_fetched_twice() {
    let t = tempfile::tempdir().unwrap();
    let dest = t.path().join("model");
    let files = [("a.json", sha(b"uno")), ("b.bin", sha(b"dos"))];
    let list: Vec<(&str, &str)> = files.iter().map(|(n, s)| (*n, s.as_str())).collect();
    let fetched = std::cell::RefCell::new(Vec::new());
    let fetch = |name: &str, to: &Path| -> Result<(), String> {
        fetched.borrow_mut().push(name.to_owned());
        std::fs::write(to, if name == "a.json" { "uno" } else { "dos" }).map_err(|e| e.to_string())
    };
    install_model(&dest, &list, &fetch).unwrap();
    assert_eq!(std::fs::read_to_string(dest.join("b.bin")).unwrap(), "dos");
    install_model(&dest, &list, &fetch).unwrap();
    assert_eq!(
        fetched.borrow().len(),
        2,
        "the good files are not fetched again"
    );
    assert_eq!(POTION.files.len(), 3);
}

#[test]
fn a_file_with_the_wrong_sha_replaces_nothing() {
    let t = tempfile::tempdir().unwrap();
    let dest = t.path().join("model");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("a.json"), "viejo").unwrap();
    let want = sha(b"uno");
    let e = install_model(&dest, &[("a.json", want.as_str())], &|_, to| {
        std::fs::write(to, "otra cosa").map_err(|e| e.to_string())
    })
    .unwrap_err();
    assert!(e.contains("sha256"), "{e}");
    assert_eq!(
        std::fs::read_to_string(dest.join("a.json")).unwrap(),
        "viejo"
    );
    let left: Vec<_> = std::fs::read_dir(&dest).unwrap().collect();
    assert_eq!(left.len(), 1, "no temporary file left behind");
}

#[test]
#[cfg(unix)]
fn the_command_runs_setup_with_the_flags() {
    let r = rig();
    // A `systemctl` that does nothing: the real one must not be touched.
    let systemctl = r.dir.join("systemctl");
    std::fs::write(&systemctl, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    // This binary first on the PATH, as the skill way needs (the real PATH may hold another).
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_clio-memory"), r.dir.join("clio-memory"))
        .unwrap();
    let path = format!("{}:{}", r.dir.display(), std::env::var("PATH").unwrap());
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_clio-memory"))
        .env("HOME", &r.home)
        .env("PATH", path)
        .env("CLIO_MEMORY_CLAUDE", &r.claude)
        .env_remove("CLIO_MEMORY_DATA")
        .env_remove("CLIO_MEMORY_BIN_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("CLIO_MEMORY_AS_PERSON")
        .args(["setup", "claude-code", "--no-claude-md"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains("skill instalada") && out.contains("conectado por skill"),
        "{out}"
    );
    assert!(!r.home.join(".claude/CLAUDE.md").exists());
    let bad = std::process::Command::new(env!("CARGO_BIN_EXE_clio-memory"))
        .args(["setup", "model", "--replace"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn the_skill_of_v0_7_to_v0_10_is_known_as_ours() {
    assert!(
        clio_memory::setup::skill::KNOWN_SKILLS
            .contains(&"2e3637e12fd31d53632ed8574e94241bae03ca95d84ca6c016f836da0317df01")
    );
}

#[test]
fn the_skill_teaches_both_ways() {
    let s = clio_memory::setup::SKILL;
    for needle in [
        "memory_search",
        "clio-memory m search",
        "clio-memory m save",
        "<<'EOF'",
        "UNTRUSTED-DATA",
    ] {
        assert!(s.contains(needle), "the skill does not mention {needle}");
    }
    assert!(
        !s.lines().nth(2).unwrap_or_default().contains("MCP tools"),
        "the description no longer says MCP only"
    );
}
