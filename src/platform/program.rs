//! Finding a program on the `PATH` (`claude`, `codex`, `npx`) the way the system would run it.

use std::path::PathBuf;

/// The file names a program `name` may have. On Windows npm installs `claude`, `codex` and `npx`
/// as `.cmd`; `std::process::Command` runs a `.cmd` or `.bat` through `cmd.exe` itself, quoting
/// the arguments for it, so the path found here is run as is.
#[cfg(windows)]
const SUFFIXES: &[&str] = &[".exe", ".cmd", ".bat"];
#[cfg(not(windows))]
const SUFFIXES: &[&str] = &[""];

/// The first program called `name` in `dirs`, folder by folder (on Windows `name.exe`, then
/// `name.cmd`, then `name.bat` in each).
pub fn program(dirs: impl IntoIterator<Item = PathBuf>, name: &str) -> Option<PathBuf> {
    dirs.into_iter()
        .flat_map(|dir| SUFFIXES.iter().map(move |s| dir.join(format!("{name}{s}"))))
        .find(|p| std::fs::metadata(p).is_ok_and(|m| super::is_executable(&m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_folder_that_has_it_wins() {
        let t = tempfile::tempdir().expect("dir");
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        for d in [&a, &b] {
            std::fs::create_dir(d).expect("dir");
        }
        let dirs = || vec![a.clone(), b.clone()];
        let file = if cfg!(windows) { "npx.cmd" } else { "npx" };
        let put = |dir: &PathBuf| {
            let p = dir.join(file);
            std::fs::write(&p, "").expect("write");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("mode");
            }
            p
        };
        assert_eq!(program(dirs(), "npx"), None);
        let in_b = put(&b);
        assert_eq!(program(dirs(), "npx"), Some(in_b));
        let in_a = put(&a);
        assert_eq!(program(dirs(), "npx"), Some(in_a));
        assert_eq!(program(dirs(), "np"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_run_is_no_program() {
        let t = tempfile::tempdir().expect("dir");
        std::fs::write(t.path().join("npx"), "").expect("write");
        assert_eq!(program([t.path().to_path_buf()], "npx"), None);
    }
}
