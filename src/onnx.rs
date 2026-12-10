//! The ONNX Runtime library both local models run on (Granite and Temis): loaded once per process,
//! with its telemetry off.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::environment::Environment;

/// The ONNX Runtime library, loaded once per process. A missing library is an error here, never a
/// panic later.
static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

fn dylib() -> String {
    format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )
}

/// `ORT_DYLIB_PATH`, else the runtime `setup model` installed in `runtime`, else the system's.
fn runtime_lib(runtime: &Path) -> PathBuf {
    std::env::var_os("ORT_DYLIB_PATH")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(runtime.join("ort/lib").join(dylib())).filter(|p| p.is_file()))
        .unwrap_or_else(|| PathBuf::from(dylib()))
}

/// ONNX Runtime starts only with its telemetry off: `clio_memory::private_runtime()` puts the
/// variable in the program's environment before anything is loaded.
fn private(value: Option<&std::ffi::OsStr>) -> Result<(), String> {
    if crate::privacy::telemetry_is_off(value) {
        return Ok(());
    }
    Err(format!(
        "{}=1 no está puesta: ONNX Runtime no se inicia con la telemetría encendida (llama a clio_memory::private_runtime() al empezar el programa)",
        crate::privacy::ORT_TELEMETRY_VAR
    ))
}

pub(crate) fn env(runtime: &Path) -> Result<&'static Environment, String> {
    ENV.get_or_init(|| {
        private(std::env::var_os(crate::privacy::ORT_TELEMETRY_VAR).as_deref())?;
        let path = runtime_lib(runtime);
        ort::init_from(&path)
            .map_err(|e| format!("no se pudo cargar ONNX Runtime ({}): {e}", path.display()))?
            .with_telemetry(false)
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Where `setup model` leaves the runtime: beside the model's folder.
pub(crate) fn runtime_of(dir: &Path) -> PathBuf {
    dir.parent().unwrap_or(dir).join("onnxruntime")
}

/// Whether `path` can be an ONNX model: at least a megabyte, starting with its IR version (field 1,
/// a varint). The model is only read on the first text, so a file cut short or of something else is
/// caught here, where the caller can still take another model.
pub(crate) fn looks_like_onnx(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let big = f.metadata().is_ok_and(|m| m.len() >= 1 << 20);
    let mut first = [0u8; 1];
    big && f.read_exact(&mut first).is_ok() && first[0] == 0x08
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtime_is_refused_while_telemetry_is_on() {
        let why = private(None).unwrap_err();
        assert!(why.contains("ORT_DISABLE_TELEMETRY"), "{why}");
        assert!(private(Some(std::ffi::OsStr::new("1"))).is_ok());
    }
}
