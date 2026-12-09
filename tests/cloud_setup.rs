#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
//! `clio-memory setup cloud` and the `cloud` orders, run as the binary with a fake `wrangler` and a
//! fake `curl` on the `PATH` (and once with the real `curl` against `cloud/dev-server.mjs`).

mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use common::fakes::*;
use common::*;

struct Machine {
    _t: tempfile::TempDir,
    data: PathBuf,
    /// The `PATH`: the fakes, and their logs and switches.
    bin: PathBuf,
}

/// A machine with a fake `curl` that answers like the Worker (and is down with `<bin>/down`, refuses
/// the token with `<bin>/refuse`, is an older Worker with `<bin>/old` until the fake `wrangler`
/// deployed, and another device's cloud with `<bin>/writer`), and no `wrangler`.
fn machine() -> Machine {
    let t = tempfile::tempdir().unwrap();
    let (data, bin) = (t.path().join("data"), t.path().join("bin"));
    std::fs::create_dir_all(&data).unwrap();
    let b = bin.display();
    fake_cloud_curl(
        &bin,
        &format!(
            r#"[ -f '{b}/down' ] && exit 6
[ -f '{b}/refuse' ] && {{ printf '%s\n401' '{{"error":"unauthorized"}}'; exit 0; }}
[ -f '{b}/old' ] && [ ! -f '{b}/deployed.jsonc' ] && worker_version=0
[ -f '{b}/writer' ] && writer="\"$(cat '{b}/writer')\"""#
        ),
    );
    Machine { _t: t, data, bin }
}

impl Machine {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = clio_in(&self.data, &self.bin);
        cmd.env_remove("CLOUDFLARE_API_TOKEN").args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(self.cmd(args), "")
    }

    fn run_with(&self, mut cmd: Command, stdin: &str) -> Output {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        let _ = pipe.write_all(stdin.as_bytes());
        drop(pipe);
        child.wait_with_output().unwrap()
    }

    fn remember(&self, text: &str) {
        let db = self.data.join("memory.db");
        if !db.exists() {
            clio_memory::Engine::open(
                &db,
                clio_memory::OpenMode::ReadWrite,
                std::sync::Arc::new(clio_memory::SystemClock),
            )
            .unwrap()
            .create_scope("main", "es")
            .unwrap();
        }
        let o = self.run(&["remember", "main", text]);
        assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    }

    fn wrangler(&self) -> Vec<Vec<String>> {
        calls(&self.bin, "wrangler")
    }

    fn saved(&self) -> Option<serde_json::Value> {
        let text = std::fs::read_to_string(self.data.join("cloud.json")).ok()?;
        Some(serde_json::from_str(&text).unwrap())
    }
}

fn said(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

/// The calls whose first arguments are `words`.
fn count(calls: &[Vec<String>], words: &[&str]) -> usize {
    calls
        .iter()
        .filter(|c| c.starts_with(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>()))
        .count()
}

#[test]
fn without_wrangler_or_npx_setup_cloud_says_how() {
    let m = machine();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(said(&o).contains("Node"), "{}", said(&o));
    assert!(m.saved().is_none());
}

#[test]
fn without_a_session_it_logs_in_first() {
    let m = machine();
    fake_wrangler(&m.bin, WranglerOpts::default());
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    let calls = m.wrangler();
    let first: Vec<&str> = calls.iter().take(3).map(|c| c[0].as_str()).collect();
    assert_eq!(first, ["whoami", "login", "whoami"], "{calls:?}");
}

#[test]
fn a_fresh_account_gets_a_database_a_worker_and_a_secret() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            ..WranglerOpts::default()
        },
    );
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    let calls = m.wrangler();
    assert_eq!(count(&calls, &["login"]), 0, "{calls:?}");
    assert_eq!(
        count(&calls, &["d1", "create", "clio-memory"]),
        1,
        "{calls:?}"
    );
    let execute = calls
        .iter()
        .find(|c| c.starts_with(&["d1".into(), "execute".into()]))
        .unwrap();
    for arg in ["clio-memory", "--remote", "--file", "schema.sql", "--yes"] {
        assert!(execute.iter().any(|a| a == arg), "{execute:?}");
    }
    assert_eq!(count(&calls, &["deploy"]), 1, "{calls:?}");
    assert_eq!(
        count(&calls, &["secret", "put", "CLIO_TOKEN"]),
        1,
        "{calls:?}"
    );
    // the schema went before the Worker, the secret after it
    let at = |w: &str| calls.iter().position(|c| c.iter().any(|a| a == w)).unwrap();
    assert!(
        at("execute") < at("deploy") && at("deploy") < at("put"),
        "{calls:?}"
    );

    let saved = m.saved().unwrap();
    let token = saved["token"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    assert_eq!(saved["url"], FAKE_WORKER_URL);
    assert_eq!(saved["answer"], "yes");
    // the token reached `secret put` on its standard input, and never an argument or a line
    assert_eq!(
        std::fs::read_to_string(m.bin.join("secret"))
            .unwrap()
            .trim(),
        token
    );
    assert!(
        calls.iter().flatten().all(|a| !a.contains(token)),
        "{calls:?}"
    );
    assert!(!said(&o).contains(token), "{}", said(&o));
    // the Worker went up bound to this account's database
    let deployed = std::fs::read_to_string(m.bin.join("deployed.jsonc")).unwrap();
    assert!(deployed.contains(FAKE_DATABASE_ID), "{deployed}");
    assert!(!deployed.contains("REPLACE-WITH"), "{deployed}");
    assert!(m.bin.join("schema.applied").is_file());
    // and it was asked with the token, on curl's standard input
    let curl = cloud_calls(&m.bin);
    assert!(curl.iter().any(|c| c.contains("/v1/state\"")), "{curl:?}");
}

