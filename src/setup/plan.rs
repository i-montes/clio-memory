//! What setup does with a choice of agents: connect them, disconnect them, report on them.
//!
//! Every action is a `Step` with its own outcome, and a step that fails never stops the others:
//! an agent whose program breaks leaves the rest connected, and says why. Nothing of the
//! person's (another server or skill called `clio-memory`) is replaced without a yes or
//! `replace`; a declined agent gets nothing written at all.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::agents::{AgentId, Env, detect, shadowing, shadowing_note};
use super::hook;
use super::instructions::{
    add_instructions, has_old_instructions, instructions_file, remove_instructions,
};
use super::mcp::{McpState, mcp_connect, mcp_disconnect, mcp_state};
use super::modes::{self, Mode};
use super::permission;
use super::skill::{SkillDir, SkillFile, place_skill, placement, skill_state};
use super::{ensure_sleep, remove_sleep, sleep_is_clio_memorys, sleep_present};

/// What to connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub agents: Vec<AgentId>,
    /// Add the instructions line to each of them.
    pub instructions: bool,
    /// Replace another server or skill called `clio-memory` without asking.
    pub replace: bool,
    /// The connected agents not in `agents` are disconnected (only the TUI sets it: flags only
    /// add).
    pub exclusive: bool,
    /// How each of `agents` is connected; `None`: the way noted, else its default.
    pub mode: Option<Mode>,
}

/// One thing done (or not), for an agent or for all of them (`agent: None`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub agent: Option<AgentId>,
    pub what: String,
    pub outcome: Result<String, String>,
}

/// `Step::what` of the sleep's step.
pub const SLEEP: &str = "sueño";
/// `Step::what` of the step that deletes this binary (always the last).
pub const BINARY: &str = "binario";
/// What `agent_report` says of an agent that is there but not connected.
pub const NOT_CONNECTED: &str = "no conectado";

impl Step {
    fn new(agent: Option<AgentId>, what: &str, outcome: Result<String, String>) -> Step {
        Step {
            agent,
            what: what.to_owned(),
            outcome,
        }
    }

    /// The step as one line for the person: `✔ Claude Code: …`, `✖ Codex: …`.
    pub fn line(&self) -> String {
        let (mark, text) = match &self.outcome {
            Ok(text) => ("✔", text),
            Err(text) => ("✖", text),
        };
        match self.agent {
            Some(agent) => format!("{mark} {}: {text}", agent.label()),
            None => format!("{mark} {text}"),
        }
    }
}

fn is_connected(state: &McpState) -> bool {
    matches!(state, McpState::Ours | McpState::OtherPath(_))
}

/// The agents connected: noted as connected by skill, or with a `clio-memory` server of ours,
/// current or to be redone.
pub fn connected(env: &Env) -> Vec<AgentId> {
    connections(env)
        .into_iter()
        .filter(|(_, c)| *c == Some(true))
        .map(|(a, _)| a)
        .collect()
}

/// Whether each agent is connected; `None` when its state cannot be read (its program is not
/// there, or fails).
type Connections = BTreeMap<AgentId, Option<bool>>;

fn connections(env: &Env) -> Connections {
    let noted = modes::load(&env.data);
    AgentId::ALL
        .into_iter()
        .map(|a| (a, connection(env, &noted, a)))
        .collect()
}

fn connection(env: &Env, noted: &BTreeMap<AgentId, Mode>, agent: AgentId) -> Option<bool> {
    if noted.get(&agent) == Some(&Mode::Skill) {
        return Some(true);
    }
    mcp_state(env, agent).ok().map(|s| is_connected(&s))
}

/// After trying to change `agent`: what it is now, as far as can be read.
fn reread(env: &Env, agent: AgentId) -> Option<bool> {
    connection(env, &modes::load(&env.data), agent)
}

/// The agents the skill is for: the connected ones, and those whose state cannot be read but
/// that see our skill now (what cannot be checked is left as it is, never taken away on a guess).
fn skill_agents(env: &Env, conn: &Connections) -> Vec<AgentId> {
    conn.iter()
        .filter(|(a, c)| c.unwrap_or_else(|| sees_our_skill(&env.home, **a)))
        .map(|(a, _)| *a)
        .collect()
}

