//! One call to the cloud's Worker: `curl -q --config -` (never the person's `~/.curlrc`), with
//! the token on curl's standard input and never in its arguments.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{Config, HIVE_PROTOCOL, PROTOCOL};
use crate::temis::{esc, run_curl};

/// (method, path, body) → (status, body), or a short reason when there was no answer.
pub type Call =
    dyn Fn(&Config, &str, &str, Option<&str>) -> Result<(u16, String), String> + Send + Sync;

/// The text `curl --config -` reads from its standard input.
fn curl_config(
    cfg: &Config,
    method: &str,
    path: &str,
    body: Option<&str>,
    max_time: u32,
) -> String {
    let mut lines = vec![
        format!(
            r#"url = "{}{}""#,
            esc(cfg.url.trim_end_matches('/')),
            esc(path)
        ),
        format!(r#"request = "{}""#, esc(method)),
        format!("max-time = {max_time}"),
        format!("max-filesize = {}", crate::temis::MAX_BODY),
        "silent".into(),
        "show-error".into(),
        // `[]` and `{}` in the URL are not curl's ranges.
        "globoff".into(),
        format!(r#"header = "Authorization: Bearer {}""#, esc(&cfg.token)),
    ];
    // The state says its protocol and every caller checks it: a Worker of another protocol still
    // answers it, so setup can tell it is there and deploy over it.
    if (method, path) != ("GET", "/v1/state") {
        let protocol = if cfg.hive { HIVE_PROTOCOL } else { PROTOCOL };
        lines.push(format!(r#"header = "X-Clio-Protocol: {protocol}""#));
    }
    if let Some(b) = body {
        lines.push(r#"header = "Content-Type: application/json""#.into());
        lines.push(format!(r#"data-binary = "{}""#, esc(b)));
    }
    lines.push(r#"write-out = "\n%{http_code}""#.into());
    lines.join("\n") + "\n"
}

/// The real `Call`, with `max_time` seconds for each.
pub fn curl_call(curl: PathBuf, max_time: u32) -> Box<Call> {
    Box::new(move |cfg, method, path, body| {
        run_curl(
            &curl,
            &curl_config(cfg, method, path, body, max_time),
            &cfg.token,
        )
    })
}

/// Why a pass with a budget stopped: the budget was spent.
pub const SPENT: &str = "tiempo agotado";

/// The real `Call` for a whole pass of at most `budget` seconds: each call gets what is left (at
/// least 1 s), none starts once it is spent, and one cut by it says `SPENT`.
pub fn curl_call_within(curl: PathBuf, budget: u32) -> Box<Call> {
    let deadline = Instant::now() + Duration::from_secs(budget.into());
    Box::new(move |cfg, method, path, body| {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(SPENT.into());
        }
        let max_time = u32::try_from(left.as_secs()).unwrap_or(u32::MAX).max(1);
        run_curl(
            &curl,
            &curl_config(cfg, method, path, body, max_time),
            &cfg.token,
        )
        .map_err(|e| {
            if Instant::now() >= deadline {
                SPENT.into()
            } else {
                e
            }
        })
    })
}