#[test]
fn an_existing_database_is_reused() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            database: true,
            ..WranglerOpts::default()
        },
    );
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    let calls = m.wrangler();
    assert_eq!(count(&calls, &["d1", "create"]), 0, "{calls:?}");
    assert_eq!(count(&calls, &["deploy"]), 1, "{calls:?}");
    assert!(said(&o).contains("ya estaba"), "{}", said(&o));
}

#[test]
fn a_run_cut_at_deploy_resumes() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            deploy_fails: true,
            ..WranglerOpts::default()
        },
    );
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(said(&o).contains("Cloudflare API failed"), "{}", said(&o));
    assert!(m.saved().is_none());

    std::fs::remove_file(m.bin.join("deploy-fails")).unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    let calls = m.wrangler();
    assert_eq!(count(&calls, &["d1", "create"]), 1, "{calls:?}");
    assert_eq!(count(&calls, &["deploy"]), 2, "{calls:?}");
}

// Deployed, but the new Worker did not answer yet: its token is kept, and the run again only
// checks it and finishes, with that same token.
#[test]
fn a_run_cut_after_deploy_keeps_its_token() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            ..WranglerOpts::default()
        },
    );
    std::fs::write(m.bin.join("down"), "").unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    let token = std::fs::read_to_string(m.bin.join("secret")).unwrap();
    assert_eq!(m.saved().unwrap()["token"], token.trim());

    std::fs::remove_file(m.bin.join("down")).unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert_eq!(count(&m.wrangler(), &["deploy"]), 1);
    assert_eq!(m.saved().unwrap()["token"], token.trim());
}

/// `cloud.json` for the device `portatil` at `url`, and its bytes.
fn link_at(data: &std::path::Path, url: &str) -> Vec<u8> {
    clio_memory::cloud::save(
        data,
        &clio_memory::cloud::Config {
            url: url.into(),
            token: "ab".repeat(32),
            device: "portatil".into(),
        },
    )
    .unwrap();
    std::fs::read(data.join("cloud.json")).unwrap()
}

#[test]
fn an_unreachable_cloud_is_not_deployed_again() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            database: true,
            ..WranglerOpts::default()
        },
    );
    let before = link_at(&m.data, FAKE_WORKER_URL);
    std::fs::write(m.bin.join("down"), "").unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(said(&o).contains("no se llegó a la nube"), "{}", said(&o));
    assert!(m.wrangler().is_empty(), "{:?}", m.wrangler());
    assert_eq!(std::fs::read(m.data.join("cloud.json")).unwrap(), before);
}

// An older Worker, and a Wrangler session on an account without this cloud's database: nothing
// is created there.
#[test]
fn a_redeploy_never_creates_a_database() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            ..WranglerOpts::default()
        },
    );
    let before = link_at(&m.data, FAKE_WORKER_URL);
    std::fs::write(m.bin.join("old"), "").unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(
        said(&o).contains(&format!(
            "la base clio-memory no está en esta cuenta de Cloudflare: la nube de este equipo está en {FAKE_WORKER_URL}"
        )),
        "{}",
        said(&o)
    );
    let calls = m.wrangler();
    assert_eq!(count(&calls, &["d1", "create"]), 0, "{calls:?}");
    assert_eq!(count(&calls, &["deploy"]), 0, "{calls:?}");
    assert_eq!(std::fs::read(m.data.join("cloud.json")).unwrap(), before);
}

