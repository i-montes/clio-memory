#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use clio_memory::cloud::*;

/// A fake token, built at run time so no token-shaped literal sits in the repository.
fn cfg() -> Config {
    Config {
        url: "https://clio.example.workers.dev".into(),
        token: "ab".repeat(32),
        device: "portatil".into(),
        account: None,
        hive: false,
    }
}

#[test]
fn no_file_is_unasked_and_a_no_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(load(dir.path()), Ok(Answer::Unasked)));
    decline(dir.path()).unwrap();
    assert!(matches!(load(dir.path()), Ok(Answer::No)));
    assert!(remove(dir.path()).unwrap());
    assert!(!remove(dir.path()).unwrap());
    assert!(matches!(load(dir.path()), Ok(Answer::Unasked)));
}

#[test]
#[cfg(unix)]
fn a_saved_config_comes_back_and_is_private() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), &cfg()).unwrap();
    let mode = std::fs::metadata(config_path(dir.path()))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    match load(dir.path()).unwrap() {
        Answer::Yes(got) => assert!(got == cfg()),
        _ => panic!("expected Yes"),
    }
}

#[test]
#[cfg(unix)]
fn a_file_others_can_read_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), &cfg()).unwrap();
    let path = config_path(dir.path());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(load(dir.path()).is_err());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(&path, "no es json").unwrap();
    assert!(load(dir.path()).is_err());
}

#[test]
fn the_token_is_never_in_debug() {
    let c = cfg();
    assert!(!format!("{c:?}").contains(&c.token));
}

#[test]
fn a_token_is_64_hex_and_two_differ() {
    let (a, b) = (new_token().unwrap(), new_token().unwrap());
    assert_eq!(a.len(), 64);
    assert!(
        a.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    );
    assert_ne!(a, b);
}

#[test]
fn a_device_name_is_cleaned() {
    assert_eq!(device_name("Mi Portátil_01"), "mi-port-til-01");
    assert_eq!(device_name("###"), "equipo");
    assert_eq!(device_name(""), "equipo");
    assert_eq!(device_name(&"a".repeat(60)).len(), 40);
}

#[test]
fn a_link_goes_and_comes_back() {
    let c = cfg();
    assert_eq!(parse_link(&link(&c), false).unwrap(), (c.url, c.token));
}

#[test]
fn a_pasted_link_is_trimmed_or_refused() {
    let dir = tempfile::tempdir().unwrap();
    let c = cfg();
    let ok = format!("  {}\n", link(&c));
    assert_eq!(
        parse_link(&ok, false).unwrap(),
        (c.url.clone(), c.token.clone())
    );
    assert!(parse_link(&format!("http://x.example#{}", c.token), false).is_err());
    assert!(parse_link(&c.url, false).is_err());
    assert!(parse_link(&format!("{}#abcdef0123", c.url), false).is_err());
    assert!(parse_link(&format!("{}#{}", c.url, "zz".repeat(32)), false).is_err());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
#[cfg(unix)]
fn a_file_that_is_neither_a_yes_nor_a_no_is_an_error_not_unasked() {
    let dir = tempfile::tempdir().unwrap();
    let url = cfg().url;
    for body in [
        "{}".to_owned(),
        r#"{"answer":"maybe"}"#.to_owned(),
        format!(r#"{{"answer":"yes","url":"{url}"}}"#),
    ] {
        let path = config_path(dir.path());
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load(dir.path()).is_err());
    }
}
