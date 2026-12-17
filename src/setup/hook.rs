//! Claude Code's session-start hook: `"<bin>" m --agent claude-code context --hook` in
//! `hooks.SessionStart` of `~/.claude/settings.json`, so every session (and every one resumed,
//! cleared or compacted) begins with what the memory knows, without the agent having to ask
//! (bench/agente: engram wins there by pushing its context this way). Only that one entry is ever
//! added, re-pointed or taken out; every other hook and key stays where it was.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::config_file::{read_json, write_json};

/// What comes after the binary's path; it is how our entry is told from anyone else's.
const TAIL: &str = " m --agent claude-code context --hook";
const MATCHER: &str = "startup|resume|clear|compact";

fn settings(home: &Path) -> PathBuf {
    home.join(".claude/settings.json")
}

/// The command for `exe`, quoted so a path with spaces stays whole.
pub fn command(exe: &Path) -> String {
    format!("\"{}\"{TAIL}", exe.display())
}

fn is_ours(hook: &Value) -> bool {
    hook.get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.ends_with(TAIL) && c.contains("clio-memory"))
}

/// The hooks of every `SessionStart` group, mutable.
fn session_start(config: &mut Value) -> Option<&mut Vec<Value>> {
    config
        .get_mut("hooks")?
        .get_mut("SessionStart")?
        .as_array_mut()
}

/// Takes our entry out of every group (a group left empty goes too); whether anything changed.
fn strip(groups: &mut Vec<Value>) -> bool {
    let mut changed = false;
    for g in groups.iter_mut() {
        if let Some(hooks) = g.get_mut("hooks").and_then(Value::as_array_mut) {
            let before = hooks.len();
            hooks.retain(|h| !is_ours(h));
            changed |= hooks.len() != before;
        }
    }
    groups.retain(|g| {
        g.get("hooks")
            .and_then(Value::as_array)
            .is_none_or(|h| !h.is_empty())
    });
    changed
}

/// Puts the hook for `exe` in (re-pointing one of ours at another binary); whether anything
/// changed.
pub fn install(home: &Path, exe: &Path) -> Result<bool, String> {
    if has(home, exe) {
        return Ok(false);
    }
    let path = settings(home);
    let mut config = read_json(&path)?;
    let not = |what: &str| {
        format!(
            "{}: {what} no es un objeto JSON: no se tocó",
            path.display()
        )
    };
    let hooks = config
        .as_object_mut()
        .ok_or_else(|| not("el archivo"))?
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| not("`hooks`"))?
        .entry("SessionStart")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| {
            format!(
                "{}: `hooks.SessionStart` no es un arreglo: no se tocó",
                path.display()
            )
        })?;
    strip(hooks);
    hooks.push(json!({
        "matcher": MATCHER,
        "hooks": [{"type": "command", "command": command(exe), "timeout": 15}],
    }));
    write_json(&path, &config)?;
    Ok(true)
}

/// Whether our hook is there, for this binary; `false` when the file cannot be read.
pub fn has(home: &Path, exe: &Path) -> bool {
    let want = command(exe);
    read_json(&settings(home)).is_ok_and(|mut c| {
        session_start(&mut c).is_some_and(|groups| {
            groups.iter().any(|g| {
                g.get("hooks")
                    .and_then(Value::as_array)
                    .is_some_and(|h| h.iter().any(|h| h["command"] == want.as_str()))
            })
        })
    })
}

/// Takes our hook out; whether anything changed (a missing file changes nothing, and neither does
/// one that cannot be read: Claude Code cannot run a hook from it either). An empty
/// `SessionStart`, and then an empty `hooks`, go with it.
pub fn remove(home: &Path) -> Result<bool, String> {
    let path = settings(home);
    let Ok(mut config) = read_json(&path) else {
        return Ok(false);
    };
    let Some(groups) = session_start(&mut config) else {
        return Ok(false);
    };
    if !strip(groups) {
        return Ok(false);
    }
    let empty = groups.is_empty();
    if empty && let Some(hooks) = config.get_mut("hooks").and_then(Value::as_object_mut) {
        hooks.remove("SessionStart");
        if hooks.is_empty()
            && let Some(root) = config.as_object_mut()
        {
            root.remove("hooks");
        }
    }
    write_json(&path, &config)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(home: &Path) -> Value {
        read_json(&settings(home)).unwrap()
    }

    #[test]
    fn it_goes_in_once_is_repointed_and_leaves_the_rest_alone() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let theirs =
            json!({"matcher": "startup", "hooks": [{"type": "command", "command": "otro"}]});
        std::fs::write(
            settings(home),
            json!({"model": "sonnet", "hooks": {"SessionStart": [theirs.clone()],
                   "Stop": [{"hooks": []}]}})
            .to_string(),
        )
        .unwrap();
        let exe = Path::new("/opt/mi bin/clio-memory");
        assert!(install(home, exe).unwrap());
        assert!(!install(home, exe).unwrap());
        assert!(has(home, exe));
        let c = read(home);
        assert_eq!(c["model"], "sonnet");
        assert_eq!(c["hooks"]["SessionStart"][0], theirs);
        assert_eq!(
            c["hooks"]["SessionStart"][1]["hooks"][0]["command"],
            "\"/opt/mi bin/clio-memory\" m --agent claude-code context --hook"
        );
        // Another binary: re-pointed, not added twice.
        let moved = Path::new("/home/u/.local/bin/clio-memory");
        assert!(!has(home, moved));
        assert!(install(home, moved).unwrap());
        assert_eq!(
            read(home)["hooks"]["SessionStart"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(has(home, moved));
        // Out: theirs and the other hooks stay.
        assert!(remove(home).unwrap());
        assert!(!remove(home).unwrap());
        let c = read(home);
        assert_eq!(c["hooks"]["SessionStart"], json!([theirs]));
        assert!(c["hooks"].get("Stop").is_some());
    }

    #[test]
    fn alone_it_leaves_no_empty_hooks_behind() {
        let t = tempfile::tempdir().unwrap();
        let exe = Path::new("/bin/clio-memory");
        assert!(!remove(t.path()).unwrap(), "no file: nothing to do");
        assert!(install(t.path(), exe).unwrap());
        assert!(remove(t.path()).unwrap());
        assert_eq!(read(t.path()), json!({}));
    }

    #[test]
    fn a_file_that_is_not_an_object_is_not_touched() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join(".claude")).unwrap();
        std::fs::write(settings(t.path()), "[1]").unwrap();
        assert!(install(t.path(), Path::new("/bin/clio-memory")).is_err());
        assert_eq!(std::fs::read_to_string(settings(t.path())).unwrap(), "[1]");
    }
}
