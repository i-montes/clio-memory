//! Delivery 3: when the hive does not answer. `<data>/offline` holds the moment until which calls
//! go straight to the local copy (a minute after the hive last failed) and since when it fails;
//! `tend` is the round that brings things back (the daemon's every minute, and the sleep's).

use std::path::{Path, PathBuf};

use super::remote::{OFFLINE, Remote};

const MARK: &str = "offline";
/// After the hive failed, calls go to the copy this long before it is tried again.
pub const PAUSE: i64 = 60;

fn mark_path(data: &Path) -> PathBuf {
    data.join(MARK)
}

/// `(until, since)`: calls go to the copy until `until`; the hive has failed since `since`.
fn read(data: &Path) -> Option<(i64, i64)> {
    let text = std::fs::read_to_string(mark_path(data)).ok()?;
    let mut parts = text.split_whitespace().map(|p| p.parse::<i64>().ok());
    Some((parts.next()??, parts.next()??))
}

/// Calls go straight to the copy at `now`.
pub fn paused(data: &Path, now: i64) -> bool {
    read(data).is_some_and(|(until, _)| now < until)
}

/// Since when the hive has not answered; `None` while it does.
pub fn since(data: &Path) -> Option<i64> {
    read(data).map(|(_, since)| since)
}

/// The hive just failed at `now`.
pub fn mark(data: &Path, now: i64) {
    let since = since(data).unwrap_or(now);
    // a mark that cannot be written only means the next call waits for the hive again
    let _ = std::fs::write(mark_path(data), format!("{} {since}", now + PAUSE));
}

/// The hive answered.
pub fn clear(data: &Path) {
    let _ = std::fs::remove_file(mark_path(data));
}

/// One round with the hive through `remote`: is it there; then the pending writes go up, in
/// order; then the copy catches up. What there is to say (the upload's line), or why the hive is
/// not there.
pub fn tend(data: &Path, remote: &Remote, now: i64) -> Result<Option<String>, String> {
    let state = match remote.get("/v1/state") {
        Ok(s) => s,
        Err(e) => {
            if e == OFFLINE {
                mark(data, now);
            }
            return Err(e);
        }
    };
    clear(data);
    let said = super::pending::upload(data, remote)?;
    // what went up is in the hive now: the copy is behind it
    let hive_seq = if said.is_some() {
        None
    } else {
        state["seq"].as_i64()
    };
    super::copy::refresh(data, remote, hive_seq)?;
    Ok(said)
}

/// `tend` on a machine joined to the hive (the sleep's round); `None` on any other.
pub fn tend_if_hive(data: &Path) -> Option<Result<Option<String>, String>> {
    match super::load(data) {
        Ok(super::Answer::Yes(cfg)) if cfg.hive => Some(tend(
            data,
            &Remote::joining(cfg, PathBuf::from("curl")),
            crate::Clock::now(&crate::SystemClock),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_pauses_a_minute_and_keeps_since_when() {
        let t = tempfile::tempdir().expect("dir");
        assert!(!paused(t.path(), 100));
        mark(t.path(), 100);
        assert!(paused(t.path(), 159));
        assert!(!paused(t.path(), 160));
        mark(t.path(), 200);
        assert_eq!(since(t.path()), Some(100));
        clear(t.path());
        assert_eq!(since(t.path()), None);
    }
}