/// The skill folders `agent` reads.
fn read_by(agent: AgentId) -> impl Iterator<Item = SkillDir> {
    SkillDir::ALL
        .into_iter()
        .filter(move |d| d.readers().contains(&agent))
}

fn sees_our_skill(home: &Path, agent: AgentId) -> bool {
    read_by(agent).any(|d| {
        matches!(
            skill_state(&d.path(home)),
            SkillFile::Current | SkillFile::Old
        )
    })
}

/// Connects `sel.agents`, each by skill or by MCP (`sel.mode`, else the way noted, else its
/// default); then, with `exclusive`, disconnects the others; then puts the skill where every
/// connected agent sees it, and installs the nightly sleep.
pub fn apply(env: &Env, sel: &Selection, ask: &dyn Fn(&str) -> bool) -> Vec<Step> {
    let mut steps = Vec::new();
    let found: Vec<AgentId> = detect(env).into_iter().map(|f| f.agent).collect();
    let mut conn = connections(env);
    let chosen: Vec<AgentId> = AgentId::ALL
        .into_iter()
        .filter(|a| sel.agents.contains(a))
        .collect();
    // Where the skill is going, to ask about a foreign one before anything is written.
    let planned: Vec<AgentId> = AgentId::ALL
        .into_iter()
        .filter(|a| chosen.contains(a) || (!sel.exclusive && conn[a] == Some(true)))
        .collect();
    let planned_dirs = placement(&planned);
    let mut approved: Vec<PathBuf> = Vec::new();
    // Who sees our skill now: outside `exclusive` nobody loses it (flags only add, and a no
    // leaves that agent as it was).
    let saw: Vec<AgentId> = AgentId::ALL
        .into_iter()
        .filter(|a| sees_our_skill(&env.home, *a))
        .collect();
    // Whether anything was connected or disconnected: if not, there is nothing to place.
    let mut touched = false;
    let noted = modes::load(&env.data);

    for agent in chosen.iter().copied() {
        let label = agent.label();
        if !found.contains(&agent) {
            steps.push(Step::new(
                Some(agent),
                "MCP",
                Err(format!("no se encontró {label}")),
            ));
            continue;
        }
        let state = match mcp_state(env, agent) {
            Ok(state) => state,
            Err(e) => {
                steps.push(Step::new(Some(agent), "MCP", Err(e)));
                continue;
            }
        };
        let foreign_skills: Vec<PathBuf> = planned_dirs
            .iter()
            .filter(|d| d.readers().contains(&agent))
            .map(|d| d.path(&env.home))
            .filter(|p| skill_state(p) == SkillFile::Foreign)
            .collect();
        let foreign_mcp = matches!(state, McpState::Foreign(_));
        if (foreign_mcp || !foreign_skills.is_empty()) && !sel.replace {
            let what = match (foreign_mcp, !foreign_skills.is_empty()) {
                (true, true) => "un servidor MCP y una skill llamados clio-memory",
                (true, false) => "un servidor MCP llamado clio-memory",
                _ => "una skill clio-memory distinta",
            };
            if !ask(&format!("{label} ya tiene {what}. ¿Reemplazarlo?")) {
                steps.push(Step::new(
                    Some(agent),
                    "MCP",
                    Err(format!(
                        "{label} ya tiene {what}: no se cambió nada (usa --replace para reemplazarlo)"
                    )),
                ));
                continue;
            }
            approved.extend(foreign_skills);
        }
        let was = noted.get(&agent) == Some(&Mode::Skill);
        let (mode, why) = modes::resolve(env, sel.mode, &noted, agent);
        let (what, done) = match mode {
            Mode::Mcp => ("MCP", by_mcp(env, agent, &state, was)),
            Mode::Skill => ("por skill", by_skill(env, agent, &state, was)),
        };
        let done = done.map(|said| match why {
            Some(why) => format!("{said}; {why}"),
            None => said,
        });
        let ok = done.is_ok();
        // A failed connect may have removed what was there before adding: read it again.
        conn.insert(agent, if ok { Some(true) } else { reread(env, agent) });
        steps.push(Step::new(Some(agent), what, done));
        touched |= ok;
        // An earlier version's line is ours, added with a yes: renewing it is not adding one.
        if ok && (sel.instructions || has_old_instructions(env, agent)) {
            steps.push(Step::new(
                Some(agent),
                "instrucciones",
                add_line(env, agent),
            ));
        }
    }

    if sel.exclusive {
        let extra: Vec<AgentId> = AgentId::ALL
            .into_iter()
            .filter(|a| conn[a] == Some(true) && !chosen.contains(a))
            .collect();
        let still: Vec<AgentId> = chosen
            .iter()
            .copied()
            .filter(|a| conn[a] == Some(true))
            .collect();
        for agent in extra {
            touched = true;
            steps.extend(disconnect(env, agent, &still, &mut conn));
        }
    }
    if !touched {
        return steps;
    }

    // The connected agents, and those that saw the skill unless `exclusive` took them out.
    let mut agents = skill_agents(env, &conn);
    for a in saw {
        if !agents.contains(&a) && (!sel.exclusive || chosen.contains(&a)) {
            agents.push(a);
        }
    }
    agents.sort();
    let blocked = placement(&agents)
        .iter()
        .map(|d| d.path(&env.home))
        .any(|p| skill_state(&p) == SkillFile::Foreign && !approved.contains(&p));
    steps.extend(skill_step(env, &agents, sel.replace || !blocked));
    // The sleep is part of the memory, once some agent uses it.
    if !agents.is_empty() {
        steps.push(Step::new(None, SLEEP, ensure_sleep(env)));
    }
    steps
}