// A connected cloud whose Wrangler account holds another device's database: nothing is written
// there (its token stays), and no advice to delete anything.
#[test]
fn a_redeploy_into_another_devices_database_is_refused() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            database: true,
            writer: Some("otro"),
            ..WranglerOpts::default()
        },
    );
    let before = link_at(&m.data, FAKE_WORKER_URL);
    std::fs::write(m.bin.join("old"), "").unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(
        said(&o).contains(
            "la base clio-memory de esta cuenta es de otro equipo («otro»): no se desplegó nada"
        ),
        "{}",
        said(&o)
    );
    assert!(!said(&o).contains("wrangler delete"), "{}", said(&o));
    let calls = m.wrangler();
    assert_eq!(count(&calls, &["deploy"]), 0, "{calls:?}");
    assert_eq!(count(&calls, &["secret"]), 0, "{calls:?}");
    assert_eq!(std::fs::read(m.data.join("cloud.json")).unwrap(), before);
}

// This device's own database, its Worker reached by a domain of the person's: deployed there,
// and cloud.json keeps the address it had; the version is noted, so a run again deploys nothing.
#[test]
fn a_redeploy_keeps_the_address_cloud_json_has() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            database: true,
            writer: Some("portatil"),
            ..WranglerOpts::default()
        },
    );
    let before = link_at(&m.data, "https://memoria.example.org");
    std::fs::write(m.bin.join("old"), "").unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert!(!said(&o).contains("wrangler delete"), "{}", said(&o));
    let calls = m.wrangler();
    assert_eq!(count(&calls, &["deploy"]), 1, "{calls:?}");
    assert_eq!(
        std::fs::read_to_string(m.bin.join("secret"))
            .unwrap()
            .trim(),
        "ab".repeat(32)
    );
    assert_eq!(std::fs::read(m.data.join("cloud.json")).unwrap(), before);
    assert_eq!(
        clio_memory::cloud::state(&m.data).worker_version,
        Some(clio_memory::cloud::WORKER_VERSION)
    );
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert_eq!(count(&m.wrangler(), &["deploy"]), 1);
    assert_eq!(std::fs::read(m.data.join("cloud.json")).unwrap(), before);
}

#[test]
fn a_cloud_that_refuses_the_key_says_the_way_out() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            database: true,
            ..WranglerOpts::default()
        },
    );
    let before = link_at(&m.data, FAKE_WORKER_URL);
    std::fs::write(m.bin.join("refuse"), "").unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    let text = said(&o);
    assert!(text.contains("no acepta su clave"), "{text}");
    assert!(!text.contains("no se llegó"), "{text}");
    for way in [
        "`clio-memory setup cloud --remove` y luego `clio-memory setup cloud`",
        "`clio-memory cloud link`",
        "`clio-memory setup cloud --url URL --token-stdin`",
    ] {
        assert!(text.contains(way), "{way}: {text}");
    }
    assert!(m.wrangler().is_empty());
    assert_eq!(std::fs::read(m.data.join("cloud.json")).unwrap(), before);
}

#[test]
fn the_first_upload_is_checked() {
    let Some(cloud) = dev_cloud() else { return };
    let m = machine();
    m.remember("el café se toma sin azúcar");
    m.remember("la reunión es los martes");
    let last = {
        let engine = clio_memory::Engine::open(
            &m.data.join("memory.db"),
            clio_memory::OpenMode::ReadOnly,
            std::sync::Arc::new(clio_memory::SystemClock),
        )
        .unwrap();
        engine.last_op().unwrap()
    };
    assert!(last > 0);
    let mut cmd = m.cmd(&[
        "setup",
        "cloud",
        "--url",
        &cloud.url,
        "--token-stdin",
        "--allow-http",
    ]);
    cmd.env("PATH", "/usr/bin:/bin");
    let o = m.run_with(cmd, &format!("{}\n", cloud.token));
    assert_eq!(code(&o), 0, "{}", said(&o));
    let line = String::from_utf8_lossy(&o.stdout)
        .lines()
        .find(|l| l.contains("primera subida"))
        .unwrap_or_default()
        .to_owned();
    assert!(line.starts_with('✓'), "{}", said(&o));
    assert!(line.contains(&format!("{last} operaciones")), "{line}");
    assert!(
        line.contains(&format!("la nube llega a la operación {last}")),
        "{line}"
    );
    assert!(!said(&o).contains(&cloud.token));
    assert_eq!(m.saved().unwrap()["url"], cloud.url.as_str());
}

