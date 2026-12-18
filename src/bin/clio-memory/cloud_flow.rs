//! The cloud from the person's side: `setup cloud` (the guided connection to their own Cloudflare,
//! or to a Worker already deployed), the question inside `setup`, and the `cloud` orders. Each
//! step shows as `setup`'s do (✔/✖ with the reason), and a run again resumes where one stopped.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clio_memory::agent::memory::DB_FILE;
use clio_memory::cloud::http::curl_call;
use clio_memory::cloud::join::{self, Brought, SET_ASIDE};
use clio_memory::cloud::remote::Remote;
use clio_memory::cloud::{self, Answer, Config, HIVE_PROTOCOL, PROTOCOL, Pass, WORKER_VERSION};
use clio_memory::setup::agents::Env;
use clio_memory::setup::cloud::{self as wrangler, Wrangler};
use clio_memory::setup::plan::Step;
use serde_json::Value;

use crate::setup_flow::Screen;

/// The one question `setup` asks also with `--yes` (in a terminal, and only once).
pub const QUESTION: &str = "¿Guardar tu memoria también en Cloudflare? Se crea un Worker y una base D1 en tu cuenta. Todo lo que hay en la memoria (también lo que espera revisión) queda allí legible, y lo que purgues sigue recuperable desde tu cuenta hasta 30 días (7 en el plan gratis).";

/// Shows a step and gives its outcome back.
fn step(
    screen: &mut dyn Screen,
    what: &str,
    outcome: Result<String, String>,
) -> Result<String, String> {
    screen.step(&Step {
        agent: None,
        what: what.to_owned(),
        outcome: outcome.clone(),
    });
    outcome
}

/// Shows a failed step and stops with it.
fn fail<T>(screen: &mut dyn Screen, what: &str, why: impl Into<String>) -> Result<T, String> {
    Err(step(screen, what, Err(why.into()))
        .err()
        .unwrap_or_default())
}

/// The end of `setup`: in a terminal, the question when it was never answered, or the Worker
/// deployed again when the one in the cloud is older than this binary's. Nothing it does changes
/// how `setup` ends.
pub fn offer(screen: &mut dyn Screen, env: &Env, terminal: bool) {
    if !terminal {
        return;
    }
    match cloud::load(&env.data) {
        Err(e) => {
            let _ = step(screen, "nube", Err(e));
        }
        Ok(Answer::Unasked) => ask(screen, env),
        Ok(Answer::Yes(cfg)) => {
            let seen = cloud::state(&env.data).worker_version;
            let version = seen.or_else(|| {
                let state = ask_state(&curl_of(env), &cfg, 10).ok()?;
                if cfg.hive {
                    Some(hive_version(&state))
                } else {
                    version_of(&state)
                }
            });
            if version.is_some_and(|v| v < WORKER_VERSION) {
                screen.note(
                    "El Worker de tu nube es de una versión anterior: se despliega el de esta.",
                );
                let _ = connect(screen, env);
            }
        }
        Ok(Answer::No) => {}
    }
}

/// The cloud's question, never answered before: its answer is done here.
fn ask(screen: &mut dyn Screen, env: &Env) {
    let first = own(screen, env);
    match screen.choose(QUESTION, &[first, JOIN, NONE], 2) {
        Some(0) => {
            let _ = connect_as(screen, env, first == CONNECT_ACCOUNT);
        }
        Some(1) => {
            let _ = join_by_code(screen, env);
        }
        Some(_) => match cloud::decline(&env.data) {
            Ok(()) => screen.note(
                "No se sube nada a la nube; `clio-memory setup cloud` la conecta cuando quieras.",
            ),
            Err(e) => {
                let _ = step(screen, "nube", Err(e));
            }
        },
        // cancelled: asked again next time
        None => {}
    }
}

/// A hive's Worker version: its state says it from version 2 on; one that does not is version 1.
fn hive_version(state: &Value) -> u32 {
    version_of(state).unwrap_or(1)
}

fn version_of(state: &Value) -> Option<u32> {
    state["worker_version"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
}

/// The `curl` on the machine's `PATH`.
fn curl_of(env: &Env) -> PathBuf {
    env.program("curl").unwrap_or_else(|| "curl".into())
}

/// `CLIO_HIVE=1`: `setup cloud` deploys the hive and joins it (delivery 2). See `hive-worker` in
/// Cargo.toml for why it is gated.
fn hive_wanted() -> bool {
    std::env::var_os("CLIO_HIVE").is_some_and(|v| v == "1")
}

/// What D1 names as its writer once the hive copies into it (`COPY_AS` in cloud/hive/js/worker.js).
const HIVE_WRITER: &str = "colmena";

/// What `ask_state` says of a 401.
const REFUSED_KEY: &str = "la nube no acepta la clave";

/// `GET /v1/state`: the cloud's answer, or why there was none.
fn ask_state(curl: &Path, cfg: &Config, max_time: u32) -> Result<Value, String> {
    let (status, body) = curl_call(curl.to_path_buf(), max_time)(cfg, "GET", "/v1/state", None)?;
    match status {
        200 => serde_json::from_str::<Value>(&body)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| "la nube contestó algo que no se entiende".to_owned()),
        401 => Err(REFUSED_KEY.into()),
        s => Err(format!("la nube contestó {s}")),
    }
}

/// The last operation of the memory here; 0 without one (or without a memory).
fn local_last(data: &Path) -> i64 {
    clio_memory::Engine::open(
        &data.join(DB_FILE),
        clio_memory::OpenMode::ReadOnly,
        Arc::new(clio_memory::SystemClock),
    )
    .and_then(|e| e.last_op())
    .unwrap_or(0)
}

/// The mark (`Engine::op_mark`) of operation `id` here; `None` for 0, or one this memory lacks.
fn local_mark(data: &Path, id: i64) -> Option<String> {
    if id == 0 {
        return None;
    }
    clio_memory::Engine::open(
        &data.join(DB_FILE),
        clio_memory::OpenMode::ReadOnly,
        Arc::new(clio_memory::SystemClock),
    )
    .and_then(|e| e.op_mark(id))
    .ok()
    .flatten()
}

/// The name of this machine, as the system has it.
pub(crate) fn hostname() -> String {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .find_map(|f| std::fs::read_to_string(f).ok())
        .or_else(|| {
            let out = std::process::Command::new("uname")
                .arg("-n")
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&out.stdout).into_owned())
        })
        // Windows has no `uname`
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// The menu's options: a cloud of its own, the one another device has, none.
pub(crate) const CREATE: &str = "Sí, crear mi nube en Cloudflare (es mi primer equipo)";
/// In place of `CREATE` when Wrangler already has a session here: the cloud in that account is
/// found and used (this device gets its own key), or one is made there.
pub(crate) const CONNECT_ACCOUNT: &str =
    "Sí, con mi cuenta de Cloudflare (usa la nube que ya tengo ahí, o crea una)";
pub(crate) const JOIN: &str = "Conectar a la nube que ya tengo en otro equipo";
pub(crate) const NONE: &str = "No, la memoria se queda solo en este equipo";

/// The menu's first option: `CONNECT_ACCOUNT` when `wrangler` is on the `PATH` with a session
/// (only `whoami`, no browser, no `npx` download), else `CREATE`. Both go to `connect`.
fn own(screen: &mut dyn Screen, env: &Env) -> &'static str {
    let path = std::env::join_paths(&env.path).unwrap_or_default();
    match wrangler::find_wrangler(&path) {
        Some(w) if w.prefix.is_empty() => {
            screen.note("Buscando tu sesión de Cloudflare…");
            if wrangler::logged_in(&w) {
                CONNECT_ACCOUNT
            } else {
                CREATE
            }
        }
        _ => CREATE,
    }
}