/// Connects `agent` by its MCP server; notes the mode, and in Claude Code takes the skill way's
/// permission rule away (`was`: it was noted as by skill).
fn by_mcp(env: &Env, agent: AgentId, state: &McpState, was: bool) -> Result<String, String> {
    let exe = env.exe.display();
    let said = match state {
        McpState::Ours => "el servidor MCP clio-memory ya está registrado".to_owned(),
        other => {
            mcp_connect(env, agent)?;
            match other {
                McpState::OtherPath(p) if *p == env.exe => {
                    "el servidor MCP clio-memory estaba desactivado; reactivado".to_owned()
                }
                McpState::OtherPath(p) => format!(
                    "el servidor MCP clio-memory apuntaba a {}; ahora a {exe}",
                    p.display()
                ),
                _ => format!("servidor MCP clio-memory registrado: {exe} mcp"),
            }
        }
    };
    // It reads its config only when it starts.
    let said = if agent == AgentId::ClaudeDesktop && *state != McpState::Ours {
        format!("{said} (reinicia Claude Desktop para que lo vea)")
    } else {
        said
    };
    modes::set(&env.data, agent, Some(Mode::Mcp))?;
    revoke_rule(env, agent, was)?;
    with_hook_installed(env, agent, said)
}

/// Takes Claude Code's rule away when there is something of ours to take: it was by skill, or the
/// rule is there. A settings.json that cannot be read is then left alone for someone who never
/// used the skill way.
fn revoke_rule(env: &Env, agent: AgentId, was_skill: bool) -> Result<(), String> {
    if agent == AgentId::ClaudeCode && (was_skill || permission::has(&env.home)) {
        permission::revoke(&env.home)?;
    }
    Ok(())
}

/// Connects `agent` by skill: no server (one of ours, or another the person agreed to replace, is
/// taken out); notes the mode, and in Claude Code adds the rule that lets it run
/// `clio-memory m …`. `was`: it was noted as by skill already.
fn by_skill(env: &Env, agent: AgentId, state: &McpState, was: bool) -> Result<String, String> {
    // Noted first: a failed removal then still counts as connected, and the next run finishes it.
    modes::set(&env.data, agent, Some(Mode::Skill))?;
    let removed = *state != McpState::Absent;
    if removed {
        mcp_disconnect(env, agent)?;
    }
    let ruled = agent == AgentId::ClaudeCode && permission::allow(&env.home)?;
    let already = if was && !removed && !ruled {
        "ya estaba "
    } else {
        ""
    };
    with_hook_installed(
        env,
        agent,
        format!("{already}conectado por skill: corre «clio-memory m …» (sin proceso por sesión)"),
    )
}