#[test]
fn a_cloud_with_another_devices_memory_is_refused() {
    const REFUSED: &str =
        "esta nube ya guarda la memoria de «otro»: unir equipos llega en una versión próxima";
    let token = "cd".repeat(32);
    let join = |m: &Machine| {
        m.run_with(
            m.cmd(&[
                "setup",
                "cloud",
                "--url",
                "https://nube.test",
                "--token-stdin",
            ]),
            &format!("{token}\n"),
        )
    };
    // with a link to it: an empty memory is offered the restore, one with memory is refused
    let m = machine();
    std::fs::write(m.bin.join("writer"), "otro").unwrap();
    let o = join(&m);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(said(&o).contains("--restore"), "{}", said(&o));
    assert!(m.saved().is_none());
    m.remember("una memoria de este equipo");
    let o = join(&m);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(said(&o).contains(REFUSED), "{}", said(&o));
    assert!(m.saved().is_none());
    assert!(posted_ops(&m.bin).is_empty());

    // with Wrangler: it is seen in D1 before the Worker's token is replaced
    let m = machine();
    m.remember("una memoria de este equipo");
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            database: true,
            writer: Some("otro"),
            ..WranglerOpts::default()
        },
    );
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(said(&o).contains(REFUSED), "{}", said(&o));
    let calls = m.wrangler();
    assert_eq!(count(&calls, &["deploy"]), 0, "{calls:?}");
    assert_eq!(count(&calls, &["secret"]), 0, "{calls:?}");
    assert!(m.saved().is_none());
}