/// How to get the link code, said before it is asked for.
const HOW_TO_LINK: &str = "Para conectar este equipo necesitas el código de enlace de tu otro equipo. Allí, en una terminal, corre:\n\n    clio-memory cloud link\n\nCopia la línea que muestra (empieza por https:// y lleva un #) y pégala aquí. Es la llave de tu memoria: llévala tú, no la mandes por chat ni por correo.";

/// The way to the menu's join, for the messages that send the person there.
fn join_hint(other: &str) -> String {
    format!(
        "para usarla en este equipo, corre `clio-memory setup cloud` aquí y elige «{JOIN}» (el código sale de `clio-memory cloud link` en «{other}»)"
    )
}

/// `setup cloud` with nothing else: a device without a cloud chooses between starting one and
/// joining the one another device has (with the link code), so nobody needs `--restore` or
/// `--url`. A device already connected goes on to `connect`.
pub fn guided(screen: &mut dyn Screen, env: &Env) -> Result<Config, String> {
    if !matches!(cloud::load(&env.data), Ok(Answer::Yes(_))) {
        let first = own(screen, env);
        match screen.choose(MENU, &[first, JOIN], 0) {
            Some(0) => return connect_as(screen, env, first == CONNECT_ACCOUNT),
            Some(_) => return join_by_code(screen, env),
            None => return fail(screen, "nube", "cancelado: no se cambió nada"),
        }
    }
    connect(screen, env)
}

/// The menu's join: how to get the code, then the code into the hive or the cloud's restore.
fn join_by_code(screen: &mut dyn Screen, env: &Env) -> Result<Config, String> {
    screen.note(HOW_TO_LINK);
    let Some(code) = screen.secret(CODE) else {
        return fail(screen, "nube", "cancelado: no se cambió nada");
    };
    if hive_wanted() {
        let (url, token) = match cloud::parse_link(&code, false) {
            Ok(pair) => pair,
            Err(e) => return fail(screen, "nube", e),
        };
        return join(screen, env, &url, &token, false);
    }
    restore(screen, env, || Ok(code), false)
}

/// `setup cloud`'s menu, and the prompt for the link code.
const MENU: &str = "¿Qué quieres hacer?";
const CODE: &str = "Código de enlace";
const ACCOUNT: &str = "¿En cuál de tus cuentas de Cloudflare va la nube?";
const NO_CLOUD_HERE: &str =
    "No hay una nube de clio-memory en esta cuenta de Cloudflare. ¿Qué hago?";
const CREATE_HERE: &str = "Crearla en esta cuenta (es mi primer equipo)";
const UPLOAD_ANYWAY: &str = "¿Subir la memoria igual?";
const SET_ASIDE_OWN: &str = "¿Apartarla y traer la memoria de la nube?";
const WITHOUT_SECRETS: &str = "¿restaurar sin";
const TAKE_OVER: &str = "¿Este equipo pasa a ser el que escribe?";

/// The stable id of a question or an option the cloud's flow shows, for `--protocol jsonl`
/// (its texts are Spanish and may change; these do not). `None` for any other text.
pub fn key_of(text: &str) -> Option<&'static str> {
    [
        (QUESTION, "cloud.question"),
        (CREATE, "cloud.create"),
        (CONNECT_ACCOUNT, "cloud.connect_account"),
        (NO_CLOUD_HERE, "cloud.no_cloud_here"),
        (CREATE_HERE, "cloud.create_here"),
        (JOIN, "cloud.join"),
        (NONE, "cloud.none"),
        (MENU, "cloud.menu"),
        (CODE, "cloud.link_code"),
        (ACCOUNT, "cloud.account"),
        (UPLOAD_ANYWAY, "cloud.upload_secrets"),
        (SET_ASIDE_OWN, "cloud.set_aside"),
        (WITHOUT_SECRETS, "cloud.restore_without_secrets"),
        (TAKE_OVER, "cloud.take_over"),
    ]
    .into_iter()
    // some questions start with what they count («2 memorias…: ¿restaurar sin ellas?»)
    .find(|(said, _)| text.starts_with(said) || text.contains(&format!(": {said}")))
    .map(|(_, key)| key)
}

/// The guided connection to the person's own Cloudflare (steps 1–7 of «El setup guiado»). Each
/// step looks first at whether it is done: a `cloud.json` whose Worker answers at this version
/// needs nothing deployed; an existing database is reused; its token and its device stay.
pub fn connect(screen: &mut dyn Screen, env: &Env) -> Result<Config, String> {
    connect_as(screen, env, false)
}

