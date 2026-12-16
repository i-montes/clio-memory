# clio-memory en Windows

Fecha: 2026-12-16 · Estado: **aprobado** (Iván, 2026-12-16; plan en `docs/superpowers/plans/2026-12-16-windows.md`) · Va entre la entrega 2 y la 3 de [la colmena](2026-12-14-colmena-design.md), según el orden acordado el 2026-12-15. La razón de ese orden: la entrega 3 agrega más trabajo al demonio y a la copia local, y así esa parte local se escribe una sola vez para los tres sistemas.

## Intención

Que `clio-memory` funcione en Windows como en Linux y macOS:

- se instala con una línea;
- conecta los agentes (Claude Code, Codex…) por MCP y con la skill;
- tiene demonio, sueño cada 30 minutos y Granite;
- conecta la nube y la colmena.

Sin funciones a medias que no se digan. Lo que en Windows quede distinto se escribe en este documento y en `doctor`.

**Fuera de este diseño:**
- Clio en Windows: Iván lo dejó para después, el 2026-12-12.
- Windows en ARM: va después, con un `shortcut` anotado.
- Paquetes de winget o scoop.

## Lo que hoy es solo de Unix

Lo revisé en el código el 2026-12-16. `src/platform/mod.rs` corta la compilación en cualquier otro sistema (`compile_error!`).

| Qué | Dónde | Qué usa hoy |
|---|---|---|
| Archivos privados (0600, carpetas 0700) y la comprobación de que nadie más los lee | `platform/unix.rs`, `agent/memory.rs`, `agent/project.rs`, `sleep/`, `setup/config_file.rs`, `setup/cloud.rs` | Permisos Unix (`mode`) |
| El candado de un solo escritor | `platform/unix.rs` | `File::lock` de la biblioteca estándar, **que ya funciona en Windows** |
| El demonio y su cliente | `daemon/server.rs`, `daemon/client.rs`, una prueba de `mcp.rs` | Un socket Unix, `daemon.sock`, con permisos 0600 |
| Lanzar el demonio suelto | `daemon/client.rs` | `sh -c '… &'` en su propio grupo de procesos |
| Volver a arrancar con la telemetría de ONNX Runtime apagada | `privacy.rs` | `exec`, que reemplaza el proceso |
| Saber qué agente llama | `agent/caller.rs` | El proceso padre, `/proc` y `ps` |
| El sueño cada 30 minutos | `setup/mod.rs`, `commands.rs` | systemd en Linux, launchd en macOS |
| La carpeta de la persona | `main.rs`, `agent_cli.rs`, `agent/memory.rs` | `HOME` |
| Instalar y actualizar | `install.sh`, `setup update` | `sh` y `curl` |
| Correr `claude`, `codex` y `npx` (Wrangler) | `setup/mcp.rs`, `setup/cloud.rs` | Busca el nombre en el `PATH` |
| El baúl de Clio | `temis.rs` | Un socket Unix; solo sirve con Clio |

Todo lo demás funciona igual: el motor, SQLite (`rusqlite` trae su propio SQLite), MCP por la entrada y salida estándar, `curl` para la nube y `tar`. Windows 10 y 11 ya traen `curl.exe` y `tar.exe`.

## Cómo queda cada parte en Windows

El crate prohíbe `unsafe` (`unsafe_code = "forbid"`), así que no se llama a la API de Windows directamente. Todo sale de la biblioteca estándar (`std::os::windows`) o de programas que Windows ya trae.

### Archivos privados

En Windows no hay permisos Unix; lo que protege una carpeta son sus ACL. Las carpetas del perfil del usuario (`C:\Users\<usuario>\…`) heredan una ACL que solo deja entrar a ese usuario, a SYSTEM y a los administradores.

- **La memoria vive dentro del perfil** (ver «La carpeta de la persona»). En Windows, `prepare_db_file` y `check_db_file` comprueban que sea un archivo normal, que no sea un enlace (*reparse point*) y que esté dentro del perfil del usuario. No miran los bits de permiso, porque no existen.
- **`doctor` lo dice:** «en Windows la memoria la protege la carpeta del perfil».
- `shortcut: no se lee la ACL del archivo; leerla con una crate segura si alguien pone la memoria fuera del perfil (CLIO_MEMORY_DATA).`

