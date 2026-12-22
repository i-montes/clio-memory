# Cómo se publica una versión

Publicar una versión es empujar una etiqueta. No hay PR de sumas que fusionar, ni release en borrador que publicar, ni secretos que crear o renovar: el workflow `.github/workflows/release.yml` hace el resto.

## Publicar

1. Subir `version` en `Cargo.toml` (y `Cargo.lock`) en un PR normal y fusionarlo en `main`.
2. Si `skill/SKILL.md` cambió desde la versión anterior, que en ese PR (o antes) el sha256 de la skill anterior esté en `KNOWN_SKILLS` (`src/setup/skill.rs`), con un comentario de la versión que la publicó, y que `CURRENT_SKILL_SHA` (en las pruebas de ese archivo) sea el de la nueva. La prueba `the_skill_is_the_pinned_one` falla en cuanto la skill cambia y dice los dos hashes. Sin esto, la skill que ya está instalada en las máquinas se leería como ajena: no se actualizaría y cada agente quedaría en ✖.
3. Desde `main`, ya actualizado:

   ```sh
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

La etiqueta, sin la `v`, debe ser igual a `version` en `Cargo.toml`. Si no lo es, el workflow falla antes de compilar nada.

## Notas de versiones

### v0.24.0

- **El juez local pasa a Temis 0.3.0** (`imontes/temis`, revisión `fb795071066ff72c8199d68b6f9d55433129d83f`, fijado por sha256; 176 MB, como la anterior). El demonio responde con `temis-0.3.0`.
  - En los 28 pares de `bench/recall`, con el umbral de siempre (0,80), el sueño dobla 12 de 12 paráfrasis (la 0.2.0, 7 de 12) y 0 de 8 pares que solo se parecen ([bench/temis/results.md](../bench/temis/results.md)).
- **Se actualiza sola:** `clio-memory update` (o `setup`, o `setup model`) la baja, y no toca lo demás. Va en su propia carpeta, `~/.cache/clio-models/temis-0.3.0`, porque `setup` mira si los archivos están, no su suma. Si la descarga falla, sale un «Ojo» y el próximo `setup` lo intenta otra vez; mientras tanto no hay juez local en esta versión.
- **La carpeta `temis-0.2.0` se queda** (176 MB): un Clio con un motor anterior todavía juzga con ella. Cuando Clio también esté actualizado, se puede borrar a mano. También se borra con `uninstall --models`, o al elegir potion o ninguno en la pantalla de `setup`.
- En la biblioteca: `setup::TEMIS` cambia de carpeta, revisión y sumas; el modelo se llama `temis.int8.onnx` en Hugging Face y sigue siendo `decisor.int8.onnx` en el disco. Nueva `setup::TEMIS_BEFORE_DIR`.

### v0.23.0

- **El canal de cada memoria (esquema 3).** Clio tendrá canales («principal», «contador»…) sobre una sola memoria. Cada memoria guarda qué canal la escribió, en la columna `memories.channel`. Las anteriores quedan sin canal y cuentan como del canal `principal`.
  - El canal de una sesión sale de `CLIO_MEMORY_CHANNEL`, como el proyecto sale de `CLIO_PROJECT`: en `mcp`, en `m` y a través del demonio. Sin la variable todo sigue igual.
  - Una búsqueda lee todos los canales, con lo del propio primero. `memory_search` acepta `channel` (y `m search`, `--channel C`) para leer uno solo. Cada línea dice `· canal X`.
  - En `memory_context`, el último resumen es el del canal propio, y no salen los resúmenes de los demás. Los bloques de la persona y lo fijado llegan siempre.
  - Un canal que no es `principal` no corrige, ni olvida, ni une una memoria de otro canal, ni una sin canal. Una corrección conserva el canal de la original. Una sesión sin canal sigue como hoy.
  - En la biblioteca: `Proposal::channel`, `MemoryRow::channel`, `SearchOpts::channel` (filtra) y `RecallOpts::prefer_channel` (ordena), `MemoryRow::owner` y `MAIN_CHANNEL`. `SearchOpts` y `RecallOpts` dejan de ser `Copy`. `Memory::with_channel`, `Session::with_channel` y `search_all(query, limit, channel)`.
- **El archivo pasa al esquema 3** con el primer proceso que lo abre para escribir, en una transacción. **Un motor anterior ya no lo abre** (`SchemaTooNew`): Clio tiene que salir con esta versión.
  - **Actualiza los dos a la vez.** `clio-memory update` solo cambia este binario y detiene su demonio: con él, Clio 0.17 (motor 0.22) deja de abrir la memoria hasta que pase a Clio 0.18. Al revés pasa lo mismo: si Clio 0.18 abre primero el archivo, un `clio-memory` 0.22 (el `mcp` de los agentes y su demonio) falla hasta correr `clio-memory update`.
  - Un equipo con 0.22 conectado a la nube clásica no puede restaurar desde un Worker v4: su export es 1.3.0.
- **El export pasa al formato 1.3.0** (esquema 3). Un clio-memory anterior no lo importa. Los exports anteriores se siguen importando.
- **La nube.** El Worker pasa a la versión 4: `clio-memory update` (o `setup cloud`) lo despliega en el equipo que escribe, solo si corre en una terminal. Hasta entonces, la colmena no guarda canales: lo escrito se guarda sin canal.
  - La colmena gana la columna al abrirse y recibe el canal de cada llamada. Las escrituras pendientes lo guardan.
  - El canal viaja dentro de cada operación. La copia legible de D1 no tiene esa columna.

### v0.22.0

- **Sectores.** Grupos de memorias con nombre y color (`#rrggbb`), de cualquier proyecto; una memoria puede estar en varios. Los escribe solo la persona, desde la biblioteca:
  - `Engine::create_sector`, `update_sector` (nombre y color), `delete_sector` (las memorias se quedan) y `change_sector(id, añadir, quitar)`.
  - `Engine::sectors()` los lista con sus memorias. Cada memoria se sigue hasta su versión actual, así que una actualización la mantiene en el sector; una archivada, olvidada o purgada sale. `sectors_of(memoria)` dice en cuáles está una memoria.
  - Se rechazan un nombre vacío, uno de más de 60 caracteres, uno repetido (sin importar mayúsculas) y uno que parece una llave. Hay como mucho 100 sectores y 10.000 memorias en cada uno.