/// `connect`; `from_account` when the person chose `CONNECT_ACCOUNT`: an account without the
/// cloud asks first whether to make it there (the cloud may be in another account).
fn connect_as(screen: &mut dyn Screen, env: &Env, from_account: bool) -> Result<Config, String> {
    let data = &env.data;
    let curl = curl_of(env);
    let saved = match cloud::load(data) {
        Ok(Answer::Yes(cfg)) => Some(cfg),
        Ok(_) => None,
        Err(e) => return fail(screen, "nube", e),
    };
    match &saved {
        Some(cfg) => match ask_state(&curl, cfg, 30) {
            // a hive whose state says no version is of before device keys: deployed again below
            Ok(state) if cfg.hive && hive_version(&state) >= WORKER_VERSION => {
                step(
                    screen,
                    "Worker",
                    Ok(format!("la colmena ya responde en {}", cfg.url)),
                )?;
                return finish_hive(screen, env, &curl, cfg.clone(), &state);
            }
            Ok(state)
                if !hive_wanted() && version_of(&state).is_some_and(|v| v >= WORKER_VERSION) =>
            {
                step(screen, "Worker", Ok(format!("ya responde en {}", cfg.url)))?;
                return finish(screen, data, &curl, cfg.clone(), &state);
            }
            // an older Worker: deployed again below, only in its own account and at its address
            Ok(_) => {}
            // nothing is deployed from here: replacing the token would cut off whoever holds it
            Err(e) if e == REFUSED_KEY => {
                return fail(
                    screen,
                    "nube",
                    format!(
                        "la nube de este equipo ({}) no acepta su clave: no se desplegó nada. Para conectarlo de nuevo: `clio-memory setup cloud --remove` y luego `clio-memory setup cloud`, o `clio-memory cloud link` en el equipo que sí sube y aquí `clio-memory setup cloud --url URL --token-stdin`",
                        cfg.url
                    ),
                );
            }
            Err(e) => {
                return fail(
                    screen,
                    "nube",
                    format!(
                        "no se llegó a la nube de este equipo ({}): {e}; no se desplegó nada (vuelve a correrlo con conexión)",
                        cfg.url
                    ),
                );
            }
        },
        None => secrets(screen, data)?,
    }

    let path = std::env::join_paths(&env.path).unwrap_or_default();
    let Some(mut w) = wrangler::find_wrangler(&path) else {
        return fail(
            screen,
            "Wrangler",
            "no hay wrangler ni npx: instala Node.js (https://nodejs.org) y vuelve a correr `clio-memory setup cloud`",
        );
    };
    let how = if w.prefix.is_empty() {
        w.program.display().to_string()
    } else {
        format!("{} {}", w.program.display(), w.prefix.join(" "))
    };
    step(screen, "Wrangler", Ok(how))?;
    session(screen, &w)?;
    // the account chosen the first time: a deploy again goes there without asking
    w.account = match saved.as_ref().and_then(|c| c.account.clone()) {
        Some(id) => Some(id),
        None => account(screen, &w)?,
    };
    let device = match &saved {
        Some(cfg) => cfg.device.clone(),
        None => cloud::device_name(&hostname()),
    };

    let id = match wrangler::database_id(&w) {
        Err(e) => return fail(screen, "base", e),
        Ok(Some(id)) => {
            // Whose it is, before any wrangler write: its log is a beginning of this one, and a
            // connected device's names it as the writer. A device's name alone can be another
            // machine's: the log tells them apart.
            let head = match wrangler::d1_head(&w, &id) {
                Ok(head) => head,
                Err(e) => return fail(screen, "base", e),
            };
            // Without a `cloud.json`, an empty log that names this device (a claim whose
            // `cloud.json` was lost, or removed with `--remove`) is this device's to use. With
            // one, a D1 with nobody writing can be another account's: `--remove` first.
            // A device joined to the hive: the hive, which copies into D1 as «colmena», is its
            // cloud (its own log is not D1's).
            let our_hive = saved.as_ref().is_some_and(|c| c.hive)
                && head.writer.as_deref() == Some(HIVE_WRITER);
            let ours = our_hive
                || local_mark(data, head.last_op) == head.last_op_hash
                    && match (&saved, &head.writer) {
                        (Some(cfg), Some(writer)) => *writer == cfg.device,
                        (Some(_), None) => false,
                        (None, None) => true,
                        (None, Some(writer)) => *writer == device,
                    };
            // a cloud another device keeps, in this account: this one joins it with a key of its own
            if !ours && saved.is_none() && head.writer.is_some() {
                let hive = head.writer.as_deref() == Some(HIVE_WRITER);
                return join_by_account(screen, env, &w, &id, &head, hive);
            }
            if !ours && head.writer.as_deref() == Some(HIVE_WRITER) {
                return fail(
                    screen,
                    "base",
                    "esta cuenta ya tiene una colmena: no se desplegó nada. Para unir este equipo: `clio-memory cloud link` en un equipo que ya está en ella, y aquí `CLIO_HIVE=1 clio-memory setup cloud --url URL --token-stdin`",
                );
            }
            if !ours {
                let name = wrangler::NAME;
                return match (&saved, head.writer) {
                    (None, Some(other)) => others(screen, &other),
                    (Some(cfg), Some(other)) if other != cfg.device => fail(
                        screen,
                        "base",
                        // the way out is the displaced device's, never deleting that cloud
                        format!(
                            "la base {name} de esta cuenta es de otro equipo («{}»): no se desplegó nada. Para seguir con esa nube aquí: {}",
                            crate::output::from_cloud(&other),
                            start_again()
                        ),
                    ),
                    (Some(_), None) => fail(
                        screen,
                        "base",
                        format!(
                            "nadie escribe en la base {name} de esta cuenta, y la nube de este equipo siempre lo nombra: no se desplegó nada. Si esa base es la tuya: `clio-memory setup cloud --remove` y luego `clio-memory setup cloud`"
                        ),
                    ),
                    _ => fail(
                        screen,
                        "base",
                        format!(
                            "la base {name} de esta cuenta guarda otra memoria que la de este equipo: no se desplegó nada. {}",
                            start_over()
                        ),
                    ),
                };
            }
            step(
                screen,
                "base",
                Ok(format!("{} ya estaba en tu cuenta: se usa", wrangler::NAME)),
            )?;
            id
        }
        // the database of a cloud already connected is never made anew (in another account)
        Ok(None) if saved.is_some() => {
            let url = saved.as_ref().map(|c| c.url.as_str()).unwrap_or_default();
            return fail(
                screen,
                "base",
                format!(
                    "la base {} no está en esta cuenta de Cloudflare: la nube de este equipo está en {url}. Entra con la cuenta de esa nube, o desconéctala con `clio-memory setup cloud --remove`",
                    wrangler::NAME
                ),
            );
        }
        Ok(None) if from_account && !create_here(screen)? => return join_by_code(screen, env),
        Ok(None) => match wrangler::create_database(&w) {
            Ok(id) => {
                step(screen, "base", Ok(format!("{} creada", wrangler::NAME)))?;
                id
            }
            Err(e) => return fail(screen, "base", e),
        },
    };
    let token = match &saved {
        Some(cfg) => cfg.token.clone(),
        None => match cloud::new_token() {
            Ok(t) => t,
            Err(e) => return fail(screen, "Worker", e),
        },
    };
    // A device that joined with a key of its own deploys again without setting the secret: its
    // key is not the Worker's, and the devices that hold the Worker's own must keep it.
    let own_key = match &saved {
        Some(_) => match wrangler::has_key(&w, &id, &wrangler::key_hash(&token)) {
            Ok(own) => own,
            Err(e) => return fail(screen, "llave", e),
        },
        None => false,
    };
    let how = wrangler::Deploy {
        token: (!own_key).then_some(token.as_str()),
        url: saved.as_ref().map(|c| c.url.as_str()),
    };
    // a hive already connected is deployed again as a hive
    let hive = hive_wanted() || saved.as_ref().is_some_and(|c| c.hive);
    let deployed = if hive {
        wrangler::deploy_hive(&w, &id, how)
    } else {
        wrangler::deploy(&w, &id, how)
    };
    let printed = match deployed {
        Ok(url) => {
            step(screen, "Worker", Ok(format!("desplegado en {url}")))?;
            url
        }
        Err(e) => return fail(screen, "Worker", e),
    };
    // A cloud already connected keeps its address: the database is its own (its writer is this
    // device), and the person may reach the Worker by a domain of their own.
    let url = saved.as_ref().map_or(printed, |c| c.url.clone());
    let cfg = Config {
        url,
        token,
        device,
        account: w.account.clone(),
        hive,
    };
    match ask_state(&curl, &cfg, 30) {
        Ok(state) if cfg.hive => finish_hive(screen, env, &curl, cfg, &state),
        Ok(state) => finish(screen, data, &curl, cfg, &state),
        Err(e) => {
            // kept: a run again finds its token, and only waits for the Worker to answer
            if let Err(e) = cloud::save(data, &cfg) {
                return fail(screen, "nube", e);
            }
            fail(
                screen,
                "nube",
                format!(
                    "{e}: un Worker nuevo tarda a veces en contestar; vuelve a correr `clio-memory setup cloud` en un momento"
                ),
            )
        }
    }
}

/// `setup cloud --url URL --token-stdin`: a Worker already deployed (by another device, or on a
/// machine without a browser), with no Wrangler: the device's name, a check, the first upload.
pub fn join(
    screen: &mut dyn Screen,
    env: &Env,
    url: &str,
    token: &str,
    allow_http: bool,
) -> Result<Config, String> {
    let (url, token) = match cloud::parse_link(&format!("{url}#{token}"), allow_http) {
        Ok(pair) => pair,
        Err(e) => return fail(screen, "nube", e),
    };
    let saved = match cloud::load(&env.data) {
        Ok(Answer::Yes(cfg)) => Some(cfg),
        Ok(_) => None,
        Err(e) => return fail(screen, "nube", e),
    };
    let named = saved.as_ref().map(|cfg| cfg.device.clone());
    if saved.is_none() {
        secrets(screen, &env.data)?;
    }
    join_as(screen, env, &url, &token, named, hive_wanted())
}