Es menos que en Unix: un archivo que alguien abrió a propósito para otros no se detecta. Lo acepto porque la alternativa es escribir `unsafe` o depender de `icacls` para cada apertura.

### La carpeta de la persona

La carpeta de la persona es `HOME` y, si no existe, `USERPROFILE`, en un solo lugar (`platform::home()`) que usan todos los que hoy leen `HOME`. Las rutas no cambian: la memoria queda en `%USERPROFILE%\.local\share\clio` y los modelos en `%USERPROFILE%\.cache\clio-models`. Con una sola regla, la documentación, Clio y la nube ven las mismas rutas relativas en los tres sistemas.

La alternativa es `%LOCALAPPDATA%\clio`, que es lo que se acostumbra en Windows. El costo sería una ruta distinta por sistema en cada lugar que la nombra.

### El demonio

La biblioteca estándar de Rust no ofrece sockets Unix en Windows. Hay tres caminos:

1. **TCP en `127.0.0.1` con una llave (recomendado).** El demonio escucha en un puerto que elige el sistema y escribe `daemon.port`, con el puerto y una llave aleatoria de 32 bytes, en la carpeta de datos, que solo puede leer el usuario. El cliente manda la llave en la primera línea; sin ella, el demonio cierra la conexión. El protocolo de mensajes (`daemon/proto.rs`) no cambia. Usa solo la biblioteca estándar.
2. **Tuberías con nombre** (*named pipes*). Es lo propio de Windows, pero hace falta una crate nueva, `interprocess`, y el código del demonio se bifurca más.
3. **Sin demonio en Windows.** Cada llamada carga Granite en su propio proceso (unos segundos). Funciona, porque siempre hay camino dentro del proceso (antiobjetivo del diseño estable), pero cada búsqueda sería lenta. Además, la entrega 3 pone en el demonio la bajada de la copia local.

Recomiendo el 1. El camino del socket Unix se queda como está en Linux y macOS. En Windows, el socket se reemplaza por un tipo `Conn` (lo que se lee y escribe) que en Unix es `UnixStream` y en Windows es `TcpStream` con la llave ya comprobada.

**Lanzarlo suelto:** con `std::os::windows::process::CommandExt::creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)`, sin `sh`. Hace lo mismo que el `&` y el grupo propio de Unix.

### La telemetría de ONNX Runtime

Windows no tiene `exec`. El programa se vuelve a correr como hijo, con la variable puesta y la misma entrada, salida y error, y al terminar sale con el código del hijo. Es un proceso de más mientras dura la llamada, nada más. No se pone la variable dentro del propio proceso, porque en la edición 2024 `set_var` es `unsafe`.

### Qué agente llama

En Windows no hay `/proc` ni `ps`, y la biblioteca estándar no da el proceso padre. Preguntárselo a PowerShell (`Get-CimInstance Win32_Process`) cuesta medio segundo o más, y eso en cada llamada es demasiado.

En Windows el agente se toma de la opción (`--agent`), de `CLIO_MEMORY_AGENT`, de las variables que cada agente pone (`CLAUDECODE`, `CODEX_…`) y del nombre del cliente MCP, que es lo que ya pasa primero en Unix. Lo que no sepa decir queda como `agente`. `shortcut: sin el árbol de procesos en Windows; leerlo con una crate segura (sysinfo) si un agente no se distingue por su entorno.`

### El sueño

El sueño se programa con el Programador de tareas: `schtasks /Create /SC MINUTE /MO 30 /TN clio-memory-sleep /TR "<exe> sleep …" /F`. Se quita con `schtasks /Delete` y `doctor` lo mira con `schtasks /Query`. Corre solo mientras el usuario tiene la sesión abierta (sin `/RU SYSTEM`), igual que el timer `--user` de systemd y el agente de launchd.

`install_sleep` y `sleep_present` siguen con su firma. Clio los usa, pero no corre en Windows, así que no se le avisa nada.

### Instalar y actualizar

- **`install.ps1`**, la línea para PowerShell: `irm https://github.com/i-montes/clio-memory/releases/latest/download/install.ps1 | iex`. Hace lo mismo que `install.sh`, con las mismas variables:
  - baja el binario y comprueba su sha256 contra `SHA256SUMS`;
  - comprueba la atestación con `gh attestation verify` cuando hay `gh`;
  - lo deja en `%USERPROFILE%\.local\bin` y agrega esa carpeta al `PATH` del usuario;
  - corre `clio-memory setup`.