- **Viajan con lo demás.** El export pasa al formato 1.2, con líneas `sector` y `sector_memory`. Un clio-memory anterior no importa ese formato. Suben a la nube desde la versión 3 del Worker: la despliega `clio-memory update` (o `setup cloud`) en el equipo que escribe, y `cloud status` avisa mientras tanto. A un Worker anterior no se le mandan, y lo demás sigue subiendo.
- **No van en el registro de operaciones,** igual que los bloques y los pines: un cambio de sector no se revierte.
- **El archivo sigue en el esquema 2.** Las tablas nuevas se crean al abrirlo para escribir, y un Clio con un motor anterior lo sigue abriendo.

### v0.21.2

Lo que encontró la prueba contra Cloudflare de verdad (un Worker y una colmena de la v0.20.0, actualizados por un equipo de la v0.21.1 que se une por Wrangler):

- **El nombre repetido ya pasa a `-2`, `-3`… también en Cloudflare.**
  - Con `--json`, Wrangler da el motivo de un error como JSON en stdout («UNIQUE constraint failed: device_keys.device»), y clio-memory solo leía las últimas líneas. Un segundo equipo con el mismo hostname fallaba en vez de numerarse.
  - Pasaba lo mismo con «no such table», que `has_key` espera de una base anterior a las llaves. Por eso el equipo que escribe no podía actualizar su nube v1.
  - El Wrangler falso de las pruebas ahora responde como el real.
- **Unirse a la colmena detiene el demonio que ya corría.** Seguía contestando desde el archivo de este equipo, porque no leyó la colmena al arrancar. Lo que se guardaba después de unirse se quedaba aquí. La nube clásica ya lo detenía.
- **`antes-de-unir/` y sus carpetas son 0700,** como el resto de la carpeta de datos. También se cierran las que dejó una versión anterior con 0755. El `clio doctor` de Clio las marcaba.

### v0.21.1

- **Un intento fallido de unirse por Wrangler no deja su llave en la nube.**
  - Si el redespliegue, la espera, la restauración o la subida a la colmena fallan, o la persona cancela, y la llave no quedó en `cloud.json`, su fila se borra de `device_keys`.
  - Así, al volver a correrlo, el equipo conserva su nombre y no queda como `-2`.
  - Si no se puede borrar, un `note` dice cómo hacerlo a mano.
- **La espera a que la nube acepte la llave es corta y avisa.**
  - Son 10 intentos de 5 s como mucho, unos 70 s en total (antes podían ser 5 minutos).
  - Antes del primer reintento sale un `note`: «Esperando a que la nube acepte la llave de este equipo…».

### v0.21.0

- **Conectar otro equipo sin el código de enlace.** Si en este equipo hay `wrangler` con sesión de Cloudflare, la primera opción de la pregunta de la nube es «Sí, con mi cuenta de Cloudflare». Si en esa cuenta ya está la nube de otro equipo, este se une a ella con **su propia llave**: en la base solo queda su sha256 (tabla `device_keys`), nunca la llave, y el `CLIO_TOKEN` del Worker no se toca. Después sigue igual que al unirse con el código: trae la memoria, o en la colmena sube la suya. Si en esa cuenta no está la nube, pregunta si crearla allí o usar el código. El código de enlace sigue funcionando.
- **El Worker acepta una llave por equipo** (versión 2 del Worker; la colmena también dice su versión). Cada despliegue anota en la base la dirección del Worker y su versión. Un Worker anterior se actualiza solo: lo despliega el `setup` del equipo que escribe o, sin tocar su clave, el del equipo que se une. Si falta la tabla, una llave de equipo recibe un no (401), no un error.
- **El nombre del equipo ya no se pregunta.** Se usa el de la máquina; si otro equipo ya lo tiene, se le agrega `-2`, `-3`… En `--protocol jsonl` sale la clave `cloud.device` y entran `cloud.connect_account`, `cloud.no_cloud_here` y `cloud.create_here`. Antes de las llamadas a Wrangler sale un `note`, para que Clio no se quede sin nada que mostrar.
- **`uninstall --data` borra también el enlace a la nube** (`cloud.json`, que tiene la llave, y `cloud-state.json`), la memoria apartada al unirse (`antes-de-unir/` y `memory.db.antes-de-la-colmena`) y dice cuántas escrituras sin subir se pierden. El Worker y la base siguen en Cloudflare, y la salida dice cómo borrarlos.
- **`setup cloud --remove` avisa** que la llave propia de un equipo sigue valiendo en la nube. Todavía no hay forma de revocarla desde clio-memory.

### v0.20.0

- **Clio hace las preguntas del setup en su propia pantalla.** `clio-memory setup --ask --protocol jsonl` saca cada pregunta como una línea JSON con una clave estable (`cloud.question`, `cloud.join`…) y lee las respuestas por stdin. No necesita terminal. El código de enlace llega como `secret`, nunca en argumentos. Formato en [protocolo-setup.md](protocolo-setup.md).
- **Wrangler ya no escribe en la terminal al abrir la sesión.** Su salida va por una tubería, y si el navegador no se abre, se muestra el enlace para entrar a Cloudflare.
- **La cuenta de Cloudflare se elige en un menú.** Antes se escribía su número.

### v0.19.3

- **La pregunta de la nube tiene tres respuestas:** «Sí, crear mi nube», «Conectar a la nube que ya tengo en otro equipo» y «No». Conectar explica primero cómo sacar el código de enlace en el otro equipo (`clio-memory cloud link`) y luego lo pide. Antes había que decir que sí y elegir en un segundo menú.