/// In Claude Code, the session-start hook that reads the memory; the step says when it was put in.
/// A settings.json it cannot edit does not undo the connection: the step says so, and `doctor`
/// keeps saying it until `setup` can put the hook in.
fn with_hook_installed(env: &Env, agent: AgentId, said: String) -> Result<String, String> {
    if agent != AgentId::ClaudeCode {
        return Ok(said);
    }
    Ok(match hook::install(&env.home, &env.exe) {
        Ok(true) => format!("{said}; hook de inicio de sesión puesto"),
        Ok(false) => said,
        Err(e) => format!("{said}; sin hook de inicio de sesión: {e}"),
    })
}

/// The instructions line in `agent`, as a step's outcome.
fn add_line(env: &Env, agent: AgentId) -> Result<String, String> {
    let file = instructions_file(env, agent);
    Ok(match add_instructions(env, agent)? {
        Some(at) => format!("línea añadida a {}", at.display()),
        None => format!(
            "la línea de {} ya está",
            file.file_name()
                .unwrap_or(file.as_os_str())
                .to_string_lossy()
        ),
    })
}

/// Takes `agent`'s line out; `still` stay connected (see `remove_instructions`).
fn remove_line(env: &Env, agent: AgentId, still: &[AgentId]) -> Option<Step> {
    let done = match remove_instructions(env, agent, still) {
        Ok(None) => return None,
        Ok(Some(file)) => Ok(format!("línea quitada de {}", file.display())),
        Err(e) => Err(e),
    };
    Some(Step::new(Some(agent), "instrucciones", done))
}

/// Disconnects an agent that is connected: its server (or its skill way: the mode noted, and in
/// Claude Code the permission rule), then its line.
fn disconnect(env: &Env, agent: AgentId, still: &[AgentId], conn: &mut Connections) -> Vec<Step> {
    let skill = modes::load(&env.data).get(&agent) == Some(&Mode::Skill);
    let done = (|| {
        // By skill there is no server of ours, unless one was put back by hand.
        let server = !skill || mcp_state(env, agent).is_ok_and(|s| is_connected(&s));
        if server {
            mcp_disconnect(env, agent)?;
        }
        modes::set(&env.data, agent, None)?;
        revoke_rule(env, agent, skill)?;
        if agent == AgentId::ClaudeCode {
            hook::remove(&env.home)?;
        }
        Ok(if server {
            "servidor MCP clio-memory quitado"
        } else {
            "conexión por skill quitada"
        }
        .to_owned())
    })();
    let ok = done.is_ok();
    conn.insert(agent, if ok { Some(false) } else { reread(env, agent) });
    let mut steps = vec![Step::new(Some(agent), "MCP", done)];
    if ok {
        steps.extend(remove_line(env, agent, still));
    }
    steps
}

/// The skill placed for `agents` (and taken from the folders they do not need), as one step;
/// none when there was nothing to do or say.
fn skill_step(env: &Env, agents: &[AgentId], replace: bool) -> Option<Step> {
    let done = place_skill(&env.home, agents, replace).map(|said| {
        said.iter()
            .map(|l| match l.strip_prefix("skill al día en ") {
                Some(at) => format!("la skill ya está en {at}"),
                None => l.clone(),
            })
            .collect::<Vec<_>>()
            .join("; ")
    });
    if done.as_ref().is_ok_and(String::is_empty) {
        return None;
    }
    Some(Step::new(None, "skill", done))
}

/// Takes clio-memory out of `agents` (and the skill out of the folders only they needed), or
/// with `None` out of every agent, with the nightly sleep, and last this binary when it is where
/// the installer put it and nothing failed before. A server or skill called `clio-memory` that
/// is not ours is never touched; the memory and the models stay.
pub fn uninstall(env: &Env, agents: Option<&[AgentId]>) -> Vec<Step> {
    uninstall_with(env, agents, &Vec::new)
}

