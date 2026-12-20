#![allow(clippy::unwrap_used)] // tests: panicking is the failure mode
//! The channel that wrote each memory (schema 3): it is kept in the log, a search can be narrowed to
//! one channel or read them all with the caller's first, each channel gets its own last summary,
//! the person's core reaches every channel, and only the main channel changes another's memories.

mod common;

use std::path::Path;
use std::sync::Arc;

use clio_memory::agent::{Draft, EmbedModel, Memory, Place};
use clio_memory::tools::Session;
use clio_memory::*;
use common::*;
use serde_json::json;

fn in_channel(f: &Fixture, channel: Option<&str>, text: &str) -> MemoryId {
    let mut p = prop(f.scope, f.agent, text);
    p.origin = Origin::Agent;
    p.channel = channel.map(str::to_owned);
    f.engine.propose(p).unwrap().memory
}

fn export(e: &Engine) -> String {
    let mut out = Vec::new();
    e.export(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn import_into_fresh(text: &str) -> (tempfile::TempDir, Engine) {
    let t = tempfile::tempdir().unwrap();
    let e = Engine::open(
        &t.path().join("memory.db"),
        OpenMode::ReadWrite,
        Arc::new(FixedClock::new(1000)),
    )
    .unwrap();
    e.import(&mut text.as_bytes()).unwrap();
    (t, e)
}

#[test]
fn the_channel_stays_with_the_memory_through_a_rebuild_and_an_export() {
    let f = fixture();
    let id = in_channel(&f, Some("contador"), "la factura de diciembre está pagada");
    let none = in_channel(&f, None, "el servidor usa compose");
    assert_eq!(
        f.engine.get(id).unwrap().channel.as_deref(),
        Some("contador")
    );
    f.engine.rebuild_projection().unwrap();
    assert_eq!(
        f.engine.get(id).unwrap().channel.as_deref(),
        Some("contador")
    );
    let text = export(&f.engine);
    let header: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(header["format_version"], "1.3.0");
    assert_eq!(header["schema_version"], 3);
    // A memory without a channel is written as before: no `channel` key in its snapshot.
    assert_eq!(text.matches("\"channel\"").count(), 1, "{text}");
    let (_t, e) = import_into_fresh(&text);
    assert_eq!(e.get(id).unwrap().channel.as_deref(), Some("contador"));
    assert_eq!(e.get(none).unwrap().channel, None);
}

#[test]
fn an_export_from_before_channels_still_imports() {
    let f = fixture();
    let id = in_channel(&f, None, "el servidor usa compose");
    let text = export(&f.engine)
        .replacen(
            "\"format_version\":\"1.3.0\"",
            "\"format_version\":\"1.2.0\"",
            1,
        )
        .replacen("\"schema_version\":3", "\"schema_version\":2", 1);
    assert!(text.contains("\"1.2.0\""), "{text}");
    let (_t, e) = import_into_fresh(&text);
    assert_eq!(e.get(id).unwrap().channel, None);
}

#[test]
fn a_search_narrows_to_one_channel_or_puts_its_own_first() {
    let f = fixture();
    let theirs = in_channel(&f, Some("principal"), "el servidor usa compose");
    let none = in_channel(
        &f,
        None,
        "en producción, detrás del proxy y con los registros de cada día guardados aparte durante un año, el servidor usa compose",
    );
    let own = in_channel(
        &f,
        Some("contador"),
        "el servidor de facturas también usa compose para el respaldo de cada mes",
    );
    let ids = |r: Recall| r.hits.iter().map(|h| h.memory.id).collect::<Vec<_>>();
    let mut opts = RecallOpts::default();
    let all = ids(f.engine.recall(f.scope, "servidor compose", &opts).unwrap());
    assert_eq!(
        all,
        [theirs, own, none],
        "the test needs its own memory between the other two"
    );
    opts.search.channel = Some("contador".into());
    let narrowed = ids(f.engine.recall(f.scope, "servidor compose", &opts).unwrap());
    assert_eq!(narrowed, [own]);
    // what was written before the channels is the main channel's
    opts.search.channel = Some("principal".into());
    let mut main = ids(f.engine.recall(f.scope, "servidor compose", &opts).unwrap());
    main.sort();
    assert_eq!(main, [theirs, none]);
    let opts = RecallOpts {
        prefer_channel: Some("contador".into()),
        ..RecallOpts::default()
    };
    let first = ids(f
        .engine
        .recall_many(&[f.scope], "servidor compose", &opts)
        .unwrap());
    assert_eq!(first[0], own, "{first:?}");
    assert!(first.contains(&theirs) && first.contains(&none));
    let opts = RecallOpts {
        prefer_channel: Some("principal".into()),
        ..RecallOpts::default()
    };
    let main = ids(f
        .engine
        .recall_many(&[f.scope], "servidor compose", &opts)
        .unwrap());
    assert_eq!(main[2], own, "{main:?}");
}

#[test]
fn a_merge_of_the_sleep_keeps_the_channel_they_share() {
    let f = fixture();
    let a = in_channel(&f, Some("contador"), "la factura de luz llega el 5");
    let b = in_channel(&f, Some("contador"), "la factura de la luz llega cada 5");
    let (merged, _) = f
        .engine
        .sleep_merge(&[a, b], "la factura de la luz llega el 5", None)
        .unwrap();
    assert_eq!(
        f.engine.get(merged).unwrap().channel.as_deref(),
        Some("contador")
    );
    let c = in_channel(&f, Some("contador"), "el arriendo se paga el 1");
    let d = in_channel(&f, Some("viajes"), "el arriendo se paga cada 1");
    let (mixed, _) = f
        .engine
        .sleep_merge(&[c, d], "el arriendo se paga el 1", None)
        .unwrap();
    assert_eq!(f.engine.get(mixed).unwrap().channel, None);
}

// ------------------------------------------------------------------- the agent

fn as_channel(data: &Path, channel: Option<&str>) -> Memory {
    Memory::open_write(data, &EmbedModel::none(), None, "mcp:clio")
        .unwrap()
        .with_channel(channel)
}

fn plain(text: &str) -> Draft {
    Draft::plain(text, MemoryType::Semantic)
}

#[test]
fn a_channel_signs_what_it_saves_and_a_correction_keeps_the_original_channel() {
    let t = tempfile::tempdir().unwrap();
    let id = {
        let m = as_channel(t.path(), Some(" Contador "));
        let o = m.save(
            &plain("la factura está pagada"),
            "s",
            Place::Personal,
            false,
        );
        o.unwrap().memory
    };
    let m = as_channel(t.path(), Some("principal"));
    assert_eq!(m.get(id).unwrap().channel.as_deref(), Some("contador"));
    let o = m
        .update(
            id,
            &plain("la factura de diciembre está pagada"),
            "s",
            false,
        )
        .unwrap();
    assert_eq!(
        m.get(o.memory).unwrap().channel.as_deref(),
        Some("contador")
    );
}

#[test]
fn only_the_main_channel_corrects_or_forgets_another_channels_memory() {
    let t = tempfile::tempdir().unwrap();
    let saved = |text: &str| {
        as_channel(t.path(), Some("contador"))
            .save(&plain(text), "s", Place::Personal, false)
            .unwrap()
            .memory
    };
    let a = saved("la factura de enero está pagada");
    let old = as_channel(t.path(), None)
        .save(
            &plain("el arriendo se paga el 1"),
            "s",
            Place::Personal,
            false,
        )
        .unwrap()
        .memory;
    let viajes = as_channel(t.path(), Some("viajes"));
    let e = viajes.update(a, &plain("ya no"), "s", false).unwrap_err();
    assert!(e.contains("canal contador"), "{e}");
    let e = viajes.forget(a).unwrap_err();
    assert!(e.contains("canal contador"), "{e}");
    // what was written before the channels is the main channel's
    let e = viajes
        .update(old, &plain("el arriendo se paga el 2"), "s", false)
        .unwrap_err();
    assert!(e.contains("canal principal"), "{e}");
    assert!(viajes.forget(old).is_err());
    drop(viajes);
    let old = as_channel(t.path(), Some("principal"))
        .update(old, &plain("el arriendo se paga el 2"), "s", false)
        .unwrap()
        .memory;
    as_channel(t.path(), None).forget(old).unwrap();
    as_channel(t.path(), Some("contador")).forget(a).unwrap();
    let b = saved("la factura de febrero está pagada");
    as_channel(t.path(), Some("principal")).forget(b).unwrap();
    let c = saved("la factura de marzo está pagada");
    as_channel(t.path(), None).forget(c).unwrap();
}

#[test]
fn a_merge_with_another_channels_memory_saves_nothing() {
    let t = tempfile::tempdir().unwrap();
    let save = |channel: &str, text: &str| {
        as_channel(t.path(), Some(channel))
            .save(&plain(text), "s", Place::Personal, false)
            .unwrap()
            .memory
            .0
    };
    let mine = save("viajes", "el vuelo sale a las 6");
    let theirs = save("contador", "el vuelo costó 300");
    let mut s =
        Session::new(t.path().to_path_buf(), None, "mcp:clio".into()).with_channel(Some("viajes"));
    let before = as_channel(t.path(), None).engine().last_op().unwrap();
    let e = s
        .call(
            "memory_consolidate",
            &json!({"ids": format!("{mine}, {theirs}"), "text": "el vuelo sale a las 6 y costó 300"}),
        )
        .unwrap_err();
    assert!(e.contains("canal contador"), "{e}");
    let after = as_channel(t.path(), None).engine().last_op().unwrap();
    assert_eq!(before, after);
}

#[test]
fn each_channel_gets_its_own_last_summary_and_every_channel_the_core() {
    let t = tempfile::tempdir().unwrap();
    let summary = |channel: &str, text: &str| {
        as_channel(t.path(), Some(channel))
            .save(
                &Draft::plain(text, MemoryType::Episodic),
                "s",
                Place::Personal,
                false,
            )
            .unwrap()
            .memory
    };
    let own = summary("contador", "Objetivo: cuadrar diciembre · Hecho: facturas");
    let pinned = {
        let m = as_channel(t.path(), Some("principal"));
        let id = m
            .save(&plain("la rama es main"), "s", Place::Personal, false)
            .unwrap()
            .memory;
        m.pin(id).unwrap();
        id
    };
    let core = {
        let m = as_channel(t.path(), Some("principal"));
        let id = m
            .save(&plain("se llama Iván"), "s", Place::Personal, false)
            .unwrap()
            .memory;
        let block = m
            .engine()
            .blocks(m.scope())
            .unwrap()
            .into_iter()
            .find(|b| b.name == "identidad")
            .unwrap()
            .id;
        m.engine()
            .block_set(block, &[id], m.actors().persona)
            .unwrap();
        id
    };
    let theirs = summary("principal", "Objetivo: planear la semana · Hecho: tareas");
    let ids = |channel: &str| -> Vec<MemoryId> {
        as_channel(t.path(), Some(channel))
            .context()
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect()
    };
    let contador = ids("contador");
    assert_eq!(contador[..3], [core, own, pinned], "{contador:?}");
    assert!(!contador.contains(&theirs), "{contador:?}");
    let principal = ids("principal");
    assert_eq!(principal[..3], [core, theirs, pinned], "{principal:?}");
    assert!(!principal.contains(&own), "{principal:?}");
    // a summary from before the channels is the main channel's
    let legacy = as_channel(t.path(), None)
        .save(
            &Draft::plain(
                "Objetivo: ordenar fotos · Hecho: álbum",
                MemoryType::Episodic,
            ),
            "s",
            Place::Personal,
            false,
        )
        .unwrap()
        .memory;
    let principal = ids("principal");
    assert_eq!(principal[..3], [core, legacy, pinned], "{principal:?}");
    let contador = ids("contador");
    assert_eq!(contador[..3], [core, own, pinned], "{contador:?}");
    assert!(!contador.contains(&legacy), "{contador:?}");
}

#[test]
fn memory_search_takes_a_channel_and_each_line_says_its_channel() {
    let t = tempfile::tempdir().unwrap();
    let session = |channel: &str| {
        Session::new(t.path().to_path_buf(), None, "mcp:clio".into()).with_channel(Some(channel))
    };
    let save = |channel: &str, text: &str| {
        session(channel)
            .call("memory_save", &json!({"text": text, "kind": "semantic"}))
            .unwrap()
    };
    save("contador", "el servidor de facturas usa compose");
    save("principal", "el servidor usa compose");
    let mut s = session("principal");
    let all = s
        .call("memory_search", &json!({"query": "servidor compose"}))
        .unwrap();
    assert!(
        all.contains("· canal contador") && all.contains("· canal principal"),
        "{all}"
    );
    // each channel reads its own first, the weaker match too
    let first = |a: &str| a.find("· canal contador") < a.find("· canal principal");
    assert!(!first(&all), "{all}");
    let mine = session("contador")
        .call("memory_search", &json!({"query": "servidor compose"}))
        .unwrap();
    assert!(first(&mine), "{mine}");
    let narrowed = s
        .call(
            "memory_search",
            &json!({"query": "servidor compose", "channel": "contador"}),
        )
        .unwrap();
    assert!(narrowed.contains("facturas"), "{narrowed}");
    assert!(!narrowed.contains("canal principal"), "{narrowed}");
}