- **`setup update`** en Windows corre `install.ps1` con `powershell -NoProfile -ExecutionPolicy Bypass`, en vez de `sh install.sh`.
- **El binario no se puede reemplazar mientras corre** (Windows lo bloquea). La instalación renombra el viejo a `clio-memory.old.exe` y lo borra la vez siguiente.
- **ONNX Runtime para Windows:** el release `onnxruntime-1.31.1` del repositorio suma el zip `win-x64` de Microsoft, con su sha256. `setup model` lo baja igual que en los otros sistemas. `onnx.rs` ya arma el nombre (`onnxruntime.dll`).

### Programas que se buscan en el `PATH`

En Windows, `claude`, `codex` y `npx` muchas veces son `.cmd` (instalados por npm), y `Command::new("npx")` no encuentra un `.cmd`. Una sola función, `platform::program(name)`, prueba en Windows `name.exe` y `name.cmd` en cada carpeta del `PATH`, y la usan `setup/mcp.rs` y `setup/cloud.rs`. Un `.cmd` se corre con `cmd /C`, con los argumentos tal cual; ninguno viene de fuera.

### Lo que en Windows no hay

- **El baúl de Clio** (`temis.rs`): sin Clio en Windows, no hay baúl. Temis se usa como hoy cuando no lo encuentra: el juez local si está instalado, si no, sin juez.
- **`uname`** en `cloud_flow.rs`: se usa `std::env::consts`.

## Cómo se prueba

- **CI:** `windows-latest` entra a la matriz de `ci.yml` con lo mismo que macOS: `fmt`, clippy y las pruebas, con las features `telemetry,model2vec,granite`. Las pruebas que hoy usan `/tmp`, `sh` o permisos se arreglan o se marcan `#[cfg(unix)]` cuando prueban algo que solo es de Unix. Cada una se lista en el plan; ninguna se apaga sin decir por qué.
- **Release:** el workflow suma `x86_64-pc-windows-msvc` en `windows-latest`. La prueba de humo que ya corren los otros sistemas (instalar desde los archivos recién compilados y comprobar `--version`) corre también en Windows, con `install.ps1`.
- **Sin un Windows a mano:** todo se prueba en los runners de GitHub, que son gratis porque el repositorio es público. Nadie lo probó en un Windows de verdad con Claude Code. La primera persona que lo instale es la prueba; `doctor` tiene que bastar para saber qué falló.

## Seguridad

- **La llave del demonio da el mismo poder que el socket de hoy:** hablar con la memoria como ese usuario. Vive en un archivo que solo puede leer ese usuario, y se compara en tiempo constante.
- **Un proceso de otro usuario en la misma máquina** puede conectarse al puerto, pero sin la llave no hace nada. Hoy, en Unix, el socket 0600 ni siquiera lo deja conectarse.
- **Archivos privados:** la diferencia con Unix es la de «Archivos privados»; `doctor` la dice.

## Entregas

Una sola entrega, con un PR por parte, en este orden:

1. **Compila y corre las pruebas en Windows (CI):** `platform/windows.rs`, la carpeta de la persona, los archivos privados, la telemetría y el agente que llama. Sin demonio y sin sueño todavía: siempre hay camino dentro del proceso.
2. **El demonio por TCP con llave.**
3. **El sueño con el Programador de tareas.**
4. **`install.ps1`, `setup update`, ONNX Runtime de Windows, release y la prueba de humo.**

Las entregas 3 a 6 de la colmena vienen después, y sus pruebas ya corren en Windows desde el principio.

## Lo que hay que confirmar

1. **El demonio por TCP en `127.0.0.1` con una llave**, no tuberías con nombre ni Windows sin demonio.
2. **La memoria en `%USERPROFILE%\.local\share\clio`**, la misma ruta que en Unix, no `%LOCALAPPDATA%`.
3. **Archivos privados protegidos por la carpeta del perfil**, sin leer la ACL.
4. **En Windows, el agente se reconoce por su entorno**, sin mirar el árbol de procesos.
5. **Solo Windows x64** por ahora.