/// `uninstall`, with `before_binary` run after the agents and the sleep and before this binary
/// goes (`--models`, `--data`): a step of it that fails keeps the binary too. It runs also with
/// `agents`, where no binary goes.
pub fn uninstall_with(
    env: &Env,
    agents: Option<&[AgentId]>,
    before_binary: &dyn Fn() -> Vec<Step>,
) -> Vec<Step> {
    let mut steps = Vec::new();
    let found: Vec<AgentId> = detect(env).into_iter().map(|f| f.agent).collect();
    let mut conn = connections(env);
    let leaving: Vec<AgentId> = match agents {
        Some(list) => AgentId::ALL
            .into_iter()
            .filter(|a| list.contains(a))
            .collect(),
        None => AgentId::ALL.to_vec(),
    };
    let still: Vec<AgentId> = AgentId::ALL
        .into_iter()
        .filter(|a| !leaving.contains(a) && conn[a] == Some(true))
        .collect();
    for agent in leaving.iter().copied() {
        // By MCP or by skill: `disconnect` takes either way out.
        if conn[&agent] == Some(true) {
            steps.extend(disconnect(env, agent, &still, &mut conn));
            continue;
        }
        match mcp_state(env, agent) {
            Ok(McpState::Foreign(_)) => steps.push(Step::new(
                Some(agent),
                "MCP",
                Ok("el servidor MCP llamado clio-memory no es este: no se tocó".to_owned()),
            )),
            Ok(_) => {}
            // Asked for by name, or there to be asked: it says why it could not be read. An
            // agent that is not on this machine has nothing to take out.
            Err(e) if agents.is_some() || found.contains(&agent) => {
                steps.push(Step::new(Some(agent), "MCP", Err(e)));
            }
            Err(_) => {}
        }
        steps.extend(remove_line(env, agent, &still));
    }

    let rest = match agents {
        Some(_) => skill_agents(env, &conn)
            .into_iter()
            .filter(|a| !leaving.contains(a))
            .collect(),
        None => Vec::new(),
    };
    steps.extend(skill_step(env, &rest, false));
    if agents.is_some() {
        steps.extend(before_binary());
        return steps;
    }

    // Every way noted went with its agent; with something left undone, the file keeps it.
    if !steps.iter().any(|s| s.outcome.is_err()) {
        let file = modes::file(&env.data);
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => steps.push(Step::new(
                None,
                "modos",
                Err(format!("{}: {e}", file.display())),
            )),
            _ => {}
        }
    }
    if sleep_present(&env.home) {
        steps.push(Step::new(
            None,
            SLEEP,
            if sleep_is_clio_memorys(&env.home) {
                remove_sleep(&env.home, env.service).map(|()| "sueño quitado".to_owned())
            } else {
                Ok("hay otro sueño (de Clio u otro binario): no se tocó".to_owned())
            },
        ));
    }
    steps.extend(before_binary());
    if placed_by_installer(env) {
        let exe = env.exe.display();
        // With something left undone, the binary stays, so `uninstall` can run again.
        let done = if steps.iter().any(|s| s.outcome.is_err()) {
            Err(format!(
                "se dejó {exe}: algo no se pudo quitar; corre `clio-memory uninstall` otra vez"
            ))
        } else {
            std::fs::remove_file(&env.exe)
                .map(|()| format!("binario borrado: {exe}"))
                .map_err(|e| format!("{exe}: {e}"))
        };
        steps.push(Step::new(None, BINARY, done));
    }
    steps
}

/// Whether this binary is in the folder `install.sh` puts it in: `env.bin_dir`
/// (`$CLIO_MEMORY_BIN_DIR`), else `~/.local/bin`.
fn placed_by_installer(env: &Env) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let Some(dir) = env.exe.parent().map(canon) else {
        return false;
    };
    env.bin_dir
        .iter()
        .cloned()
        .chain([env.home.join(".local/bin")])
        .any(|d| canon(&d) == dir)
}

/// How an agent found on this machine is, for `doctor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    /// Connected, with the current skill.
    Ok,
    /// Not connected (or, as far as can be told, not): nothing to fix.
    Off,
    /// Something to fix.
    Fail,
}

