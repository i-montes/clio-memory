#![allow(clippy::unwrap_used)] // test helpers: panicking is the failure mode

mod common;

use clio_memory::*;
use common::*;

fn memory(f: &Fixture, content: &str) -> MemoryId {
    f.engine
        .propose(prop(f.scope, f.person, content))
        .unwrap()
        .memory
}

fn refused(r: Result<impl std::fmt::Debug>) -> String {
    match r {
        Err(Error::Sector(why)) => why.to_string(),
        other => panic!("expected a sector refusal, got {other:?}"),
    }
}

#[test]
fn a_sector_is_named_colored_and_holds_memories() {
    let f = fixture();
    let (a, b) = (memory(&f, "uno"), memory(&f, "dos"));
    let id = f
        .engine
        .create_sector("  Trabajo ", "#3366FF", f.person)
        .unwrap();
    let other = f.engine.create_sector("Casa", "#00aa00", f.person).unwrap();
    f.engine.change_sector(id, &[a, b], &[], f.person).unwrap();
    f.engine.change_sector(other, &[a], &[], f.person).unwrap();
    // adding one already in is nothing; taking out one that is not in is nothing
    f.engine
        .change_sector(id, &[a], &[MemoryId(99)], f.person)
        .unwrap();

    let all = f.engine.sectors().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        (all[0].name.as_str(), all[0].color.as_str()),
        ("Trabajo", "#3366ff")
    );
    assert_eq!(all[0].members, [a, b]);
    let of_a: Vec<_> = f
        .engine
        .sectors_of(a)
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(of_a, [id, other]);

    f.engine
        .update_sector(id, "Oficina", "#000000", f.person)
        .unwrap();
    f.engine.change_sector(id, &[], &[a], f.person).unwrap();
    f.engine.delete_sector(other, f.person).unwrap();
    let all = f.engine.sectors().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].name.as_str(), all[0].members.as_slice()),
        ("Oficina", &[b][..])
    );
    assert!(f.engine.sectors_of(a).unwrap().is_empty());
    assert!(matches!(
        f.engine.delete_sector(other, f.person),
        Err(Error::NotFound)
    ));
}

#[test]
fn only_the_person_writes_sectors_and_bad_ones_are_refused() {
    let f = fixture();
    let a = memory(&f, "uno");
    assert!(matches!(
        f.engine.create_sector("x", "#000000", f.agent),
        Err(Error::NotAllowed)
    ));
    let id = f
        .engine
        .create_sector("Trabajo", "#000000", f.person)
        .unwrap();
    assert!(matches!(
        f.engine.change_sector(id, &[a], &[], f.agent),
        Err(Error::NotAllowed)
    ));
    assert!(refused(f.engine.create_sector("trabajo", "#111111", f.person)).contains("name"));
    assert!(refused(f.engine.create_sector("", "#111111", f.person)).contains("name"));
    assert!(refused(f.engine.create_sector("x", "azul", f.person)).contains("color"));
    assert!(refused(f.engine.create_sector(&"x".repeat(61), "#111111", f.person)).contains("60"));
    let key = "sk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789";
    assert!(refused(f.engine.create_sector(key, "#111111", f.person)).contains("key"));
    assert!(matches!(
        f.engine.change_sector(id, &[MemoryId(99)], &[], f.person),
        Err(Error::NotFound)
    ));
    f.engine.archive(a, f.person).unwrap();
    assert!(matches!(
        f.engine.change_sector(id, &[a], &[], f.person),
        Err(Error::InvalidState)
    ));
}

#[test]
fn a_sector_follows_its_memory_to_its_new_version_and_lets_go_of_a_purged_one() {
    let f = fixture();
    let (a, b) = (memory(&f, "el color favorito es azul"), memory(&f, "dos"));
    let id = f
        .engine
        .create_sector("Gustos", "#ff0000", f.person)
        .unwrap();
    f.engine.change_sector(id, &[a, b], &[], f.person).unwrap();
    let new = f
        .engine
        .replace(a, prop(f.scope, f.person, "el color favorito es verde"))
        .unwrap()
        .memory;
    assert_ne!(new, a);
    assert_eq!(f.engine.sectors().unwrap()[0].members, [new, b]);
    assert_eq!(f.engine.sectors_of(new).unwrap()[0].id, id);

    f.engine.purge(b, f.person, "no va").unwrap();
    assert_eq!(f.engine.sectors().unwrap()[0].members, [new]);
}

#[test]
fn sectors_travel_in_the_export() {
    let f = fixture();
    let a = memory(&f, "uno");
    let id = f
        .engine
        .create_sector("Trabajo", "#3366ff", f.person)
        .unwrap();
    f.engine.change_sector(id, &[a], &[], f.person).unwrap();
    let mut out = Vec::new();
    f.engine.export(&mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains(r##""type":"sector","id":1,"name":"Trabajo","color":"#3366ff""##));

    let dir = tempfile::tempdir().unwrap();
    let restored = Engine::open(
        &dir.path().join("r.db"),
        OpenMode::ReadWrite,
        std::sync::Arc::new(FixedClock::new(1000)),
    )
    .unwrap();
    restored.import(&mut text.as_bytes()).unwrap();
    assert_eq!(restored.sectors().unwrap(), f.engine.sectors().unwrap());

    // an import refuses a sector name that looks like a key
    let key = "sk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789";
    let bad = text.replace("\"Trabajo\"", &format!("\"{key}\""));
    let dir = tempfile::tempdir().unwrap();
    let other = Engine::open(
        &dir.path().join("r.db"),
        OpenMode::ReadWrite,
        std::sync::Arc::new(FixedClock::new(1000)),
    )
    .unwrap();
    assert!(matches!(
        other.import(&mut bad.as_bytes()),
        Err(Error::BadImport(_))
    ));
}