/// `join` once the link is read: `device` is this device's name when it already has one (its
/// `cloud.json`, or the key it just got); without one, the machine's, beside the cloud's writer.
fn join_as(
    screen: &mut dyn Screen,
    env: &Env,
    url: &str,
    token: &str,
    device: Option<String>,
    hive: bool,
) -> Result<Config, String> {
    // joined with the link code or a key of its own: this device never deploys
    let mut cfg = Config {
        url: url.to_owned(),
        token: token.to_owned(),
        device: device.clone().unwrap_or_default(),
        account: None,
        hive,
    };
    let curl = curl_of(env);
    let state = match ask_state(&curl, &cfg, 30) {
        Ok(state) => state,
        Err(e) => return fail(screen, "nube", format!("{e}: no se guardó nada")),
    };
    if device.is_none() {
        // a machine named like the cloud's writer would take its place: it gets `-2`
        let writer = state["writer"].as_str().unwrap_or_default();
        cfg.device = device_beside(screen, writer, cloud::device_name(&hostname()))?;
    }
    if cfg.hive {
        finish_hive(screen, env, &curl, cfg, &state)
    } else {
        finish(screen, &env.data, &curl, cfg, &state)
    }
}

/// With `CONNECT_ACCOUNT` chosen and no cloud in the account: making one there, or the link
/// (the cloud may be in another account). `true` to make it.
fn create_here(screen: &mut dyn Screen) -> Result<bool, String> {
    match screen.choose(NO_CLOUD_HERE, &[CREATE_HERE, JOIN], 0) {
        Some(0) => Ok(true),
        Some(_) => Ok(false),
        None => fail(screen, "nube", "cancelado: no se creó nada"),
    }
}

/// The cloud another device keeps in this account, joined through Wrangler without the link: a
/// key of this device's own (only its sha256 goes into D1, `device_keys`, under a name no other
/// device holds), the Worker deployed again only when it is older than this binary's (its
/// `CLIO_TOKEN` untouched), then the same join as with the link: the restore, or the hive.
fn join_by_account(
    screen: &mut dyn Screen,
    env: &Env,
    w: &Wrangler,
    id: &str,
    head: &wrangler::D1Head,
    hive: bool,
) -> Result<Config, String> {
    let other = crate::output::from_cloud(head.writer.as_deref().unwrap_or_default());
    step(
        screen,
        "base",
        Ok(format!(
            "{} ya está en tu cuenta, con la memoria de «{other}»: este equipo se une con su propia llave",
            wrangler::NAME
        )),
    )?;
    if head.worker_version.is_some_and(|v| v > WORKER_VERSION) {
        return fail(
            screen,
            "Worker",
            "la nube de tu cuenta es de una versión más nueva de clio-memory: actualízalo aquí (`clio-memory update`) y vuelve a correrlo",
        );
    }
    let current = head.worker_version.is_some_and(|v| v >= WORKER_VERSION) && head.url.is_some();
    if !current && hive && !wrangler::has_hive() {
        return fail(
            screen,
            "Worker",
            format!(
                "la colmena de tu cuenta es de una versión anterior y este clio-memory no la trae para actualizarla: elige «{JOIN}» (el código sale de `clio-memory cloud link` en un equipo de la colmena)"
            ),
        );
    }
    screen.note("Preparando la llave de este equipo en tu cuenta de Cloudflare…");
    if let Err(e) = wrangler::apply_schema(w, id) {
        return fail(screen, "base", e);
    }
    let token = match cloud::new_token() {
        Ok(t) => t,
        Err(e) => return fail(screen, "llave", e),
    };
    let hash = wrangler::key_hash(&token);
    let writer = head.writer.clone().unwrap_or_default();
    let host = cloud::device_name(&hostname());
    let names = cloud::device_names(&host).filter(|n| *n != writer);
    let device = match wrangler::add_key(w, id, &hash, names) {
        Ok(name) => name,
        Err(e) => return fail(screen, "llave", e),
    };
    let joined = with_key(screen, env, w, id, head, hive, &token, device);
    // A join that did not end with this key in `cloud.json` takes its row out again: a run again
    // gets a new key under the same name, not `-2` for a try that failed. Best effort.
    let kept = matches!(cloud::load(&env.data), Ok(Answer::Yes(c)) if c.token == token);
    if joined.is_err() && !kept && wrangler::remove_key(w, id, &hash).is_err() {
        screen.note(&format!(
            "La llave de este intento quedó en la tabla device_keys de tu base (no sirve sin este equipo); se puede borrar a mano: DELETE FROM device_keys WHERE hash = '{hash}'"
        ));
    }
    joined
}

/// `join_by_account` once the key is in `device_keys`: the Worker brought up to date when it must
/// be, the key tried until the cloud takes it, then the restore or the hive.
#[allow(clippy::too_many_arguments)]
fn with_key(
    screen: &mut dyn Screen,
    env: &Env,
    w: &Wrangler,
    id: &str,
    head: &wrangler::D1Head,
    hive: bool,
    token: &str,
    device: String,
) -> Result<Config, String> {
    let current = head.worker_version.is_some_and(|v| v >= WORKER_VERSION) && head.url.is_some();
    step(
        screen,
        "llave",
        Ok(format!(
            "este equipo entra con su propia llave, como «{}»",
            crate::output::from_cloud(&device)
        )),
    )?;
    let url = match (&head.url, current) {
        (Some(url), true) => url.clone(),
        _ => {
            let how = wrangler::Deploy {
                token: None,
                url: head.url.as_deref(),
            };
            let deployed = if hive {
                wrangler::deploy_hive(w, id, how)
            } else {
                wrangler::deploy(w, id, how)
            };
            match deployed {
                Ok(printed) => {
                    step(
                        screen,
                        "Worker",
                        Ok(format!("actualizado en {printed} (su clave no se tocó)")),
                    )?;
                    head.url.clone().unwrap_or(printed)
                }
                Err(e) => return fail(screen, "Worker", e),
            }
        }
    };
    // a Worker just deployed, or a key just written, may take a moment to be seen
    let probe = Config {
        url: url.clone(),
        token: token.to_owned(),
        device: device.clone(),
        account: None,
        hive,
    };
    let curl = curl_of(env);
    let mut tries = 0;
    while let Err(e) = ask_state(&curl, &probe, KEY_MAX_TIME) {
        if tries == 0 {
            screen.note("Esperando a que la nube acepte la llave de este equipo…");
        }
        tries += 1;
        if tries >= KEY_TRIES {
            return fail(
                screen,
                "llave",
                format!(
                    "{e}: la nube de tu cuenta no acepta todavía la llave de este equipo; vuelve a correr `clio-memory setup cloud` en un momento"
                ),
            );
        }
        std::thread::sleep(KEY_WAIT);
    }
    if hive {
        secrets(screen, &env.data)?;
        join_as(screen, env, &url, token, Some(device), true)
    } else {
        restore_as(
            screen,
            env,
            || Ok(format!("{url}#{token}")),
            false,
            Some(device),
        )
    }
}