#[test]
fn secrets_are_named_before_the_first_upload() {
    let m = machine();
    m.remember("una memoria cualquiera");
    m.remember("otra memoria cualquiera");
    // a memory saved before today's detector knew its format
    let secret = format!("la clave es ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
    rusqlite::Connection::open(m.data.join("memory.db"))
        .unwrap()
        .execute(
            "UPDATE memories SET content = ?1, title = 'clave de github' WHERE id = 2",
            [&secret],
        )
        .unwrap();
    let o = m.run_with(
        m.cmd(&[
            "setup",
            "cloud",
            "--url",
            "https://nube.test",
            "--token-stdin",
        ]),
        &format!("{}\n", "cd".repeat(32)),
    );
    // no terminal: the question's default, no
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(said(&o).contains("m2 clave de github"), "{}", said(&o));
    assert!(!said(&o).contains("m1 "), "{}", said(&o));
    assert!(!said(&o).contains("ghp_"), "{}", said(&o));
    assert!(m.saved().is_none());
    assert!(cloud_calls(&m.bin).is_empty());
}

#[test]
fn remove_shows_the_commands_and_runs_none() {
    let m = machine();
    fake_wrangler(&m.bin, WranglerOpts::default());
    link_fake_cloud(&m.data);
    std::fs::write(m.data.join("cloud-state.json"), "{}").unwrap();
    let o = m.run(&["setup", "cloud", "--remove"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert!(!m.data.join("cloud.json").exists());
    assert!(!m.data.join("cloud-state.json").exists());
    let text = said(&o);
    assert!(
        text.contains("wrangler delete --name clio-memory"),
        "{text}"
    );
    assert!(text.contains("wrangler d1 delete clio-memory"), "{text}");
    assert!(m.wrangler().is_empty());
    assert!(cloud_calls(&m.bin).is_empty());
}

#[test]
fn the_persons_orders_refuse_an_agent() {
    const REFUSAL: &str = "esta orden es de la persona";
    let m = machine();
    fake_wrangler(&m.bin, WranglerOpts::default());
    link_fake_cloud(&m.data);
    for args in [
        &["setup", "cloud"][..],
        &["setup", "cloud", "--check"],
        &["setup", "cloud", "--remove"],
        &[
            "setup",
            "cloud",
            "--url",
            "https://nube.test",
            "--token-stdin",
        ],
        &["cloud", "link", "--force"],
        &["cloud", "status"],
    ] {
        let mut cmd = m.cmd(args);
        cmd.env("CLIO_MEMORY_AGENT", "codex");
        let o = m.run_with(cmd, "");
        assert_eq!(code(&o), 1, "{args:?}: {}", said(&o));
        assert!(said(&o).contains(REFUSAL), "{args:?}: {}", said(&o));
    }
    assert!(m.data.join("cloud.json").exists());
    assert!(m.wrangler().is_empty());
    assert!(cloud_calls(&m.bin).is_empty());
    // the pass is not the person's authority: it runs from an agent
    let mut cmd = m.cmd(&["cloud", "sync"]);
    cmd.env("CLIO_MEMORY_AGENT", "codex");
    let o = m.run_with(cmd, "");
    assert!(!said(&o).contains(REFUSAL), "{}", said(&o));
}

#[test]
fn an_old_worker_is_redeployed_with_the_same_token() {
    let m = machine();
    fake_wrangler(
        &m.bin,
        WranglerOpts {
            session: true,
            database: true,
            ..WranglerOpts::default()
        },
    );
    link_at(&m.data, FAKE_WORKER_URL);
    let token = "ab".repeat(32);
    std::fs::write(m.bin.join("old"), "").unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    let calls = m.wrangler();
    assert_eq!(count(&calls, &["deploy"]), 1, "{calls:?}");
    assert_eq!(count(&calls, &["d1", "create"]), 0, "{calls:?}");
    assert_eq!(
        std::fs::read_to_string(m.bin.join("secret"))
            .unwrap()
            .trim(),
        token
    );
    let saved = m.saved().unwrap();
    assert_eq!(
        (saved["token"].as_str(), saved["device"].as_str()),
        (Some(token.as_str()), Some("portatil"))
    );

    // a current Worker that answers: nothing is deployed
    std::fs::remove_file(m.bin.join("old")).unwrap();
    let o = m.run(&["setup", "cloud"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert_eq!(count(&m.wrangler(), &["deploy"]), 1);
}

#[test]
fn nothing_of_an_account_is_in_the_worker_files() {
    let long_hex = regex::Regex::new("[0-9a-fA-F]{32}").unwrap();
    for (name, text) in clio_memory::cloud::WORKER_FILES {
        assert!(!text.is_empty(), "{name}");
        assert!(!text.contains("workers.dev"), "{name}");
        assert!(!long_hex.is_match(text), "{name}");
    }
    let names: Vec<&str> = clio_memory::cloud::WORKER_FILES
        .iter()
        .map(|(n, _)| *n)
        .collect();
    assert_eq!(names, ["worker.js", "schema.sql", "wrangler.jsonc"]);
}

#[test]
fn link_status_and_sync() {
    let m = machine();
    let token = "ab".repeat(32);
    // not connected
    let o = m.run(&["cloud", "status"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert!(said(&o).contains("no conectada"), "{}", said(&o));
    assert_eq!(code(&m.run(&["cloud", "link", "--force"])), 1);

    link_fake_cloud(&m.data);
    // written while the cloud is down: it waits for the next pass
    std::fs::write(m.bin.join("down"), "").unwrap();
    m.remember("algo que subir");
    let o = m.run(&["cloud", "status"]);
    let text = said(&o);
    assert!(text.contains("pendiente: 1 operación"), "{text}");
    assert!(
        text.contains("https://nube.test") && text.contains("portatil"),
        "{text}"
    );
    assert!(!text.contains(&token), "{text}");
    // the link only to a terminal, unless forced
    let o = m.run(&["cloud", "link"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(!said(&o).contains(&token));
    let o = m.run(&["cloud", "link", "--force"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains(&format!("https://nube.test#{token}")), "{out}");
    assert!(
        out.lines().next().unwrap().contains("leer y escribir"),
        "{out}"
    );

    let o = m.run(&["cloud", "sync"]);
    assert_eq!(code(&o), 1, "{}", said(&o));
    assert!(said(&o).contains("sin conexión"), "{}", said(&o));
    std::fs::remove_file(m.bin.join("down")).unwrap();
    let o = m.run(&["cloud", "sync"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert!(said(&o).contains("subida"), "{}", said(&o));
    let o = m.run(&["cloud", "status"]);
    assert!(said(&o).contains("pendiente: 0"), "{}", said(&o));
}

#[test]
fn bad_uses_of_setup_cloud_are_usage_errors() {
    let m = machine();
    for args in [
        &["setup", "cloud", "--url", "https://nube.test"][..],
        &["setup", "cloud", "--token-stdin"],
        &["setup", "cloud", "--allow-http"],
        &["setup", "cloud", "--check", "--remove"],
        &["setup", "cloud", "--yes"],
        &["cloud"],
        &["cloud", "link", "extra"],
        &["cloud", "status", "--force"],
    ] {
        let o = m.run(args);
        assert_eq!(code(&o), 2, "{args:?}: {}", said(&o));
    }
}
