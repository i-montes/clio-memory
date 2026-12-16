//! OS-specific code, isolated per decision 0002. Linux and macOS share one Unix module; Windows
//! has its own (docs/superpowers/specs/2026-12-16-windows-design.md).

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

mod program;
pub use program::*;

#[cfg(not(any(unix, windows)))]
compile_error!(
    "clio-memory has no platform module for this OS; see docs/superpowers/specs/2026-12-16-windows-design.md"
);

use std::path::PathBuf;

/// The person's folder: `HOME`, and on Windows `USERPROFILE` when `HOME` is not set. `None` when
/// neither is an absolute path (never a folder relative to wherever the program started).
pub fn home() -> Option<PathBuf> {
    let var = |k| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    var("HOME").or_else(|| {
        if cfg!(windows) {
            var("USERPROFILE")
        } else {
            None
        }
    })
}

/// 32 bytes from the system's random source.
pub fn random_bytes() -> std::io::Result<[u8; 32]> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(bytes)
}