/// How many times, how long each (seconds) and how far apart a key just written is tried before
/// giving up: about a minute in all, with a note before the first wait.
const KEY_TRIES: u32 = 10;
const KEY_MAX_TIME: u32 = 5;
const KEY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// A Worker that answered: whose memory it keeps, then `cloud.json` and the first upload.
fn finish(
    screen: &mut dyn Screen,
    data: &Path,
    curl: &Path,
    cfg: Config,
    state: &Value,
) -> Result<Config, String> {
    if state["protocol"].as_u64() != Some(u64::from(PROTOCOL)) {
        return fail(
            screen,
            "nube",
            format!(
                "la nube habla otro protocolo ({}): actualiza clio-memory",
                state["protocol"]
            ),
        );
    }
    if let Some(other) = state["writer"].as_str().filter(|w| *w != cfg.device) {
        return others(screen, other);
    }
    // Saved before the claim: a run cut between them finds its config (and, after `--remove`, its
    // cloud with nobody writing and nothing in it, and goes on).
    let had = matches!(cloud::load(data), Ok(Answer::Yes(_)));
    if let Err(e) = cloud::save(data, &cfg) {
        return fail(screen, "nube", e);
    }
    // a connected device is its cloud's writer: a later setup knows its database by that
    if state["writer"].as_str().is_none() {
        match cloud::restore::claim(&cfg, &*curl_call(curl.to_path_buf(), 30)) {
            Ok(None) => {}
            // another device claimed it since the state was read: it is that device's live copy,
            // never one to delete, and this run leaves no config pointing at it
            Ok(Some(other)) => {
                if !had {
                    remove(data)?;
                }
                let other = crate::output::from_cloud(&other);
                return fail(
                    screen,
                    "nube",
                    format!(
                        "otro equipo («{other}») tomó esta nube mientras se conectaba este: no se tocó; {}",
                        join_hint(&other)
                    ),
                );
            }
            Err(e) => {
                return fail(
                    screen,
                    "nube",
                    format!(
                        "{e}: este equipo no quedó como el que escribe en la nube; vuelve a correr `clio-memory setup cloud`"
                    ),
                );
            }
        }
    }
    // the cloud just answered as this device's: a stop a pass noted before is over
    if let Err(e) = cloud::note_verified(data, version_of(state)) {
        return fail(screen, "nube", e);
    }
    step(
        screen,
        "nube",
        Ok(format!("conectada: {} como «{}»", cfg.url, cfg.device)),
    )?;
    first_upload(screen, data, curl, &cfg)?;
    Ok(cfg)
}

/// A hive that answered: `cloud.json` says so, and this machine's own memory goes up into it
/// (`cloud::join`). The file is set aside only once all of it is there.
fn finish_hive(
    screen: &mut dyn Screen,
    env: &Env,
    curl: &Path,
    cfg: Config,
    state: &Value,
) -> Result<Config, String> {
    const WHAT: &str = "memoria propia";
    let data = &env.data;
    if state["protocol"].as_u64() != Some(u64::from(HIVE_PROTOCOL)) {
        return fail(
            screen,
            "nube",
            format!(
                "{} no es una colmena (protocolo {}): `CLIO_HIVE=1 clio-memory setup cloud` la despliega",
                cfg.url, state["protocol"]
            ),
        );
    }
    // A daemon started before would go on answering from this machine's file (it read no hive
    // when it started) and holds it open while it is set aside: it stops, and the next agent
    // call starts it again, in the hive.
    if let Err(e) = crate::stop_daemon(data) {
        return fail(screen, "memoria", format!("{e}: no se tocó nada"));
    }
    if let Err(e) = cloud::save(data, &cfg) {
        return fail(screen, "nube", e);
    }
    step(
        screen,
        "nube",
        Ok(format!("en la colmena: {} como «{}»", cfg.url, cfg.device)),
    )?;
    screen.note("Subiendo la memoria de este equipo a la colmena…");
    let model = clio_memory::agent::EmbedModel::of_home(&env.home);
    let embedder = model
        .get()
        .ok()
        .flatten()
        .filter(|e| e.model_id() == clio_memory::GRANITE_Q8_ID);
    let remote = Remote::joining(cfg.clone(), curl.to_path_buf());
    let vectors = |n: usize| match n {
        0 => String::new(),
        n => format!(" y {n} vectores"),
    };
    match join::bring(&remote, data, embedder.as_deref()) {
        Ok((Brought::Nothing, _)) => step(
            screen,
            WHAT,
            Ok("no había: lo que guardes va a la colmena".into()),
        )?,
        Ok((Brought::Restored(n), v)) => step(
            screen,
            WHAT,
            Ok(format!(
                "subieron {n} operaciones con su historia{}; el archivo quedó como {SET_ASIDE}",
                vectors(v)
            )),
        )?,
        Ok((Brought::Saved { saved, left }, v)) => {
            let secrets = left.iter().filter(|w| w.contains("secreto")).count();
            if secrets < left.len() {
                let first = left.iter().find(|w| !w.contains("secreto"));
                return fail(
                    screen,
                    WHAT,
                    format!(
                        "subieron {saved}, y {} no ({}): el archivo sigue en su lugar; vuelve a correrlo (lo ya subido no se repite)",
                        left.len() - secrets,
                        first.map_or("", String::as_str)
                    ),
                );
            }
            let kept = match secrets {
                0 => String::new(),
                n => format!(", {n} con algo que parece un secreto se quedaron fuera"),
            };
            step(
                screen,
                WHAT,
                Ok(format!(
                    "subieron {saved} memorias{}{kept}; el archivo quedó como {SET_ASIDE}",
                    vectors(v)
                )),
            )?
        }
        Err(e) => {
            return fail(
                screen,
                WHAT,
                format!("{e}: el archivo de este equipo sigue en su lugar"),
            );
        }
    };
    Ok(cfg)
}

/// The cloud keeps another device's memory: this one joins it through the menu.
fn others(screen: &mut dyn Screen, other: &str) -> Result<Config, String> {
    let other = crate::output::from_cloud(other);
    fail(
        screen,
        "nube",
        format!(
            "esta nube ya guarda la memoria de «{other}»: {}",
            join_hint(&other)
        ),
    )
}

/// The way out of a cloud this device cannot use: deleting it in the account (it is never run
/// from here), then a new `setup cloud`.
fn start_over() -> String {
    format!(
        "Si esa nube ya no te sirve, bórrala con `wrangler delete --name {name}` y `wrangler d1 delete {name}` (se pierde lo que guarda) y vuelve a correr `clio-memory setup cloud`",
        name = wrangler::NAME
    )
}

/// Step 7: everything goes up, and the cloud's last operation is compared with this one's.
fn first_upload(
    screen: &mut dyn Screen,
    data: &Path,
    curl: &Path,
    cfg: &Config,
) -> Result<(), String> {
    const WHAT: &str = "primera subida";
    if !data.join(DB_FILE).exists() {
        step(
            screen,
            WHAT,
            Ok("la memoria está vacía: lo que guardes sube solo".into()),
        )?;
        return Ok(());
    }
    screen.note("Subiendo la memoria a la nube…");
    let ops = match cloud::sync(data, &*curl_call(curl.to_path_buf(), 60)) {
        Pass::Uploaded { ops } => ops,
        Pass::Nothing => 0,
        Pass::Busy => {
            step(screen, WHAT, Ok("otra pasada ya está subiendo".into()))?;
            return Ok(());
        }
        other => return fail(screen, WHAT, said(&other).err().unwrap_or_default()),
    };
    let here = local_last(data);
    let there = ask_state(curl, cfg, 30).map(|s| s["last_op"].as_i64());
    match there {
        Ok(Some(there)) if there == here => step(
            screen,
            WHAT,
            Ok(format!(
                "{ops} operaciones; la nube llega a la operación {there}, como este equipo (se compara la última operación, no cada memoria)"
            )),
        )
        .map(drop),
        Ok(there) => fail(
            screen,
            WHAT,
            format!(
                "la nube llega a la operación {} y este equipo a la {here}: `clio-memory cloud sync` lo vuelve a intentar",
                there.unwrap_or_default()
            ),
        ),
        Err(e) => fail(screen, WHAT, e),
    }
}

/// Step 2: a session in Cloudflare, opened in the browser when there is none.
fn session(screen: &mut dyn Screen, w: &Wrangler) -> Result<(), String> {
    let api_token = std::env::var_os("CLOUDFLARE_API_TOKEN").is_some_and(|v| !v.is_empty());
    if wrangler::logged_in(w) {
        let how = if api_token {
            "con CLOUDFLARE_API_TOKEN"
        } else {
            "abierta"
        };
        return step(screen, "sesión", Ok(how.into())).map(drop);
    }
    if api_token {
        return fail(
            screen,
            "sesión",
            "CLOUDFLARE_API_TOKEN no abre sesión en Cloudflare: revisa ese token",
        );
    }
    screen.note("Wrangler abre el navegador para entrar a tu cuenta de Cloudflare (en una máquina sin navegador, pon CLOUDFLARE_API_TOKEN).");
    if let Err(e) = wrangler::login(w, &mut |url| screen.open_url(url)) {
        return fail(screen, "sesión", e);
    }
    if !wrangler::logged_in(w) {
        return fail(screen, "sesión", "wrangler login terminó sin sesión");
    }
    step(screen, "sesión", Ok("abierta".into())).map(drop)
}