/// Each agent found on this machine: how it is and what is the matter: `conectado (skill)`,
/// `conectado (MCP)`, `no conectado` (`NOT_CONNECTED`), or what is wrong. An agent whose state
/// cannot be read is `Off` while it does not see our skill (most likely it was never connected),
/// else `Fail`.
pub fn agent_report(env: &Env) -> Vec<(AgentId, Health, String)> {
    let noted = modes::load(&env.data);
    detect(env)
        .into_iter()
        .map(|f| {
            let agent = f.agent;
            if noted.get(&agent) == Some(&Mode::Skill) {
                let (health, text) = with_hook(env, agent, skill_way_report(env, agent));
                return (agent, health, text);
            }
            let (health, text) = match mcp_state(env, agent) {
                Err(e) if sees_our_skill(&env.home, agent) => (Health::Fail, e),
                Err(e) => (Health::Off, format!("no se pudo leer su estado: {e}")),
                Ok(McpState::Absent) => (Health::Off, NOT_CONNECTED.to_owned()),
                Ok(McpState::Foreign(what)) => (
                    Health::Fail,
                    format!("otro servidor MCP se llama clio-memory: {what}"),
                ),
                Ok(McpState::OtherPath(p)) if p == env.exe => {
                    (Health::Fail, "el MCP está desactivado".to_owned())
                }
                Ok(McpState::OtherPath(p)) => {
                    (Health::Fail, format!("el MCP apunta a {}", p.display()))
                }
                Ok(McpState::Ours) => {
                    with_hook(env, agent, skill_report(&env.home, agent, Mode::Mcp))
                }
            };
            (agent, health, text)
        })
        .collect()
}

/// A connected Claude Code also needs its session-start hook, pointed at this binary.
fn with_hook(env: &Env, agent: AgentId, (health, text): (Health, String)) -> (Health, String) {
    if agent == AgentId::ClaudeCode && health == Health::Ok && !hook::has(&env.home, &env.exe) {
        return (
            Health::Fail,
            "conectado, pero falta el hook de inicio de sesión en ~/.claude/settings.json (clio-memory setup lo repone)".to_owned(),
        );
    }
    (health, text)
}

/// An agent connected by skill: `clio-memory` on the `PATH` is this binary, Claude Code may run
/// it (the permission rule), and it sees the skill.
fn skill_way_report(env: &Env, agent: AgentId) -> (Health, String) {
    if env.program("clio-memory").is_none() {
        let dir = env.exe.parent().unwrap_or(&env.exe).display();
        return (
            Health::Fail,
            format!("por skill, pero «clio-memory» no está en el PATH (agrega {dir} al PATH)"),
        );
    }
    if let Some(other) = shadowing(env) {
        return (
            Health::Fail,
            format!("por skill, pero {}", shadowing_note(env, &other)),
        );
    }
    if agent == AgentId::ClaudeCode && !permission::has(&env.home) {
        return (
            Health::Fail,
            format!(
                "por skill, pero falta la regla «{}» en ~/.claude/settings.json (clio-memory setup la repone)",
                permission::RULE
            ),
        );
    }
    skill_report(&env.home, agent, Mode::Skill)
}

/// A connected agent's skill: ours and current in a folder it reads, and nothing foreign there.
fn skill_report(home: &Path, agent: AgentId, mode: Mode) -> (Health, String) {
    let states: Vec<(PathBuf, SkillFile)> = read_by(agent)
        .map(|d| d.path(home))
        .map(|p| {
            let s = skill_state(&p);
            (p, s)
        })
        .collect();
    let first = |want: SkillFile| states.iter().find(|(_, s)| *s == want).map(|(p, _)| p);
    if let Some(p) = first(SkillFile::Foreign) {
        (Health::Fail, format!("skill ajena en {}", p.display()))
    } else if first(SkillFile::Current).is_some() {
        let way = match mode {
            Mode::Skill => "skill",
            Mode::Mcp => "MCP",
        };
        (Health::Ok, format!("conectado ({way})"))
    } else if let Some(p) = first(SkillFile::Old) {
        (
            Health::Fail,
            format!("skill desactualizada en {}", p.display()),
        )
    } else if mode == Mode::Skill {
        (
            Health::Fail,
            "por skill, pero no ve la skill (clio-memory setup la repone)".to_owned(),
        )
    } else {
        (Health::Fail, "falta la skill".to_owned())
    }
}