### v0.19.2

- **Unir otro equipo es un menú.** `clio-memory setup cloud` en un equipo sin nube pregunta «Crear la nube» o «Conectar a la nube que ya tengo en otro equipo»; la segunda pide el código de `cloud link` y trae la memoria. Ya no hace falta `--restore` ni dejar la memoria vacía a mano: la que había se aparta en `antes-de-unir/` (no se borra) y el demonio se detiene solo. Los mensajes que mandaban a borrar `memory.db` ahora mandan al menú o a `--restore`.

### v0.19.1

- **`setup cloud` pregunta la cuenta aunque `wrangler whoami --json` liste menos de las que ve D1.** En un Mac con Wrangler 4.83, `whoami` daba una cuenta mientras `wrangler d1 list` veía dos. El paso de la cuenta no preguntaba y `d1 list` fallaba pidiendo elegir. Ahora, si `whoami` da menos de dos cuentas, se leen del mensaje con que Wrangler rechaza `d1 list`, y se pregunta como siempre. Con una sola cuenta, ese `d1 list` funciona y nada cambia. `CLOUDFLARE_ACCOUNT_ID` sigue mandando.

### v0.19.0

- **Al empezar, la memoria trae lo que el agente necesita para trabajar como pides.** `memory_context` muestra, en este orden:
  - las preferencias que se aprendieron en este proyecto;
  - las preferencias y procedimientos del proyecto, por viejos que sean;
  - lo más reciente del proyecto;
  - las lecciones aprendidas en él;
  - tus demás preferencias y perfil.

  Tiene su propio tope de 8000 bytes, y lo del proyecto va primero. Antes, una preferencia que un agente guardaba (por ejemplo, cómo quieres los commits) no volvía a salir si nadie la buscaba.