/// Step 2b: the account the cloud goes in, when the session sees several (Wrangler cannot choose
/// one without a terminal). `CLOUDFLARE_ACCOUNT_ID` already set chooses it; a list that cannot be
/// read leaves it to Wrangler, which then says why.
fn account(screen: &mut dyn Screen, w: &Wrangler) -> Result<Option<String>, String> {
    if std::env::var_os("CLOUDFLARE_ACCOUNT_ID").is_some_and(|v| !v.is_empty()) {
        return Ok(None);
    }
    let mut accounts = wrangler::accounts(w).unwrap_or_default();
    if accounts.len() < 2 {
        // whoami may list fewer accounts than D1 sees (one, while `d1 list` asked to choose
        // between two, on a Mac with Wrangler 4.83): D1's own refusal names them.
        accounts = wrangler::accounts_from_refusal(w);
    }
    if accounts.len() < 2 {
        return Ok(None);
    }
    let names: Vec<String> = accounts
        .iter()
        .map(|(name, _)| crate::output::from_cloud(name))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let chosen = screen
        .choose(ACCOUNT, &names, 0)
        .and_then(|n| accounts.get(n));
    match chosen {
        Some((name, id)) => {
            step(screen, "cuenta", Ok(crate::output::from_cloud(name)))?;
            Ok(Some(id.clone()))
        }
        None => fail(
            screen,
            "cuenta",
            format!(
                "no se eligió una de las {} cuentas: no se creó nada. Vuelve a correr `clio-memory setup cloud` y elige una, o pon CLOUDFLARE_ACCOUNT_ID",
                accounts.len()
            ),
        ),
    }
}

/// Before anything goes up: the memories that look like they carry a secret, and a no by default.
fn secrets(screen: &mut dyn Screen, data: &Path) -> Result<(), String> {
    let (found, in_log) = match cloud::tainted(data) {
        Ok(found) => found,
        Err(e) => return fail(screen, "memoria", e),
    };
    if found.is_empty() {
        return Ok(());
    }
    let head = match found.len() {
        1 => "1 memoria lleva algo que hoy parece una clave o un token".to_owned(),
        n => format!("{n} memorias llevan algo que hoy parece una clave o un token"),
    };
    let mut note = format!(
        "{head} (ahora o en una versión anterior), y en la nube quedaría legible:\n{}",
        listed(&found)
    );
    if !in_log.is_empty() {
        let named: Vec<(i64, String)> = found
            .iter()
            .filter(|(m, _)| in_log.contains(m))
            .cloned()
            .collect();
        let who = match named.len() {
            1 => "1 lo lleva".to_owned(),
            n => format!("{n} lo llevan"),
        };
        note.push_str(&format!(
            "\n{who} en el motivo de una operación, que una purga no vacía: ese texto subiría igual:\n{}",
            listed(&named)
        ));
    }
    screen.note(&note);
    match screen.confirm(UPLOAD_ANYWAY, false) {
        Some(true) => Ok(()),
        _ => fail(
            screen,
            "nube",
            "no se subió nada: purga esas memorias (clio-memory purge ID) y vuelve a correr `clio-memory setup cloud`",
        ),
    }
}

/// Memories by id and name, one a line, at most ten.
fn listed(found: &[(i64, String)]) -> String {
    let mut lines: Vec<String> = found
        .iter()
        .take(10)
        .map(|(id, title)| format!("  m{id} {}", crate::output::clean(title)))
        .collect();
    if found.len() > 10 {
        lines.push(format!("  y {} más", found.len() - 10));
    }
    lines.join("\n")
}

/// `setup cloud --restore`: the cloud's memory into this device, with the link code `code` gives.
/// A memory already here is set aside whole (never deleted), once the person says so and the
/// cloud's is in hand. What looks like a secret comes back purged, or nothing does; then the
/// question of who writes. Needs no Wrangler.
pub fn restore(
    screen: &mut dyn Screen,
    env: &Env,
    code: impl FnOnce() -> Result<String, String>,
    allow_http: bool,
) -> Result<Config, String> {
    restore_as(screen, env, code, allow_http, None)
}

