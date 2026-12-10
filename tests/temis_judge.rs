#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
#![cfg(feature = "granite")]

//! The sleep's judge on the local Temis. Alone in its file: the process keeps the first model it
//! loads (`temis_local::shared`), which would answer for the tests of `tests/temis.rs` too.

use clio_memory::Relation;
use clio_memory::temis::from_data;

/// Gated: `$CLIO_MEMORY_TEMIS_DIR` with the three files (else "skipped").
#[test]
fn the_local_judge_answers_the_sleeps_questions() {
    let m = std::env::var_os("CLIO_MEMORY_TEMIS_DIR").map(std::path::PathBuf::from);
    let Some(m) = m.filter(|m| {
        ["config.json", "tokenizer.json", "decisor.int8.onnx"]
            .iter()
            .all(|f| m.join(f).is_file())
    }) else {
        eprintln!("skipped: CLIO_MEMORY_TEMIS_DIR does not hold the model");
        return;
    };
    let (data, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let models = home.path().join(".cache/clio-models");
    std::fs::create_dir_all(&models).unwrap();
    std::os::unix::fs::symlink(&m, models.join("temis-0.2.0")).unwrap();
    // No `temis.json`: what answers is the local model.
    let t = from_data(data.path(), home.path()).unwrap();
    let p = t.preserved("uno", "uno y dos").unwrap();
    assert!((0.0..=1.0).contains(&p), "{p}");
    let (relation, confidence) = t.relation("uno", "uno y dos").unwrap();
    assert!((0.0..=1.0).contains(&confidence), "{confidence}");
    let _: Relation = relation;
}