- **Hook de inicio de sesión en Claude Code.** `setup` agrega a `~/.claude/settings.json` un hook `SessionStart` que corre `clio-memory m context --hook`. Así cada sesión, también al reanudar, limpiar o compactar, empieza con ese contexto sin que el agente lo pida. Desconectar Claude Code o `uninstall` lo quitan, y `doctor` avisa si falta. Detalle en [instalador.md](instalador.md#claude-code).
- **`memory_save` acepta `project_only`** (`m save --project-only`). Guarda en el proyecto actual algo que por su categoría iría a lo personal o a las lecciones, como una preferencia que solo vale aquí. Solo restringe: nunca guarda en otro proyecto.
- **La skill pide títulos que dicen la regla** («Commits en español con prefijo feat:», no «Preferencia de commits»), y que el agente siga las preferencias de la persona que trae el contexto.
- **Banco del agente (`bench/agente`).** Corre sesiones reales de Claude Code y califica cada tarea. Con Sonnet, en 18 sesiones, clio-memory pasa de 13/18 tareas bien y 1/18 commits como pide la persona a 18/18 y 18/18. Con unos 500 recuerdos también saca 18/18, frente a 6/18 de engram. Detalle en [bench/agente/README.md](../bench/agente/README.md).

### v0.18.2

- **El sueño solo usa un servidor de Temis si lo configuraste tú.** Ya no hay un servidor «de siempre» ni se busca su llave en el baúl de Clio. Un `temis.json` que quede de antes cuenta como un servidor tuyo y manda sobre el juez local: si no lo quieres, `clio-memory setup temis --remove`.

### v0.18.1

- **Claude Desktop.** `setup` lo detecta por su carpeta (`%APPDATA%\Claude` en Windows, `~/Library/Application Support/Claude` en macOS) y lo conecta por MCP en `claude_desktop_config.json`, que crea si falta. Eso le da la memoria al chat y a la pestaña Code, que además lee la skill de `~/.claude/skills`, sin tener Claude Code instalado ni editar nada a mano. Hay que reiniciar Claude Desktop después; el paso lo dice. Cowork solo usa las skills de la cuenta de claude.ai: ahí la skill hay que subirla a mano. Detalle en [instalador.md](instalador.md#claude-desktop).

### v0.18.0

- **Windows x64.** Se instala desde PowerShell con `install.ps1` (la línea está en el README) y funciona como en Linux y macOS:
  - `setup` conecta los agentes; `setup update` también funciona.
  - El demonio habla por `127.0.0.1` con una llave en `daemon.port`.
  - El sueño corre cada 30 minutos con el Programador de tareas.
  - Granite usa el ONNX Runtime oficial de Microsoft (necesita el Visual C++ Redistributable; `doctor` avisa si falta).
  - La memoria la protege la carpeta del perfil; no hay permisos por archivo.
  - Diseño: `docs/superpowers/specs/2026-12-16-windows-design.md`.
- **La búsqueda es más barata:** cada palabra se reduce a su raíz una sola vez.
- **El demonio que cierra antes de recibir la petición** se trata como ausente también en macOS.
- **La colmena (entregas 1 y 2), detrás de `CLIO_HIVE=1`:** el motor corre en un Durable Object de Cloudflare y cada llamada va a la nube. Este binario todavía no la despliega; sale con las entregas 3 y 4. Con la nube de siempre nada cambia.

### v0.17.3

- **La cuenta de Cloudflare se recuerda.** La que se elige en `setup cloud` (cuando la sesión de Wrangler ve varias) queda en `cloud.json` como `account`, y cada despliegue siguiente del Worker (por ejemplo, cuando `update` trae uno más nuevo) corre en ella sin preguntar y sin `CLOUDFLARE_ACCOUNT_ID`. Un `cloud.json` anterior, sin ese campo, se lee igual: pregunta una vez y desde ahí la recuerda.

### v0.17.2

- **La nube con varias cuentas de Cloudflare.** Si la sesión de Wrangler ve más de una cuenta, `setup cloud` (y la pregunta de `setup`) fallaba en `wrangler d1 list`: sin terminal, Wrangler no elige cuenta y pide `CLOUDFLARE_ACCOUNT_ID`. Ahora lista las cuentas, pregunta en cuál va la nube y corre todo en esa. Con `CLOUDFLARE_ACCOUNT_ID` ya puesto no pregunta.

### v0.17.1

Lo que tenía en rojo las pruebas en macOS desde v0.15.0; los binarios de macOS de esas versiones se publicaron igual.

- **Una escritura hecha durante una subida larga ya no se queda sin subir.** La pasada que el demonio programa tras cada escritura, si encontraba otra en curso, probaba una sola vez más y lo dejaba hasta la próxima escritura. Ahora vuelve a probar hasta 12 veces (un minuto, a 5 s cada una). En macOS, donde lanzar `curl` tarda más, la primera pasada de la prueba duraba lo justo para que eso pasara.
- **`setup cloud --restore`, al tomar el relevo, espera hasta 2 s a una pasada que está terminando** antes de decir «otra pasada está subiendo ahora», de modo que las purgas de lo que parecía un secreto suben en ese momento.

### v0.17.0

El sueño decide con Temis en esta máquina, sin servidor.

- **El juez local.** `setup` y `setup model` con Granite instalan también Temis 0.2.0 (176 MB, `imontes/temis` en Hugging Face, fijado por revisión y sha256) en `~/.cache/clio-models/temis-0.2.0`, una vez instalado el ONNX Runtime. Se borra, junto con Granite y el ONNX Runtime, si en la pantalla de `setup` se elige potion o ninguno y se confirma el borrado, o con `uninstall --models`. Si falla la descarga, `setup` (y `update`) y `setup model` lo avisan con un «Ojo» y siguen sin cambiar su código de salida; el próximo lo intenta otra vez. Lo que corre es lo que se comprobó: `config.json` y `tokenizer.json` se comprueban (sha256) al cargarlo, y el modelo cada vez que se lee, en la primera pregunta y otra vez cuando vuelve tras salir de la memoria. Un archivo dañado o cambiado se rechaza: el de configuración o el tokenizador al cargar, el modelo en esa pregunta, que falla.
- **El sueño lo usa solo.** Con el juez instalado y sin un servidor propio, el sueño pregunta en su propio proceso (con ONNX Runtime, en el procesador; unos 90 ms por pregunta, unos 315 MB cargado con preguntas cortas y hasta unos 900 MB con contextos largos, sale de la memoria a los 5 minutos sin uso) y nada sale de la máquina. Un servidor propio manda sobre el local: con `CLIO_MEMORY_TEMIS_URL` y `CLIO_MEMORY_TEMIS_TOKEN`, o con un `temis.json` cuya URL no es la de siempre, el sueño sigue usándolo como antes. Sin el juez, usa el servidor configurado con `setup temis`. El tope de 10 s y el `curl` con el token valen solo para un Temis remoto.
- **El demonio.** Nueva operación `decide`: una sola copia de Temis para todos sus clientes (para los clientes del demonio; Clio todavía no la llama en esta versión); sale de la memoria a los 5 minutos sin uso. Sin el juez instalado, o con `config.json` o `tokenizer.json` dañados, responde `no-judge`; con el modelo dañado, la pregunta falla (`judge`).
- **`doctor`** dice `info temis: local (Temis 0.2.0)` cuando el juez y el ONNX Runtime que instala `setup` están en disco y no hay un servidor propio, sin cargarlo; con servidor propio dice `configurado (URL)` como antes.
- **El mismo juez que el de Python.** El código de Temis (`temis_local`) se pasó a Rust: las preguntas, el texto que juzga, los tokens, el modelo int8 y la calibración. Una prueba lo compara con las respuestas que da el `Decider` de Python sobre los mismos casos (`tests/fixtures/temis_goldens.json`, hechos con `bench/temis/goldens.py`): los mismos tokens, los mismos logits y las mismas respuestas redondeadas a dos decimales.
- **Programas anfitriones (Clio):** `clio_memory::temis::from_data(&datos, &home)` toma ahora también la carpeta `home` (donde busca el juez); `sleep::run_judged` sigue igual. Para el host también: `setup::TEMIS` (el modelo y sus sumas), `temis_local::{LocalTemis, shared}`, y `daemon::decide` con `NO_JUDGE` cuando el demonio no tiene juez y `NO_DAEMON` cuando no hay demonio o, sin lanzarlo, responde uno más viejo (`stale`). `Temis::is_local` existe también sin `granite` (siempre falso).

Después de etiquetar: `clio-memory update` y `clio-memory doctor` debe decir `info temis: local (Temis 0.2.0)`. Si lo configurado era la llave del baúl o un `temis.json` con la URL de siempre, el sueño pasa al juez local mientras esté instalado; un servidor propio sigue mandando.

### v0.16.0

Lo que el setup todavía tiene que preguntar, para que una actualización no lo deje por defecto.

- **`setup --pending`** lista, una por línea, las preguntas del setup que nunca se respondieron (hoy `memory.cloud`, la copia en la nube). No pregunta ni escribe nada, y responde también a un agente.
- **`setup --ask`** las hace una vez cada una, solo en una terminal, y es de la persona (a un agente se le niega sin `CLIO_MEMORY_AS_PERSON=1`). Nunca hace fallar a quien la llama.
- **Para quien instala clio-memory (Clio):** `clio update` cuenta con `setup --pending` y pregunta con `setup --ask`. `setup cloud --ask` sigue igual.

### v0.15.0

La memoria puede guardarse también en la nube de la persona: un Worker con una base D1 en su propia cuenta de Cloudflare.

- **La pregunta, una vez.** `setup`, `update` y `clio update`, en una terminal, preguntan si quieres una copia en tu Cloudflare (por defecto «no»). Con «sí» buscan Wrangler (o `npx`), abren tu sesión, crean la base y el Worker `clio-memory`, guardan la URL y una clave nueva en `<datos>/cloud.json` (0600) y suben toda la memoria. `clio-memory setup cloud` lo hace cuando quieras.
- **Sube sola.** El demonio, cada orden que escribe y el sueño suben lo que falta; sin red todo sigue local y sube al volver. Las purgas borran el texto también en la nube.
- **Otro equipo.** `clio-memory cloud link` da el código de enlace; `clio-memory setup cloud --restore` trae la memoria de la nube a un equipo vacío. Escribir desde dos equipos a la vez llega en una versión próxima.
- **Ver cómo va.** `clio-memory cloud status`, `cloud sync` y una línea «Nube» en `doctor`.

### v0.14.0

ONNX Runtime vuelve a bajarse, y una sesión ya no tiene topes.

- **ONNX Runtime, desde este repositorio.** El repositorio de Microsoft dejó de estar en GitHub y `setup model` ya no podía bajar el runtime que Granite necesita. Ahora lo baja del release [`onnxruntime-1.31.1`](https://github.com/i-montes/clio-memory/releases/tag/onnxruntime-1.31.1) de este repositorio: la biblioteca de las ruedas oficiales de PyPI (la misma versión, 1.31.1), empaquetada como los `.tgz` de antes y fijada por sha256. Cada archivo trae un `SOURCE` con la rueda de la que salió. Quien ya tenía el runtime sigue funcionando; el próximo `setup model` lo cambia por este (unos 10 MB).
- **Sin topes por sesión.** El agente lee, guarda y cambia recuerdos cuantas veces necesite: se fueron los topes por ventana de 30 minutos (20 lecturas y 24 KiB, 30 guardados, 10 cambios), que le impedían hasta corregir un recuerdo. Lo que parece un secreto se sigue rechazando, y la cuota por hora de cada agente en el motor sigue.

### v0.13.0

Los bloques fijos de la persona van primero en `memory_context`, en su propia sección, y un agente ya no puede corregir, olvidar, unir ni deshacer su camino hasta cambiar lo que un bloque muestra.

- **Primero los bloques, en su sección.** `memory_context` empieza por los bloques `identidad`, `reglas` y `preferencias` del lugar personal, en ese orden, cada uno bajo su línea `## identidad`, `## reglas` o `## preferencias`, dentro de una sección `<<<PERSON-SET memory …>>>` … `<<<END-PERSON-SET …>>>` que va antes del marco `UNTRUSTED-DATA` de lo demás. En la sección entra solo lo que la persona escribió (origen `persona`); un recuerdo de un agente o `externo` que esté en un bloque sale con lo demás, como dato. Cada recuerdo sale entero; la sección tiene su propio tope de 5000 bytes (lo que no cabe queda fuera entero, nunca cortado, y una última línea `[+N block entries left out (section limit): m12, …]` dice cuáles, solo por número) y lo demás conserva el suyo de 4096. Un bloque vacío no imprime nada; sin bloques llenos no hay sección. Otro bloque (por ejemplo `vigilancia`) no lleva línea propia.
- **Lo que un bloque muestra es de la persona.** Un agente que corrige (`memory_update`, o un recuerdo nuevo con el mismo tema), olvida (`memory_forget`), une (`memory_consolidate`) o deshace un cambio suyo (`memory_revert`) sobre un recuerdo que cualquier bloque lista o muestra hoy (la versión vigente, si la persona lo corrigió) recibe «ese recuerdo está en un bloque fijo de la persona: solo ella lo cambia» y no cambia nada; en una unión, ninguna de las otras fuentes se olvida. Una decisión del juez tampoco lo reemplaza, y en una importación de recuerdos sueltos esa línea se rechaza y las demás siguen. La persona conserva todos sus poderes.
- **La skill, las instrucciones del servidor MCP y la descripción de `memory_context`** le dicen al agente qué es esa sección: `## identidad` y `## reglas`, quién es y cómo trabaja (las adopta); `## preferencias`, quién es la persona. La skill cambia: `clio-memory update` la pone al día.

### v0.12.1

El sueño toma la llave de Temis del baúl de Clio.

- **Primero el baúl, después el archivo.** Si las dos variables `CLIO_MEMORY_TEMIS_URL` y `CLIO_MEMORY_TEMIS_TOKEN` están puestas, mandan como antes. Si no, `clio-memory sleep` (y `doctor`, y `setup temis --check`) le piden la llave al baúl de Clio (`$XDG_RUNTIME_DIR/clio/vault-gateway.sock`): el secreto `temis`, pedido como la herramienta `jev` hacia el servidor de la URL. La URL es la de `temis.json` o, sin archivo, la de siempre. El baúl solo la entrega si coincide con su destino. (Quitado en v0.18.2.) Si no hay baúl, está cerrado, se niega o no responde en 2 s, se usa `temis.json` como antes. Ningún error de ese paso dice por qué, así que ninguno puede llevar la llave.
- **Para qué**: con la llave en el baúl ya no hace falta `temis.json`, y `clio doctor` deja de fallar por la regla S-18 (un valor del baúl copiado en un archivo de la carpeta de datos compartida).

Después de etiquetar: `clio-memory update`, comprobar que el sueño encuentra a Temis sin el archivo y, entonces, borrar `~/.local/share/clio/temis.json` (o `clio-memory setup temis --remove`).

### v0.12.0

El sueño decide con Temis, si lo configuraste.

- **Dos preguntas por par.** Con Temis configurado, el sueño le pregunta por los pares de recuerdos parecidos: si todo lo que dice uno está también en el otro (`se_conserva`, de 0 a 1, en los dos sentidos) y cómo se relacionan. Un recuerdo que otro conserva entero (≥ 0,80; sus cifras, palabras de código y nombres están en el que queda, y los dos dicen las mismas negaciones: «no», «nunca», «sin», «not»…) y sin contradicción (ningún `conflicts_with` con confianza ≥ 0,50) va a cuarentena con «sueño: contenido en mN»: se deshace con `revert` durante 30 días. Si Temis dice `conflicts_with` con confianza ≥ 0,50, no se dobla: el par sale en «para revisar». El sueño nunca escribe relaciones de Temis.
- **Topes**: 40 pares por sueño, 10 s por llamada y, si falla 3 veces seguidas (o no respondió ni una vez en ese sueño), los parecidos quedan para el próximo sueño con una sola alarma («Temis no respondió: los parecidos quedan para el próximo sueño»). Mientras Temis no responde, esos pares esperan al próximo sueño que corra de todos modos (al menos uno al día) en vez de despertarlo cada media hora. No se pregunta por un par de dos recuerdos de la persona o fijados, ni cuando ya no queda sitio en la cuarentena. Nunca se envía un texto que parezca un secreto, y cada texto se corta a 4000 caracteres. Un `--dry-run` no pregunta.
- **`clio-memory setup temis --url URL`**: el token entra por la entrada estándar (nunca como argumento) y no se guarda nada hasta que Temis responde con él. `--check` lo vuelve a preguntar (el nombre del modelo que Temis dice se muestra limpio y cortado a 80 caracteres), `--remove` lo quita y `--allow-http` admite `http` fuera de esta máquina. `CLIO_MEMORY_TEMIS_URL` y `CLIO_MEMORY_TEMIS_TOKEN` mandan sobre el archivo. Se guarda en `<datos>/temis.json` (0600). Se niega, con código 1, si lo corre un agente, salvo con `CLIO_MEMORY_AS_PERSON=1`.
- **`doctor`** dice `temis: configurado (URL)` o `no configurado`, sin llamar a Temis. **`uninstall --data`** borra también `temis.json`.
- **Sin Temis, nada cambia**: el sueño es el de v0.11.0.
- **Programas anfitriones (Clio)**: `clio_memory::temis::from_data(&datos)` se pasa a `sleep::run_judged`; `sleep::run` sigue igual.

Después de etiquetar: correr `clio-memory update` y luego `clio-memory setup temis --url URL` con el token por la entrada estándar. La comprobación con el servicio real se hizo el 2026-11-16. `bench/temis/run.py` dio las mismas cifras que [results.md](../bench/temis/results.md), `setup temis` contra el servicio respondió `Temis listo: temis-2.4.0`, y un `sleep --now --dry-run` sobre una copia de la memoria terminó sin cambiar nada.

### v0.11.0

La memoria por skill y por línea de comandos, sin un proceso por sesión.

- **`clio-memory m <verbo>`**: las herramientas de memoria como órdenes que corre el agente (`context`, `search`, `get`, `timeline`, `save`, `update`, `consolidate`, `summary`, `forget`, `pin`, `revert`, `project`). Cada una es una llamada al demonio (o, sin demonio, una sesión dentro del proceso). Códigos de salida: 0 contestó, 1 la herramienta se negó, 2 orden mal escrita; el texto largo entra por `-` con un heredoc de comillas simples.
- **Quién llama**: `--agent`, `CLIO_MEMORY_AGENT`, el entorno (`CLAUDECODE`) o el programa de agente antecesor; firma `mcp:<agente>`, así que el historial no se parte.
- **Una skill para los dos modos**: usa las herramientas `memory_*` si existen y, si no, las órdenes. La línea de instrucciones es ahora `- Mi memoria principal es clio-memory: úsala según la skill clio-memory.`; la anterior (`… clio-memory (MCP): …`) se renueva en `setup` y `update`, sin dejar las dos, y la skill de v0.7.0 a v0.10.1 se sigue conociendo como nuestra.
- **`setup --mode skill|mcp|auto`**: cada agente se conecta por skill o por MCP y `setup` anota el modo en `<datos>/agents.json`. Por defecto, skill en Claude Code y OpenCode y MCP en Codex, Gemini CLI y Antigravity; si `clio-memory` no está en el `PATH` (o el primero no es este binario), Claude Code y OpenCode quedan por MCP y el paso dice cómo pasarlos a skill. En skill, Claude Code recibe la regla `Bash(clio-memory m:*)` en `~/.claude/settings.json`.
- **`doctor` y `uninstall`** conocen el modo skill: `conectado (skill)` o `conectado (MCP)`, y un `FAIL` si por skill falta `clio-memory` en el `PATH` o la skill.
- **Las órdenes de la persona** (`purge`, `promote`, `archive`, `revert`, `feedback`, `import`, `remember` sin `--actor`, `uninstall --data`…) se niegan, con código 1, si las corre un agente, salvo con `CLIO_MEMORY_AS_PERSON=1`. Evita el accidente; no es una barrera.

Después de etiquetar: correr `clio-memory update` y reiniciar las sesiones de agente abiertas. Claude Code y OpenCode pasan a modo skill en esa actualización (si `clio-memory` en el `PATH` es este binario; si no, se quedan por MCP): pierden su servidor MCP y ganan la regla de permiso (Claude Code) hasta que `setup --agents … --mode mcp` los devuelva a MCP.

Antes de cambiar a skill el modo por defecto de Codex, Gemini CLI o Antigravity, llenar la tabla de [La comprobación en cada agente](instalador.md#la-comprobación-en-cada-agente) en cada uno. El cambio se hace solo en `modes::default_mode` (`src/setup/modes.rs`), con su prueba.

### v0.10.1

Cierra lo que quedó pendiente de v0.10.0.

- **El agente nunca se queda esperando.** Un demonio que no contesta en 2 minutos (`CLIO_MEMORY_DAEMON_TIMEOUT`) es un error: esa llamada la atiende el proceso `mcp`, que vuelve a probar el demonio un minuto después y, si contesta, suelta su modelo.
- **Un guardado no frena a los demás agentes.** En el demonio, un guardado calcula solo su propio vector; el resto de la cola la calcula un solo hilo aparte, sin retener a nadie (los pendientes van del más nuevo al más viejo). En el demonio y en las sesiones de agente, el modelo ya no corre con el candado de escritor tomado (`run-jobs --model` y el `embed_queue` de Clio todavía sí).
- **El demonio dice lo que el agente necesita saber**: la nota del proyecto llega al registro del agente (`note`), `status` dice si guarda el modelo (`resident`) y una petición que falla por dentro se contesta con un error en vez de tumbarlo.
- **`status` no hace salir a un demonio anterior**; `daemon --status` y `doctor` dicen cuándo es de una versión anterior y, con `CLIO_MEMORY_NO_DAEMON=1`, que está `desactivado`. `setup`, `setup model` y `daemon --stop` avisan también cuando el demonio que detienen es de la versión anterior.
- **Ciclo de vida**: `--db memory.db` sin carpeta, un `exe` relativo, un demonio que no arranca (dice dónde está su `daemon.log`), el socket privado desde que se crea, un demonio tardío no recrea una carpeta borrada, una carpeta con nombre no UTF-8 y `uninstall` sin esperas de más.
- **Programas anfitriones**: `RemoteEmbedder` parte en varias peticiones un lote demasiado largo y explica mejor un rechazo del demonio.
- Los textos de los límites para el agente (`1 minute`) y los archivos temporales que deja un proceso muerto en `sleep/`.
- Después de etiquetar: correr `clio-memory update` (el `setup` final detiene el demonio de v0.10.0) y reiniciar las sesiones de agente abiertas.

### v0.10.0

- **Un solo proceso con el modelo.** `clio-memory mcp` ya no carga modelo ni base de datos: pasa cada llamada al **demonio**, un proceso por carpeta de datos que lanza el primer cliente y que se va a los 10 minutos sin uso. Con 5 sesiones, la memoria de los procesos baja de 2.480 MB a unos 560 MB (36 MB los `mcp` y unos 520 MB el demonio) y entre los agentes que atiende el demonio ya no hay guardados rechazados por el candado de escritor (la línea de comandos, Clio o el sueño todavía pueden tenerlo un momento). Ver [bench/sessions/results.md](../bench/sessions/results.md).
- `clio-memory daemon --status|--stop`, `CLIO_MEMORY_NO_DAEMON=1`, `CLIO_MEMORY_SOCK` y `CLIO_MEMORY_DAEMON_IDLE`. `setup` y `setup model` detienen el demonio en marcha; `doctor` lo menciona. Un socket es de una sola carpeta de datos.
- Después de fusionar y etiquetar: correr `clio-memory update` y **reiniciar las sesiones de agente abiertas** (las viejas siguen con su proceso de v0.9.x hasta cerrarse).

### v0.9.1

- **Sin telemetría.** ONNX Runtime nunca arranca con su telemetría encendida: el proceso se relanza con `ORT_DISABLE_TELEMETRY` puesta.
- **Ids purgados.** Un id purgado no se reutiliza nunca, y la importación acepta un id que renació después de la purga.
- **La purga borra el título y la categoría**, no solo el texto. El sueño y la importación limpian lo purgado antes, y `doctor` lo comprueba (`purged_scrubbed`).
- **`update`** usa el `install.sh` del último release, no el de `main`.
- **`recall`** encuentra una palabra que solo está en el título, y calcula el vector de la consulta una sola vez para todos los lugares.
- **El sueño corre cuando la memoria está inactiva**, a cualquier hora (el timer despierta cada 30 minutos). Las lecturas cuentan como uso, la fusión se hace como mucho una vez cada 20 horas (en Clio, que es quien une) y `doctor` da `FAIL` si lleva demasiado sin hacerse.

Después de fusionar y etiquetar: correr `clio-memory update`, reiniciar las sesiones de agente abiertas y, en Clio, llamar a `clio_memory::private_runtime()` al empezar `main` (si no, el Granite de Clio se rechaza y vuelve al modelo estático) y correr `clio memory setup sleep` para que el timer tome el horario nuevo.

## Qué hace cada trabajo

El workflow corre al empujar una etiqueta `v*`. Cada trabajo espera al anterior, así que si uno falla, los siguientes no corren.

1. **`version`**: compara la etiqueta con la versión de `Cargo.toml`.
2. **`check`**: llama a `ci.yml` (`workflow_call`) sobre el commit etiquetado. Son las mismas verificaciones de cualquier PR: `fmt`, `clippy -D warnings`, `test --all-features` en Ubuntu y macOS, `cargo deny`, `cargo audit`, `gitleaks` y `shellcheck install.sh`. En las etiquetas, `gitleaks` corre el binario de la CLI (v8.30.1, fijado por sha256) sobre todo el historial y respeta `.gitleaksignore`, porque `gitleaks-action` no escanea nada en un push de etiqueta sin commits nuevos.
3. **`build`**: compila con las features `model2vec,granite`. Cada binario sube como artefacto con el nombre de su asset.

   | Target | Runner | Cómo |
   |---|---|---|
   | `x86_64-unknown-linux-gnu` | `ubuntu-latest` | `cargo zigbuild` contra glibc 2.28 (`<target>.2.28`) |
   | `aarch64-unknown-linux-gnu` | `ubuntu-latest` | `cargo zigbuild` contra glibc 2.28 (`<target>.2.28`) |
   | `aarch64-apple-darwin` | `macos-latest` | `cargo build` |
   | `x86_64-apple-darwin` | `macos-latest` | `cargo build` (compilación cruzada) |
4. **`smoke`**: corre cada binario donde se puede y comprueba que `--version` dice `clio-memory <versión de la etiqueta>`.
   - `x86_64-unknown-linux-gnu` en `ubuntu-latest`, `aarch64-unknown-linux-gnu` en `ubuntu-24.04-arm` y `aarch64-apple-darwin` en `macos-latest`.
   - `x86_64-apple-darwin` solo si `arch -x86_64 true` funciona en el runner; si no, se salta y el resumen del trabajo lo dice. En esa plataforma solo se prueba `--version`, porque bajo Rosetta `install.sh` elegiría el binario de arm64.
   - En Linux comprueba también que el símbolo `GLIBC_` más alto (`objdump -T`) no pase de `GLIBC_2.28`.
   - Hace una instalación de prueba con `install.sh` sobre los binarios recién construidos (`CLIO_MEMORY_DOWNLOAD_URL=file://…`, `CLIO_MEMORY_VERSION`, `CLIO_MEMORY_SKIP_ATTESTATION=1` y `CLIO_MEMORY_HAND_OVER=0`, que instala sin correr `setup`) y corre `~/.local/bin/clio-memory --version`.
5. **`publish`**: copia `install.sh` del commit etiquetado, genera `SHA256SUMS` (de los binarios y de `install.sh`), firma la procedencia de los 4 binarios con `actions/attest-build-provenance` y crea el release con `gh release create "$TAG" clio-memory-* install.sh SHA256SUMS --generate-notes --verify-tag`, sin `--draft`. Es el único trabajo con `contents: write`, `id-token: write` y `attestations: write`; los demás solo leen. No usa secretos más allá del `GITHUB_TOKEN`.

Cada release lleva los 4 binarios (`clio-memory-x86_64-unknown-linux-gnu`, `clio-memory-aarch64-unknown-linux-gnu`, `clio-memory-aarch64-apple-darwin`, `clio-memory-x86_64-apple-darwin`), `install.sh` y `SHA256SUMS`.

## Si algo falla

- **Antes de `publish`:** no queda nada publicado. Se borra la etiqueta, se corrige y se etiqueta otra vez:

  ```sh
  git push --delete origin vX.Y.Z
  git tag -d vX.Y.Z
  ```

  Si la corrección es un commit nuevo, se vuelve a etiquetar ese commit con el mismo número.
- **En `publish`, antes de que exista el release** (falla la atestación o `gh`; `gh` borra su propio borrador si algo se corta): no queda nada publicado. Se borra la etiqueta y se vuelve a empujar la misma, como en el caso anterior.
- **En `publish`, después de crear el release:** el release es inmutable, así que no se corrige ni se borra. Se arregla con la siguiente versión (`vX.Y.Z+1`).

## Confianza en el binario, y su límite

- **Releases inmutables.** El repositorio debe tener activada la opción *immutable releases* de GitHub. Una vez publicado un release, ni sus assets ni su etiqueta se pueden cambiar ni borrar, así que el binario y las sumas de una versión quedan fijos. Para colar un binario falso habría que publicar una versión nueva, y eso exige escribir en el repositorio y pasar el workflow. GitHub, además, firma una atestación del release.
- **Sumas en el release.** `install.sh` baja el binario y `SHA256SUMS` de la misma versión y compara. Eso detecta un archivo dañado o cortado. Que el archivo sea legítimo lo garantiza la inmutabilidad, no la suma.
- **Atestaciones de procedencia.** El workflow firma cada binario con `actions/attest-build-provenance`, que lo liga al commit y al workflow que lo construyó. Si la máquina tiene `gh` con sesión y con `gh attestation` (2.49 o más nuevo), `install.sh` corre `gh attestation verify`: si falla, por la razón que sea (una atestación que no corresponde, o la red), la instalación se detiene y muestra debajo lo que dijo `gh`. Si `gh` no está, no tiene sesión o es más viejo que 2.49, sigue con una línea en gris que lo dice. Las descargas por https no aceptan una redirección que salga de https (`--proto-redir =https`).
- **El límite.** Sin un humano en medio, la confianza termina en la cuenta de GitHub de Iván y en el workflow. Quien controle eso puede publicar una versión. Las sumas escritas en el repositorio y fusionadas a mano habrían agregado una revisión humana, pero se eligió no tener ese paso.

## Configuración del repositorio de la que depende

### Immutable releases

Estado: **activado.** Verificado el 2026-11-15: `gh api repos/i-montes/clio-memory/immutable-releases` dice `"enabled": true` y v0.9.0 es inmutable.

Revisarlo (necesita permiso de administración):

```sh
gh api repos/i-montes/clio-memory/immutable-releases
# {"enabled":true,"enforced_by_owner":false}   <- activado (el estado de hoy)
# {"enabled":false,...}                         <- desactivado: volver a activarlo
```

Si alguna vez apareciera desactivado, se activa así (responde `204`):

```sh
gh api -X PUT repos/i-montes/clio-memory/immutable-releases
```

Desactivarlo sería `-X DELETE` sobre la misma ruta; no se debe hacer. Hay que mantenerlo activado: la inmutabilidad solo protege los releases publicados mientras lo está. `update` depende de ello, porque corre el `install.sh` del último release.

### Permisos de Actions

El workflow declara sus permisos en cada trabajo (`contents: write`, `id-token: write` y `attestations: write` solo en `publish`), así que no necesita que el permiso por defecto del repositorio sea de escritura. Hoy es de solo lectura, y así debe seguir:

```sh
gh api repos/i-montes/clio-memory/actions/permissions/workflow
# {"default_workflow_permissions":"read","can_approve_pull_request_reviews":false}
```

Lo que sí hace falta es que Actions esté habilitado y permita las acciones que usa el workflow (todas fijadas por SHA de commit, con su versión en un comentario).

## Verificación a mano

Con los archivos del release descargados en una carpeta:

```sh
sha256sum -c SHA256SUMS --ignore-missing
gh attestation verify clio-memory-x86_64-unknown-linux-gnu --repo i-montes/clio-memory
```

`--ignore-missing` evita que falle por los binarios de otras plataformas que no se bajaron. En macOS, `shasum -a 256 -c --ignore-missing SHA256SUMS` hace lo mismo que `sha256sum -c --ignore-missing`.