/// `restore`, as `device` when this device already has its name (the key it just got).
fn restore_as(
    screen: &mut dyn Screen,
    env: &Env,
    code: impl FnOnce() -> Result<String, String>,
    allow_http: bool,
    device: Option<String>,
) -> Result<Config, String> {
    use clio_memory::cloud::restore as r;
    let data = &env.data;
    // a write-ahead log without its file goes aside too: a new memory.db beside it can break
    let own = r::check_empty(data).is_err()
        || ["-wal", "-shm"]
            .iter()
            .any(|end| data.join(format!("{DB_FILE}{end}")).exists());
    let (url, token) = match code().and_then(|c| cloud::parse_link(&c, allow_http)) {
        Ok(pair) => pair,
        Err(e) => return fail(screen, "nube", e),
    };
    let mut cfg = Config {
        url,
        token,
        device: String::new(),
        account: None,
        hive: false,
    };
    let call = curl_call(curl_of(env), 60);
    let fetched = match r::fetch(&cfg, &*call) {
        Ok(f) => f,
        // a refused record may quote what the cloud sent
        Err(e) => {
            let e = crate::output::clean(&e);
            return fail(screen, "nube", format!("{e}: no se escribió nada"));
        }
    };
    let Some(writer) = fetched.writer.clone() else {
        return fail(
            screen,
            "nube",
            "la nube está vacía: no hay nada que restaurar (`clio-memory setup cloud --url URL --token-stdin` conecta este equipo)",
        );
    };
    // the cloud's own word: shown, never trusted to be printable or short
    let shown = crate::output::from_cloud(&writer);
    step(
        screen,
        "nube",
        Ok(format!(
            "la memoria de «{shown}», hasta la operación {}",
            fetched.last_op
        )),
    )?;
    if own {
        screen.note(&format!(
            "Este equipo ya tiene memoria propia. Se aparta en {} (no se borra) y en su lugar queda la de «{shown}»; lo de aquí no se junta con la nube.",
            data.join(ASIDE).display()
        ));
        if screen.confirm(SET_ASIDE_OWN, true) != Some(true) {
            return fail(screen, "memoria", "cancelado: no se tocó nada");
        }
    }
    cfg.device = match device {
        Some(name) => name,
        None => device_beside(screen, &writer, cloud::device_name(&hostname()))?,
    };
    let left_out = fetched.tainted.len();
    let in_log: Vec<(i64, String)> = fetched
        .tainted
        .iter()
        .filter(|(m, _)| fetched.in_log.contains(m))
        .cloned()
        .collect();
    if left_out > 0 {
        let (head, question) = match left_out {
            1 => (
                "1 memoria parece llevar un secreto".to_owned(),
                "¿restaurar sin ella?",
            ),
            n => (
                format!("{n} memorias parecen llevar un secreto"),
                "¿restaurar sin ellas?",
            ),
        };
        let mut note = format!("{head}:\n{}", listed(&fetched.tainted));
        if !in_log.is_empty() {
            note.push_str(&format!(
                "\n{}:\n{}",
                stays_in_the_cloud(in_log.len()),
                listed(&in_log)
            ));
        }
        screen.note(&note);
        if screen.confirm(&format!("{head}: {question}"), false) != Some(true) {
            return fail(
                screen,
                "nube",
                format!("cancelado: {head}, y no se escribió nada"),
            );
        }
    }
    // the daemon may hold the file open: it stops, and the next agent call starts it again
    if let Err(e) = crate::stop_daemon(data) {
        return fail(screen, "memoria", format!("{e}: no se tocó nada"));
    }
    if own {
        match set_aside(data) {
            Ok(dir) => step(
                screen,
                "memoria",
                Ok(format!("la de este equipo quedó en {}", dir.display())),
            )?,
            Err(e) => return fail(screen, "memoria", e),
        };
    }
    let uploaded = fetched.last_op;
    let restored = r::without(fetched, clio_memory::Clock::now(&clio_memory::SystemClock))
        .and_then(|lines| r::restore(data, &lines, Arc::new(clio_memory::SystemClock)));
    let s = match restored {
        Ok(s) => s,
        Err(e) => return fail(screen, "restaurar", e),
    };
    step(
        screen,
        "restaurar",
        Ok(format!(
            "{} operaciones · {} decisiones · {} lugares",
            s.operations, s.decisions, s.scopes
        )),
    )?;
    let again = start_again();
    // what came after the cloud's last operation (the purges) is what the next pass uploads
    // a cloud.json of another cloud goes first, or saving this one would start this state over
    if let Err(e) = cloud::remove(data)
        .and_then(|_| r::note_restored(data, uploaded))
        .and_then(|()| cloud::save(data, &cfg))
    {
        return fail(
            screen,
            "nube",
            format!("{e}: la memoria quedó aquí, pero sin conectar a la nube; {again}"),
        );
    }
    let question = format!("{TAKE_OVER} «{shown}» dejará de subir.");
    if screen.confirm(&question, false) != Some(true) {
        let quiet = format!("este equipo no sube nada mientras «{shown}» sea el que escribe");
        let why = match left_out {
            0 => format!("sigue escribiendo «{shown}»: {quiet}"),
            1 => format!(
                "sigue escribiendo «{shown}»; 1 memoria quedó fuera aquí; en la nube sigue como estaba ({quiet})"
            ),
            n => format!(
                "sigue escribiendo «{shown}»; {n} memorias quedaron fuera aquí; en la nube siguen como estaban ({quiet})"
            ),
        };
        step(screen, "escritor", Ok(why))?;
        return Ok(cfg);
    }
    // the old device may have written since the export: taking over now would leave this one
    // behind the cloud for good
    let same = ask_state(&curl_of(env), &cfg, 30).map(|now| {
        now["last_op"].as_i64() == Some(uploaded) && now["writer"].as_str() == Some(&writer)
    });
    match same {
        Ok(true) => {}
        Ok(false) => {
            return fail(
                screen,
                "escritor",
                format!(
                    "«{shown}» escribió mientras restaurabas: este equipo no tomó el relevo; {again}"
                ),
            );
        }
        Err(e) => {
            return fail(
                screen,
                "escritor",
                format!("{e}: este equipo no tomó el relevo; escribe todavía «{shown}»; {again}"),
            );
        }
    }
    if let Err(e) = r::take_over(&cfg, &*call) {
        return fail(
            screen,
            "escritor",
            format!("{e}: la memoria quedó aquí, pero escribe todavía «{shown}»; {again}"),
        );
    }
    // this device writes now: a pass that saw the old writer before does not stop the next ones
    if let Err(e) = cloud::note_verified(data, None) {
        return fail(
            screen,
            "escritor",
            format!(
                "{e}: ahora escribe «{}», pero las subidas pueden seguir paradas; `clio-memory setup cloud` lo arregla",
                cfg.device
            ),
        );
    }
    // the purges go up now, so the cloud does not keep those texts until the next write
    // a pass that is ending (the daemon's) lets the lock go in a moment: waited for, up to 2 s
    let mut pass = cloud::sync(data, &*call);
    for _ in 0..20 {
        if pass != Pass::Busy {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        pass = cloud::sync(data, &*call);
    }
    let mut line = format!("ahora escribe «{}»", cfg.device);
    match said(&pass) {
        Ok(said) => line.push_str(&format!(" ({said})")),
        Err(e) => line.push_str(&format!(" ({e}; la próxima pasada lo sube)")),
    }
    let purged_up = left_out - in_log.len();
    if purged_up > 0 && matches!(pass, Pass::Uploaded { .. }) {
        line.push_str(&format!("; {purged_up} purgadas también en la nube"));
    }
    if !in_log.is_empty() {
        line.push_str(&format!("; {}", stays_in_the_cloud(in_log.len())));
    }
    step(screen, "escritor", Ok(line))?;
    Ok(cfg)
}

/// The way back to the cloud's memory for a device that lost its turn: the restore again, which
/// sets this one's aside.
pub(crate) fn start_again() -> String {
    "vuelve a correr `clio-memory setup cloud --restore` con el código que da `clio-memory cloud link` en el otro equipo (la memoria de este se aparta, no se borra)".to_owned()
}

/// Where `restore` sets aside the memory a device already had.
pub(crate) const ASIDE: &str = "antes-de-unir";

/// `memory.db` and its `-wal` and `-shm` into `ASIDE/<now>/`, so no earlier one is overwritten.
fn set_aside(data: &Path) -> Result<PathBuf, String> {
    let now = clio_memory::Clock::now(&clio_memory::SystemClock);
    let aside = data.join(ASIDE);
    let dir = aside.join(now.to_string());
    let private = clio_memory::agent::memory::private_dir;
    private(&dir)?;
    // the ones set aside by a version that made them readable by others (0755) are closed too
    private(&aside)?;
    for old in std::fs::read_dir(&aside).into_iter().flatten().flatten() {
        if old.path().is_dir() {
            private(&old.path())?;
        }
    }
    let mut moved = Vec::new();
    for end in ["", "-wal", "-shm"] {
        let name = format!("{DB_FILE}{end}");
        let from = data.join(&name);
        if !from.exists() {
            continue;
        }
        if let Err(e) = std::fs::rename(&from, dir.join(&name)) {
            // a file split from its write-ahead log loses what is only in the log: all go back
            for name in moved {
                let _ = std::fs::rename(dir.join(&name), data.join(&name));
            }
            return Err(format!("{}: {e}; no se tocó nada", from.display()));
        }
        moved.push(name);
    }
    Ok(dir)
}

/// What a purge cannot take from the cloud: the reason an operation was written with.
fn stays_in_the_cloud(n: usize) -> String {
    let who = match n {
        1 => "1 memoria llevaba el secreto".to_owned(),
        n => format!("{n} memorias llevaban el secreto"),
    };
    format!(
        "{who} en el motivo de una operación: ese texto sigue en el registro de la nube y solo se borra a mano en Cloudflare (D1)"
    )
}

/// A name for this device other than `writer`'s, without asking: `name`, else `<name>-2`
/// (shortened so the cleaning cannot cut the `-2` off). Two devices with one name could not be
/// told apart in the cloud; a name that still cannot differ is refused.
pub(crate) fn device_beside(
    screen: &mut dyn Screen,
    writer: &str,
    name: String,
) -> Result<String, String> {
    if name != writer {
        return Ok(name);
    }
    let next = cloud::numbered_name(&name, 2);
    if next == writer {
        let shown = crate::output::from_cloud(writer);
        return fail(
            screen,
            "nube",
            format!(
                "«{shown}» es el equipo que ya escribe en esta nube y este equipo necesita otro nombre: no se escribió nada"
            ),
        );
    }
    Ok(next)
}

/// What a pass came to, in a line: `Err` when it did not reach the cloud.
fn said(pass: &Pass) -> Result<String, String> {
    match pass {
        Pass::Off => Ok("la nube no está conectada (clio-memory setup cloud)".into()),
        Pass::Nothing => Ok("nada nuevo que subir".into()),
        Pass::Uploaded { ops } => Ok(format!("subidas {ops} operaciones")),
        Pass::Busy => Ok("otra pasada está subiendo ahora".into()),
        Pass::Offline(why) => Err(format!("sin conexión: {}", crate::output::from_cloud(why))),
        Pass::Displaced { writer } => Err(crate::write::displaced(writer)),
        Pass::Refused(why) => Err(format!(
            "la nube no aceptó el cambio: {}",
            crate::output::from_cloud(why)
        )),
    }
}

/// The config of a connected cloud.
fn configured(data: &Path) -> Result<Config, String> {
    match cloud::load(data)? {
        Answer::Yes(cfg) => Ok(cfg),
        _ => Err("la nube no está conectada (clio-memory setup cloud)".into()),
    }
}

/// `setup cloud --check`: whether the Worker answers, and its version.
pub fn check(env: &Env) -> Result<Vec<String>, String> {
    let cfg = configured(&env.data)?;
    let state = ask_state(&curl_of(env), &cfg, 30)?;
    if cfg.hive {
        return Ok(vec![format!(
            "colmena: {} responde · protocolo {} · última operación {}",
            cfg.url,
            state["protocol"],
            crate::output::from_cloud(&state["seq"].to_string())
        )]);
    }
    let version = version_of(&state).unwrap_or_default();
    let older = if version < WORKER_VERSION {
        format!(" (este binario trae la v{WORKER_VERSION}: `clio-memory setup cloud` la despliega)")
    } else {
        String::new()
    };
    Ok(vec![format!(
        "nube: {} responde · Worker v{version}{older} · escribe {} · última operación {}",
        cfg.url,
        state["writer"]
            .as_str()
            .map_or("nadie todavía".into(), |w| format!(
                "«{}»",
                crate::output::from_cloud(w)
            )),
        crate::output::from_cloud(&state["last_op"].to_string())
    )])
}

/// `setup cloud --remove`: this device stops uploading. What is in the account stays: the orders
/// that delete it are shown, never run.
pub fn remove(data: &Path) -> Result<Vec<String>, String> {
    // a pass that runs would write its state back after this
    let _lock = if cloud::config_path(data).exists() {
        Some(cloud::lock(data)?)
    } else {
        None
    };
    let was = cloud::remove(data)?;
    match std::fs::remove_file(cloud::state_path(data)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("{}: {e}", cloud::state_path(data).display()));
        }
        _ => {}
    }
    Ok(vec![
        if was {
            "este equipo ya no sube a la nube".into()
        } else {
            "la nube no estaba conectada".into()
        },
        "El Worker y la base siguen en tu cuenta de Cloudflare. Para borrarlos (desde aquí no se corre nada):".into(),
        format!("  wrangler delete --name {}", wrangler::NAME),
        format!("  wrangler d1 delete {}", wrangler::NAME),
        "Si no los borras, `clio-memory setup cloud` vuelve a usarlos.".into(),
        "Si este equipo entró con su propia llave, esa llave sigue valiendo en la nube (está en la tabla device_keys de la base).".into(),
    ])
}

