#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
#![cfg(feature = "granite")]

//! The sleep's judge on the local Temis, and when a server of the person's own wins over it. Gated:
//! `$CLIO_MEMORY_TEMIS_DIR` with the three files (else "skipped"). Alone in its file, and each test
//! in a child process of its own: `temis_local::shared` keeps the first model a process loads, and
//! `from_data` reads the real environment.

use std::path::{Path, PathBuf};

use clio_memory::Relation;
use clio_memory::temis::{Config, DEFAULT_URL, from_data, save};
use serde_json::json;

const FILES: [&str; 3] = ["config.json", "tokenizer.json", "decisor.int8.onnx"];

fn model() -> Option<PathBuf> {
    let m = std::env::var_os("CLIO_MEMORY_TEMIS_DIR").map(PathBuf::from);
    let m = m.filter(|m| FILES.iter().all(|f| m.join(f).is_file()));
    if m.is_none() {
        eprintln!("skipped: CLIO_MEMORY_TEMIS_DIR does not hold the model");
    }
    m
}

/// True in the child; in the parent, runs the test `name` in a child with none of the variables
/// `from_data` reads and with `envs`, and the caller returns.
fn in_parent(name: &str, envs: &[(&str, &str)]) -> bool {
    if std::env::var_os("TEMIS_JUDGE_CHILD").is_some() {
        return false;
    }
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", name])
        .env("TEMIS_JUDGE_CHILD", "1")
        .env_remove("CLIO_MEMORY_TEMIS_URL")
        .env_remove("CLIO_MEMORY_TEMIS_TOKEN")
        .env_remove("XDG_RUNTIME_DIR")
        .envs(envs.iter().copied());
    let o = c.output().unwrap();
    let said = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && said.contains("1 passed"), "{said}");
    true
}

/// A home whose Temis folder is `m` (the runtime is where the real one is).
fn home_with(m: &Path) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let models = home.path().join(".cache/clio-models");
    std::fs::create_dir_all(&models).unwrap();
    std::os::unix::fs::symlink(m, models.join("temis-0.2.0")).unwrap();
    home
}

fn config(url: &str) -> Config {
    Config {
        url: url.into(),
        token: format!("{}-{}", "tk", "0123456789abcdef0123456789"),
        model: "temis-latest".into(),
    }
}

#[test]
fn the_local_judge_answers_the_sleeps_questions() {
    let Some(m) = model() else { return };
    if in_parent("the_local_judge_answers_the_sleeps_questions", &[]) {
        return;
    }
    let (data, home) = (tempfile::tempdir().unwrap(), home_with(&m));
    // Nothing configured: what answers is the local model.
    let t = from_data(data.path(), home.path()).unwrap();
    assert!(t.is_local());
    let p = t.preserved("uno", "uno y dos").unwrap();
    assert!((0.0..=1.0).contains(&p), "{p}");
    let (relation, confidence) = t.relation("uno", "uno y dos").unwrap();
    assert!((0.0..=1.0).contains(&confidence), "{confidence}");
    let _: Relation = relation;
}

#[test]
fn the_keys_server_in_the_file_goes_local() {
    let Some(m) = model() else { return };
    if in_parent("the_keys_server_in_the_file_goes_local", &[]) {
        return;
    }
    let (data, home) = (tempfile::tempdir().unwrap(), home_with(&m));
    save(data.path(), &config(DEFAULT_URL)).unwrap();
    assert!(from_data(data.path(), home.path()).unwrap().is_local());
}

#[test]
fn a_file_with_another_server_wins_over_the_local_model() {
    let Some(m) = model() else { return };
    if in_parent("a_file_with_another_server_wins_over_the_local_model", &[]) {
        return;
    }
    let (data, home) = (tempfile::tempdir().unwrap(), home_with(&m));
    save(data.path(), &config("https://h/temis")).unwrap();
    assert!(!from_data(data.path(), home.path()).unwrap().is_local());
}

#[test]
fn the_variables_win_over_the_local_model() {
    let Some(m) = model() else { return };
    let vars = [
        ("CLIO_MEMORY_TEMIS_URL", "https://h/temis"),
        ("CLIO_MEMORY_TEMIS_TOKEN", "tk-0123456789abcdef0123456789"),
    ];
    if in_parent("the_variables_win_over_the_local_model", &vars) {
        return;
    }
    let (data, home) = (tempfile::tempdir().unwrap(), home_with(&m));
    assert!(!from_data(data.path(), home.path()).unwrap().is_local());
}

#[test]
fn a_corrupt_model_is_refused_and_failures_turn_the_judge_off() {
    let Some(m) = model() else { return };
    if in_parent(
        "a_corrupt_model_is_refused_and_failures_turn_the_judge_off",
        &[],
    ) {
        return;
    }
    // Real config and tokenizer, and a model that looks like ONNX (a megabyte, its first byte) but
    // is not Temis': refused at load (its sha256), so there is no local judge and none configured.
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".cache/clio-models/temis-0.2.0");
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["config.json", "tokenizer.json"] {
        std::fs::copy(m.join(f), dir.join(f)).unwrap();
    }
    let mut junk = vec![0x08u8];
    junk.resize(1 << 20, 0);
    std::fs::write(dir.join("decisor.int8.onnx"), junk).unwrap();
    let data = tempfile::tempdir().unwrap();
    assert!(from_data(data.path(), home.path()).is_none());
    // The real model, asked what it refuses: three failures in a row turn it off.
    let home = home_with(&m);
    let t = from_data(data.path(), home.path()).unwrap();
    assert!(t.is_local());
    let (state, questions) = (json!({"a": "uno"}), json!({"q": {"type": "bogus"}}));
    for _ in 0..3 {
        let e = t.decide(&state, &questions).unwrap_err();
        assert!(!e.contains("tres veces"), "{e}");
    }
    let e = t.decide(&state, &questions).unwrap_err();
    assert!(e.contains("tres veces"), "{e}");
    assert_eq!(t.preserved("uno", "uno y dos"), None);
}