/// `cloud link`: the code for another device, only to the person's terminal (or with `force`).
pub fn link(data: &Path, terminal: bool, force: bool) -> Result<Vec<String>, String> {
    let cfg = configured(data)?;
    if !terminal && !force {
        return Err(
            "el código de enlace solo se muestra en una terminal (--force lo imprime igual)".into(),
        );
    }
    Ok(vec![
        "Quien tenga este código puede leer y escribir tu memoria en la nube: llévalo tú, no lo pegues en un chat.".into(),
        cloud::link(&cfg),
    ])
}

/// `cloud status`: connected or not, where, as what, and how the passes went (never the token).
pub fn status(data: &Path) -> Result<Vec<String>, String> {
    let cfg = match cloud::load(data)? {
        Answer::Yes(cfg) => cfg,
        Answer::No => {
            return Ok(vec![
                "nube: no conectada (se respondió que no; `clio-memory setup cloud` la conecta)"
                    .into(),
            ]);
        }
        Answer::Unasked => {
            return Ok(vec![
                "nube: no conectada (`clio-memory setup cloud` la conecta)".into(),
            ]);
        }
    };
    if cfg.hive {
        let now = clio_memory::Clock::now(&clio_memory::SystemClock);
        let waiting = clio_memory::cloud::pending::list(data).len();
        return Ok(vec![
            "nube: la memoria está en la colmena (cada llamada va a ella)".into(),
            format!("url: {}", cfg.url),
            format!("equipo: {}", cfg.device),
            match clio_memory::cloud::offline::since(data) {
                Some(at) => format!("sin conexión desde hace {}", ago(now - at)),
                None => "conexión: sí".into(),
            },
            format!(
                "copia local: hasta la operación {}",
                clio_memory::cloud::copy::seq(data)
            ),
            match waiting {
                1 => "pendiente: 1 escritura (`clio-memory cloud pending`)".to_owned(),
                n => format!("pendiente: {n} escrituras"),
            },
        ]);
    }
    let st = cloud::state(data);
    let now = clio_memory::Clock::now(&clio_memory::SystemClock);
    let mut lines = vec![
        "nube: conectada".to_owned(),
        format!("url: {}", cfg.url),
        format!("equipo: {}", cfg.device),
        format!(
            "última subida: {}",
            st.last_ok.map_or("nunca".into(), |at| ago(now - at))
        ),
        match cloud::pending(data) {
            1 => "pendiente: 1 operación".to_owned(),
            n => format!("pendiente: {n} operaciones"),
        },
        format!(
            "último error: {}",
            st.last_error
                .as_deref()
                .map_or("ninguno".into(), crate::output::from_cloud)
        ),
    ];
    if let Some(writer) = &st.displaced_by {
        lines.push(format!(
            "escribe otro equipo: «{}» (clio-memory doctor lo explica)",
            crate::output::from_cloud(writer)
        ));
    }
    Ok(lines)
}

/// `hace 12 s`, `hace 5 min`, `hace 3 h`, `hace 2 días`.
/// `cloud pending`: what was written without a connection, or with `drop`, that one discarded.
pub fn pending(data: &Path, drop: Option<&str>) -> Result<Vec<String>, String> {
    use clio_memory::cloud::pending;
    if let Some(id) = drop {
        pending::drop_one(data, id)?;
        return Ok(vec![format!("{id} descartada: no sube nunca")]);
    }
    Ok(vec![pending::shown(data).unwrap_or_else(|| {
        "no hay escrituras pendientes".to_owned()
    })])
}

pub(crate) fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => format!("hace {s} s"),
        s if s < 3600 => format!("hace {} min", s / 60),
        s if s < 86_400 => format!("hace {} h", s / 3600),
        s => format!("hace {} días", s / 86_400),
    }
}

/// `cloud sync`: one pass now, of at most 30 s.
pub fn sync(data: &Path) -> Result<Vec<String>, String> {
    said(&cloud::sync_default(data, 30)).map(|line| vec![line])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_says_the_largest_unit() {
        assert_eq!(ago(5), "hace 5 s");
        assert_eq!(ago(125), "hace 2 min");
        assert_eq!(ago(7200), "hace 2 h");
        assert_eq!(ago(3 * 86_400), "hace 3 días");
        assert_eq!(ago(-4), "hace 0 s");
    }
}
