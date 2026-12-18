# Qué toca el instalador en cada agente

clio-memory se conecta a seis agentes: Claude Code, OpenCode, Codex, Gemini CLI, Antigravity (el IDE y su CLI `agy`) y Claude Desktop (su chat y su pestaña Code). Esta página dice, agente por agente, qué archivos toca, qué comandos corre y qué deja como estaba. Todo sale del código de `src/setup/`; lo que no se pudo comprobar en una máquina real está marcado como «sin verificar».

Los comandos que lo hacen:

- `clio-memory setup` es el flujo completo: elige agentes, modelo y línea de instrucciones, y conecta, instala el modelo y el sueño. Es lo que `install.sh` lanza al terminar. Sus banderas están en [Modo sin terminal](#modo-sin-terminal).
- `clio-memory setup claude-code` conecta solo Claude Code, con el sueño.
- `clio-memory uninstall` y `clio-memory doctor` conocen a los seis agentes.

Cómo se baja e instala el binario (`install.sh`) está en [releases.md](releases.md). `clio-memory update` corre el `install.sh` del último release (`https://github.com/i-montes/clio-memory/releases/latest/download/install.sh`), no el de `main`: es el instalador de la misma versión que el binario que baja. La línea de `curl … | sh` de abajo sigue apuntando a `main`.

## En una tabla

| Agente | Se detecta por | Servidor MCP (solo en modo MCP) | Línea de instrucciones |
|---|---|---|---|
| Claude Code | `claude` en el `PATH`, o `CLIO_MEMORY_CLAUDE` tal como esté (no se comprueba que exista) | `claude mcp add --scope user clio-memory -- <bin> mcp` | `~/.claude/CLAUDE.md` |
| OpenCode | `opencode` en el `PATH`, o la carpeta `~/.config/opencode/` | se edita `~/.config/opencode/opencode.json` | `~/.config/opencode/clio-memory.md`, enlazado en `instructions` de `opencode.json` |
| Codex | `codex` en el `PATH` | `codex mcp add clio-memory -- <bin> mcp` | `~/.codex/AGENTS.md` (o `$CODEX_HOME/AGENTS.md`) |
| Gemini CLI | `gemini` en el `PATH` | `gemini mcp add -s user clio-memory <bin> mcp` | `~/.gemini/GEMINI.md` |
| Antigravity | `agy` o `antigravity` en el `PATH`, o la carpeta `~/.gemini/config/` | se edita `~/.gemini/config/mcp_config.json` | `~/.gemini/GEMINI.md` (la misma de Gemini CLI) |
| Claude Desktop | su carpeta: `%APPDATA%\Claude` (Windows), `~/Library/Application Support/Claude` (macOS), `~/.config/Claude` (Linux) | se edita `claude_desktop_config.json` en esa carpeta (se crea si falta) | `~/.claude/CLAUDE.md` (la misma de Claude Code; la lee su pestaña Code) |

`<bin>` es la ruta absoluta de este binario, y el servidor es siempre `<bin> mcp`. La skill va donde dice [la sección de la skill](#dónde-va-la-skill). El servidor solo se registra si el agente se conecta por MCP (ver [los dos modos](#los-dos-modos)). Detectar un agente nunca lo ejecuta: solo mira el `PATH` y esas carpetas. Si el programa existe pero falla, ese paso queda en ✖ con el motivo y los demás agentes siguen.

## Los dos modos

Cada agente se conecta por **skill** (sin servidor: el agente corre `clio-memory m …`, y cada orden pasa por el demonio) o por **MCP** (el servidor de la tabla). La skill se instala en los dos casos, y es la misma: usa las herramientas `memory_*` si existen y, si no, las órdenes.

| Agente | Modo por defecto | Lo que `setup` toca en modo skill | Lo que `setup` toca en modo MCP |
|---|---|---|---|
| Claude Code | skill | quita nuestro servidor (si lo había), anota el modo y agrega la regla `Bash(clio-memory m:*)` a `permissions.allow` de `~/.claude/settings.json` | el servidor; quita la regla y anota el modo |
| OpenCode | skill | quita nuestra entrada `mcp.clio-memory` de `opencode.json` y anota el modo | la entrada; anota el modo |
| Codex | MCP | quita nuestro servidor y anota el modo | el servidor; anota el modo |
| Gemini CLI | MCP | ídem | ídem |
| Antigravity | MCP | quita nuestra entrada de `mcp_config.json` y anota el modo | la entrada; anota el modo |
| Claude Desktop | MCP, siempre | — (su chat no corre órdenes: aunque se pida skill, queda por MCP) | la entrada; anota el modo |

En los dos modos, además, la skill y la línea de instrucciones (de `--instructions`) van como siempre.

- **Elegirlo:** `clio-memory setup --mode skill|mcp|auto` (`auto` es lo que se usa sin la bandera: el modo anotado de cada agente y, si no hay, el de la tabla). Por ejemplo, `clio-memory setup --agents codex --mode skill`. En una terminal, después de elegir los agentes, `setup` muestra cómo quedará cada uno y ofrece «Así», «Todos por skill» o «Todos por MCP»; sin terminal no pregunta. Una bandera `--mode` distinta de esas tres es un error de uso (código 2).
- **Dónde se anota:** `<datos>/agents.json` (`$CLIO_MEMORY_DATA`, o `~/.local/share/clio`, o la carpeta de `--db`), un objeto `{"claude-code": "skill", "codex": "mcp", …}` que se escribe entero, con permisos 0600, y solo si algo cambió. Volver a correr `setup` (también `update`) deja a cada agente como estaba. Si ese archivo no se puede leer, `setup` se niega a escribirlo encima, y las claves que no conoce se conservan.
- **La regla de Claude Code:** `Bash(clio-memory m:*)` es la única entrada que se agrega a `permissions.allow` (o se quita); cada otra clave de `settings.json` se queda en su sitio. Si el archivo no existe, se crea con la regla (al quitar, no se crea nada). Si no es JSON, se rechaza antes de escribir y solo importa en el modo skill: por MCP, ese archivo no se mira.
- **Un servidor ajeno** llamado `clio-memory` no se quita al pasar a skill sin la misma pregunta de siempre (o `--replace`).
- **`update`:** corre `setup --yes`, así que renueva la línea de instrucciones de una versión anterior, y a un agente que no tenía modo anotado le da el de su defecto: en la actualización a v0.11.0, Claude Code y OpenCode pasan a skill y pierden su servidor MCP. Salvo si `clio-memory` no está en el `PATH` o el que está primero no es este binario (la skill corre `clio-memory m` a secas): entonces el defecto se queda en MCP, y el paso dice por qué y qué hacer (agregar la carpeta al `PATH` y correr `clio-memory setup --mode skill`). Un `--mode skill` elegido, o anotado, se respeta, y `doctor` dice qué falta. Reinicia las sesiones de agente abiertas.
- **Quién puede correr qué:** un agente solo corre `clio-memory m …`. Las órdenes de la persona (`purge`, `promote`, `archive`, `revert`, `feedback`, `import`, `import-memories --origin user`, `remember` sin `--actor`, `uninstall --data`) se niegan con código 1 cuando las corre un agente, salvo con `CLIO_MEMORY_AS_PERSON=1`. Es un seguro contra el accidente, no una barrera. Los códigos de `m` son 0 (contestó), 1 (la herramienta se negó) y 2 (orden mal escrita).
- **Sandbox:** un agente cuya shell corre en un sandbox (Codex por defecto) puede no alcanzar el socket del demonio ni la carpeta de datos; si es así, se queda por MCP.

## Lo que no toca

- Otros servidores MCP, otras skills, otras reglas de `permissions.allow` y otras líneas de tus archivos de instrucciones.
- Un servidor o una skill llamados `clio-memory` que **no** son los nuestros: antes de cambiarlos pregunta («Codex ya tiene un servidor MCP llamado clio-memory. ¿Reemplazarlo?»), y con un no (o sin terminal para contestar) no escribe nada para ese agente. `--replace` los reemplaza sin preguntar.
- Lo que no se pueda leer: si el estado de un agente no se puede comprobar (su programa falla), su skill se deja como está.
- La memoria (`memory.db`) y los modelos, salvo que se lo pidas a `uninstall`.

Qué es «nuestro»:

- **Servidor MCP.** Es nuestro el que corre un binario llamado `clio-memory` con el único argumento `mcp`. Si ese binario es este, está al día. Si es otro (por ejemplo `~/.cargo/bin/clio-memory`, de una instalación vieja), se re-apunta a este sin preguntar. Si está desactivado (`"enabled": false`, o `"disabled": true`), se vuelve a escribir activado. Cualquier otra cosa llamada `clio-memory` es ajena.
- **Skill.** Es nuestra la que coincide, por sha256, con la de esta versión o con una publicada antes (la de v0.2.0, la de v0.4.0, la de v0.5.0, la de v0.6.0 y la de v0.7.0 a v0.10.1): se actualiza o se mueve. Cualquier otra, incluida una que hayas editado, es ajena.
- **Claude Code.** Solo cuenta el alcance de usuario (`--scope user`). Una entrada `clio-memory` en el alcance local o de proyecto se lee como «no hay».

Correrlo otra vez conserva lo elegido. Sin preguntas (con `--yes` o sin terminal) y sin banderas, se quedan los agentes que ya estaban conectados y siguen instalados (uno que no lo estaba se conecta con `--agents`, y `setup` lo dice; uno que desinstalaste se salta aunque quede su configuración), el modelo que hay (si no había ninguno, no se baja nada) y las líneas de instrucciones como estaban (salvo la de una versión anterior, que se renueva). Cada paso dice «ya está» y no reescribe lo que ya está bien.

## Por agente

### Claude Code

- `claude mcp get clio-memory` para ver qué hay. En modo MCP, si hay algo nuestro con otra ruta, o algo ajeno que aceptaste reemplazar, corre `claude mcp remove --scope user clio-memory` y luego `claude mcp add --scope user clio-memory -- <bin> mcp`. En modo skill no se agrega ningún servidor: si había uno nuestro (o uno ajeno que aceptaste reemplazar), sale con `claude mcp remove --scope user clio-memory`.
- La línea va al final de `~/.claude/CLAUDE.md`.
- En los dos modos, `setup` pone un hook de inicio de sesión en `hooks.SessionStart` de `~/.claude/settings.json`: `"<bin>" m --agent claude-code context --hook`, con el matcher `startup|resume|clear|compact`. Así cada sesión, también al reanudar, limpiar o compactar, empieza con lo que da `memory_context`, sin que el agente tenga que pedirlo. Con `--hook`, si la memoria no se puede leer (por ejemplo, porque aún no existe), no dice nada y no falla. Si el hook apunta a otro binario, se cambia; los hooks ajenos no se tocan. Si `settings.json` no se puede leer, la conexión sigue y el paso lo dice; `doctor` marca ✖ mientras falte el hook. Al desconectar Claude Code (o con `uninstall`) se quita, y con él un `SessionStart` o un `hooks` que queden vacíos.
- En modo skill (el de por defecto), en vez del servidor se agrega la regla `Bash(clio-memory m:*)` a `permissions.allow` de `~/.claude/settings.json`, para que Claude Code corra `clio-memory m …` sin pedir permiso; ver [los dos modos](#los-dos-modos).
- Antes de nada, `setup claude-code` corre `claude --version`: sin `claude` no escribe nada, ni siquiera la skill. Con `CLIO_MEMORY_CLAUDE=/ruta/a/claude` usa ese programa en vez del del `PATH`.
- `setup claude-code` pregunta si añade la línea, salvo que ya esté o que le des `--claude-md` (sí) o `--no-claude-md` (no).
- Sin verificar contra el programa real: el formato de `claude mcp get` se leyó del binario de Claude Code 2.1.311 (2026-11-05), y no se registró nada en el Claude Code de la máquina.

### OpenCode

OpenCode no tiene un comando para registrar un MCP, así que se edita su configuración.

- Archivo: `~/.config/opencode/opencode.json`; si solo existe `opencode.jsonc`, ese.
- Entrada: `mcp.clio-memory = {"type": "local", "command": ["<bin>", "mcp"], "enabled": true}`. El comando es un arreglo, así que una ruta con espacios no se parte.
- La línea **no** va en un `AGENTS.md`. Según su documentación, OpenCode solo lee `~/.claude/CLAUDE.md` si no existe `~/.config/opencode/AGENTS.md`, y crearlo taparía lo que ya tengas. Por eso la línea va sola en `~/.config/opencode/clio-memory.md`, y la ruta de ese archivo se agrega al arreglo `instructions` de `opencode.json` (se suma a lo que ya hubiera; no hay una segunda clave `instructions`). Al desconectar, salen las dos cosas.
- Sin verificar: si OpenCode 2 sigue leyendo `opencode.json` y `instructions` como su documentación.

### Codex

- `codex mcp get clio-memory --json` para ver qué hay, y `codex mcp add clio-memory -- <bin> mcp` para registrarlo (`codex mcp remove clio-memory` para quitarlo). Es Codex quien escribe su `config.toml`; el instalador no lo toca. Se le pasa `CODEX_HOME` tal como esté en tu entorno.
- La línea va en `AGENTS.md` dentro de `CODEX_HOME` (o `~/.codex`). Si existe un `AGENTS.override.md` no vacío, va en ese, porque Codex lee el override en vez de `AGENTS.md`. Al quitarla, sale de los dos archivos.
- Verificado el 2026-11-05 con codex-cli 0.159.2: `codex mcp add` registra en el alcance global (de usuario), y `get --json`, `remove` y el error de un servidor que no existe se comportan como el código espera.

### Gemini CLI

- El estado se lee de `~/.gemini/settings.json` (`mcpServers.clio-memory`). Para registrarlo corre `gemini mcp add -s user clio-memory <bin> mcp`, y para quitarlo `gemini mcp remove -s user clio-memory`.
- La línea va en `~/.gemini/GEMINI.md`.
- Sin verificar: no se corrió `gemini mcp add` contra el programa real. Los comandos siguen su documentación.

### Antigravity

- Archivo: `~/.gemini/config/mcp_config.json`. Entrada: `mcpServers.clio-memory = {"command": "<bin>", "args": ["mcp"]}`. Un archivo vacío (0 bytes, como el que hay en la máquina donde se probó) cuenta como `{}`.
- La línea va en `~/.gemini/GEMINI.md`, el mismo archivo de Gemini CLI. Se escribe una vez, y al desconectar uno de los dos la línea se queda mientras el otro siga conectado.
- Sin verificar: la ruta de `mcp_config.json` y la de la skill salen de la documentación; `agy` no está instalado en la máquina donde se probó.

### Claude Desktop

- Archivo: `claude_desktop_config.json` en la carpeta de la app (tabla de arriba). Entrada: `mcpServers.clio-memory = {"command": "<bin>", "args": ["mcp"]}`. La app crea la carpeta al abrirse la primera vez, pero el archivo solo cuando alguien configura un servidor: `setup` lo crea si falta y no toca nada más de lo que haya.
- Lo leen el chat y la pestaña Code (que es Claude Code y lee también `~/.claude/skills` y `~/.claude/CLAUDE.md`), y solo al arrancar: el paso dice que hay que reiniciar Claude Desktop.
- Cowork no lee la skill del disco, solo las de la cuenta de claude.ai: para que la use, hay que subirla en Customize → Skills. La documentación no dice si Cowork usa los servidores MCP locales.
- Sin verificar: no se probó en una máquina con Claude Desktop. Un informe no oficial dice que la versión de la Microsoft Store lee una copia aparte de `%APPDATA%`; ahí la entrada no se vería.

## Archivos de otros programas

Los JSON que se editan (`opencode.json`, `mcp_config.json`) se tratan con cuidado:

- Se lee el archivo entero, se cambia solo la entrada `clio-memory` y se escribe de vuelta en un archivo temporal de la misma carpeta que luego se renombra, así que nunca queda a medias.
- Las demás claves y servidores quedan iguales y en el mismo orden. Lo que sí cambia es el formato: el archivo se reescribe con sangría de 2 espacios y un salto de línea al final.
- Conserva los permisos del archivo, y si es un enlace simbólico (un repositorio de dotfiles) se edita donde vive. Uno nuevo queda en modo 0600.
- Si no cambia nada, no se escribe.
- Un archivo con comentarios o con comas de más no es JSON: se rechaza antes de escribir nada y te dice que lo edites a mano. Un archivo cuya raíz, o cuya tabla `mcp`/`mcpServers`, no es un objeto, también se rechaza («no se tocó»).
- Al desconectar se quita solo nuestra clave, y la tabla (`mcp`, `mcpServers`) si queda vacía.

Los archivos de instrucciones (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`) solo reciben una línea al final, y al quitarla solo salen las líneas iguales a la nuestra, sin contar los espacios de los bordes. Cada otro byte queda como estaba, y el archivo conserva sus permisos. Si al quitarla el archivo queda vacío (o solo con líneas en blanco), se borra: lo más probable es que lo haya creado `setup`. Si es un enlace simbólico, el enlace se queda y lo que apunta queda vacío.

La línea, igual para todos los agentes:

```
- Mi memoria principal es clio-memory: úsala según la skill clio-memory.
```

La de las versiones anteriores a v0.11.0 (`… clio-memory (MCP): …`) también es nuestra: cuando `setup` agrega la línea, pone esta en el lugar de aquella (nunca las dos), y al desconectar se quita cualquiera de ellas.

## Dónde va la skill

Los agentes comparten carpetas de skills: OpenCode lee las de Claude Code y `~/.agents/skills`, y Codex y Gemini CLI comparten esta última. Una copia por agente le mostraría la skill dos veces a alguno, así que el instalador pone la menor cantidad de copias que cubra a todos los agentes conectados, y las mueve cuando cambian.

La skill es una sola, igual para todos los agentes (`skill/SKILL.md`). Las carpetas, y quién lee cada una:

| Carpeta | La leen |
|---|---|
| `~/.claude/skills/clio-memory/` | Claude Code, OpenCode, Claude Desktop (su pestaña Code) |
| `~/.config/opencode/skills/clio-memory/` | OpenCode |
| `~/.agents/skills/clio-memory/` | OpenCode, Codex, Gemini CLI |
| `~/.gemini/config/skills/clio-memory/` | Antigravity |

De los conjuntos de carpetas que cubren a todos, se elige el que deja a menos agentes con dos copias, luego el de menos carpetas, luego el que leen menos agentes en total, y al final el primero en el orden de la tabla. Con eso:

| Agentes conectados | Carpetas con la skill |
|---|---|
| Claude Code | `~/.claude/skills` |
| OpenCode | `~/.config/opencode/skills` |
| Claude Code y OpenCode | `~/.claude/skills` |
| Codex y Gemini CLI | `~/.agents/skills` |
| Claude Code, OpenCode y Codex | `~/.claude/skills` y `~/.agents/skills` |
| Gemini CLI y Antigravity | `~/.agents/skills` y `~/.gemini/config/skills` |
| Los seis | `~/.claude/skills`, `~/.agents/skills` y `~/.gemini/config/skills` |

Codex y Gemini CLI solos van a `~/.agents/skills`, y Antigravity solo a `~/.gemini/config/skills`. Gemini CLI también lee `~/.gemini/skills` según su documentación, pero el instalador nunca escribe ahí: lo cubre con `~/.agents/skills` para no repetir la skill.

**El caso sin salida.** Claude Code solo lee `~/.claude/skills` y Codex (o Gemini CLI) solo `~/.agents/skills`, pero OpenCode lee las dos. Si conectas Claude Code, OpenCode y Codex (o Gemini CLI), OpenCode ve dos copias. Son el mismo archivo, con el mismo nombre y contenido, y no se toca la configuración de OpenCode para que deje de leer alguna. Sin verificar: no se probó cómo reacciona OpenCode a las dos copias; si alguna vez da un error, quita una de las dos conexiones, o la copia que sobra.

Al quitar un agente, la skill se retira de las carpetas que ya no hacen falta, pero solo si es la nuestra. Una skill ajena en una carpeta que no se usa se deja en paz. Si esa carpeta sí hace falta, no se sobrescribe sin tu sí o `--replace`: el paso queda en ✖ diciendo en qué ruta está.

Sin verificar: que cada agente lea de verdad esas carpetas. Las rutas salen de la documentación oficial de cada uno, revisada el 2026-11-05, y no de ejecutar los agentes.

## El sueño

Al conectar al menos un agente, también se instala el timer del [sueño](../README.md#el-sueño): en Linux, `~/.config/systemd/user/clio-memory-sleep.service` y `.timer`, activados con `systemctl --user daemon-reload` y `systemctl --user enable --now clio-memory-sleep.timer`; en macOS, `~/Library/LaunchAgents/com.clio-memory.sleep.plist`, cargado con `launchctl`. Si el sueño ya es de un `clio-memory` anterior, se re-apunta a este binario. Si es de otro programa (el de Clio, por ejemplo), se deja como está y el paso lo dice; `clio-memory setup sleep` lo reemplaza. Si el sistema no tiene un administrador de servicios de usuario, ese paso queda en ✖ y lo demás se instala igual.

## La nube

Es opcional. clio-memory puede guardar una copia de tu memoria en **tu propia cuenta de Cloudflare**: un Worker y una base D1 que `setup` crea con tu sesión de Wrangler. No hay ningún servicio del proyecto en medio: la base, su dirección y su clave son tuyas, y nadie más las tiene. La memoria de tu equipo sigue siendo la principal; la nube es una copia que se pone al día sola. Sin internet todo funciona igual, y lo pendiente sube cuando vuelve la conexión.

En esta versión **escribe un solo equipo**. Otro equipo puede traer la memoria de la nube y tomar el relevo, pero dos equipos no pueden escribir a la vez: eso llega en una versión próxima.

### La pregunta

`clio-memory setup` y `clio-memory update`, en una terminal, preguntan una sola vez (por defecto, no):

> ¿Guardar tu memoria también en Cloudflare? Se crea un Worker y una base D1 en tu cuenta. Todo lo que hay en la memoria (también lo que espera revisión) queda allí legible, y lo que purgues sigue recuperable desde tu cuenta hasta 30 días (7 en el plan gratis).
>
> - Sí, crear mi nube en Cloudflare (es mi primer equipo)
> - Conectar a la nube que ya tengo en otro equipo
> - No, la memoria se queda solo en este equipo

Si hay `wrangler` en el `PATH` y ya tiene sesión de Cloudflare (solo se mira con `wrangler whoami`, sin abrir el navegador; antes sale «Buscando tu sesión de Cloudflare…»), la primera opción es «Sí, con mi cuenta de Cloudflare (usa la nube que ya tengo ahí, o crea una)». Si la cuenta ya tiene la nube de otro equipo, este se une a ella con su propia llave, sin código de enlace ([Unir otro equipo con Wrangler](#unir-otro-equipo-con-wrangler)). Si la cuenta no tiene la nube, pregunta si crearla allí o usar el código de enlace.

«Conectar» explica cómo sacar el código de enlace en el otro equipo (`clio-memory cloud link`), lo pide y sigue como en [Unir otro equipo](#unir-otro-equipo).

Es la única pregunta que también sale con `--yes` (así corre `update` a `setup`), siempre que haya terminal. Sin terminal no se pregunta nunca. `clio update` cuenta las preguntas sin responder con `clio-memory setup --pending` y las hace con `clio-memory setup --ask`, solo en una terminal; `clio-memory setup cloud --ask` pregunta únicamente esta. Clio la hace en su propia pantalla con `clio-memory setup --ask --protocol jsonl` ([protocolo-setup.md](protocolo-setup.md)). Después de un no, no vuelve a salir; `clio-memory setup cloud` conecta la nube cuando quieras. La respuesta queda en `<datos>/cloud.json`.

### Los pasos

Con «Sí, crear», o con `clio-memory setup cloud`, cada paso sale con ✔ o ✖ y su motivo. Si uno falla, volver a correrlo sigue donde quedó.

Antes de tocar la red, mira todo lo que subiría: cada versión de cada memoria y los motivos de las operaciones y decisiones que la tocaron, con la misma regla que la restauración. Si algo de eso parece hoy una clave o un token, dice cuántas memorias y cuáles y pregunta «¿Subir la memoria igual?» (por defecto, no). Con un no, no se crea nada: purga esas memorias (`clio-memory purge ID`) y vuelve a correrlo. Si lo que parece un secreto está en el motivo de una operación, lo dice aparte: la purga no vacía ese motivo, y subiría igual.

1. **Wrangler.** Usa `wrangler` del `PATH`; si no está, `npx --yes wrangler@4`. Si no hay ninguno, dice cómo instalar Node.js, y el resto de `setup` sigue.
2. **Sesión.** `wrangler whoami`. Sin sesión, corre `wrangler login`, que abre el navegador para entrar a tu cuenta. En una máquina sin navegador, pon `CLOUDFLARE_API_TOKEN` (un token de la API de tu cuenta) antes de correrlo. Si la sesión ve más de una cuenta de Cloudflare, las lista y pregunta en cuál va la nube (por su número); sin respuesta no se crea nada. Todo lo que sigue corre en esa cuenta (`CLOUDFLARE_ACCOUNT_ID`). Con `CLOUDFLARE_ACCOUNT_ID` ya puesto no pregunta. La cuenta elegida queda en `cloud.json` (`account`): cuando `setup` o `update` vuelven a desplegar el Worker, lo hacen en esa cuenta sin preguntar.
3. **Nombre del equipo.** No se pregunta: es el nombre de red de la máquina, limpio como las firmas (`a-z`, `0-9`, `-`). Si otro equipo de la nube ya se llama así, se le agrega `-2`, `-3`… Ese nombre queda en cada operación y cada memoria que suba.
4. **Base.** Crea la base D1 `clio-memory`, o usa la que ya existe, y le aplica su esquema. Antes de escribir nada en una que ya existe, lee su última operación: solo la usa si su registro es el comienzo del de este equipo (el nombre de un equipo no basta: otra máquina puede llamarse igual). Una que tiene operaciones y es de un equipo ya conectado tiene que nombrarlo como el que escribe; sin `cloud.json`, una vacía vale si no nombra a nadie o nombra a este equipo (así `setup cloud` después de `--remove` vuelve a usar la suya); con él, una vacía que no nombra a nadie puede ser de otra cuenta, y el paso pide `clio-memory setup cloud --remove` y luego `clio-memory setup cloud`. Si no, no despliega nada, y cuando no queda otra orden dice cómo borrar esa nube a mano (`wrangler delete --name clio-memory` y `wrangler d1 delete clio-memory`; se pierde lo que guarda).
5. **Worker.** Despliega el Worker `clio-memory` desde una carpeta temporal privada y le guarda la clave como secreto. La clave son 32 bytes al azar. Nunca se imprime, y llega a `wrangler` y a `curl` por la entrada estándar.
6. **Nube.** Comprueba que el Worker responde y guarda `<datos>/cloud.json`. Si nadie escribe todavía en esa nube, este equipo pasa a ser el que escribe (si otro equipo se adelantó, no se la quita, este no queda conectado a ella, y el mensaje lleva a restaurar). Conectar a otra nube (otra dirección u otra clave) empieza de cero lo que se sabía de las subidas: la primera sube todo. Si una subida se había parado (la clave no valía, otro equipo escribía) y ahora la nube responde como de este equipo, las subidas vuelven.
7. **Primera subida.** Sube toda la memoria y compara la última operación de la nube con la de este equipo.

Si la base ya guarda la memoria de otro equipo y este no tiene `cloud.json`, no se sube nada: este equipo se une a esa nube con su propia llave ([Unir otro equipo con Wrangler](#unir-otro-equipo-con-wrangler)). Con un `cloud.json` de otra nube, se niega.

### Qué se crea en tu cuenta

- Un **Worker** `clio-memory`, en `https://clio-memory.<tu-subdominio>.workers.dev`. Cada petición tiene que traer la clave; sin el secreto puesto, el Worker lo niega todo.
- Una **base D1** `clio-memory`, con las mismas tablas de la memoria (`memories`, `operations`, `scopes`, `actors`, `decisions`, `pins`, `relations`…). Tiene además `devices` (los equipos y cuál escribe), `device_keys` (el sha256 de la llave propia de cada equipo que se unió con Wrangler, y su nombre; nunca la llave), `meta` (las versiones, y la dirección y la versión del Worker que anota cada despliegue) y `staged` (una tabla grande a medio subir). Cada operación y cada memoria dicen qué equipo las subió (`device`), además del agente y la sesión que ya llevaban. Cada fila guarda también el registro tal como llegó (`record`), que es lo que vuelve al restaurar. Una fecha que pasa de ±2^53 queda en su columna como texto con todas sus cifras.
- El **secreto** `CLIO_TOKEN` del Worker: la clave. El Worker acepta esa clave o la llave propia de un equipo cuyo sha256 esté en `device_keys`. Un equipo que se unió con su llave nunca la pone como `CLIO_TOKEN`: al volver a desplegar, deja el secreto como estaba.

Nada de esto lleva datos de una cuenta concreta: todo sale de tu sesión de Wrangler. **Cabe en el plan gratis** de Workers y D1: una memoria de cientos de recuerdos pesa unos pocos MB, y cada subida son unas pocas peticiones con lo que cambió.

En esta máquina quedan `cloud.json` (la dirección, la clave y el nombre del equipo; 0600, como `memory.db`), `cloud-state.json` (cómo fue la última subida) y `cloud.lock`, en la carpeta de la memoria.

### Qué queda legible

**Todo.** D1 guarda la memoria en claro, sin cifrar: quien entre a tu cuenta de Cloudflare la lee con SQL. Sube el registro entero, también lo que está en cuarentena o espera revisión, porque es la copia. No suben los vectores (se recalculan), la cola de trabajos, la cuota ni el uso.

Una purga también llega a la nube. El Worker borra la fila de la memoria y vacía sus textos en cada operación que la tocó, con la misma regla del motor. Pero D1 tiene *Time Travel*: guarda la historia de la base 30 días (7 en el plan gratis). Lo purgado se puede recuperar desde tu cuenta durante ese plazo.

El motivo de una operación (`purge --reason`, por ejemplo) no se vacía con la purga, ni aquí ni en la nube. No pongas en un motivo lo que quieres borrar: en la nube solo se borra a mano, en D1.

### Cuándo sube

- **El demonio**, 5 s después de contestar una llamada, en un hilo aparte. Nunca retrasa una respuesta.
- **`clio-memory m` y `mcp` sin demonio, y las órdenes de la persona** (`remember`, `purge`, `promote`…), antes de salir, con 10 s de tope. Si falla, queda anotado y la orden termina bien igual.
- **`purge`** espera su subida y dice si se purgó también en la nube, si se purgará al volver la conexión o, si otra subida está en curso, con la próxima.
- **El sueño**, al empezar (también cuando se salta) y al terminar. Así sube lo que escribió Clio y lo que quedó pendiente sin red, a más tardar en media hora.
- **`clio-memory cloud sync`**, a mano.

Sin el timer del sueño, solo sube al usar la memoria. `doctor` lo dice.

### Las órdenes

```sh
clio-memory setup cloud            # menú: crear la nube o unir este equipo a la de otro (o sigue donde quedó)
clio-memory setup cloud --check    # si el Worker responde, su versión y qué equipo escribe
clio-memory setup cloud --remove   # desconecta este equipo (espera a la subida en curso); no borra nada en Cloudflare
clio-memory setup cloud --url URL --token-stdin   # conecta a un Worker que ya existe, sin Wrangler
clio-memory setup cloud --restore  # trae la memoria de la nube a este equipo (aparta la que tenga)
clio-memory cloud link             # el código de enlace, para llevarlo a otro equipo
clio-memory cloud status           # conectada o no, última subida, lo pendiente, el último error
clio-memory cloud sync             # una subida ahora
```

Todas son órdenes de la persona: un agente recibe un no, salvo en `cloud sync`. `--allow-http` acepta una dirección `http` junto a `--url` o `--restore`; es para pruebas.

### La clave y su límite

`cloud.json` tiene la misma protección que `memory.db`: 0600, de tu usuario. `curl` corre sin leer tu `~/.curlrc` (`-q`), así que nada de ahí puede escribir la clave en otro sitio. Un agente con una shell libre como tu usuario ya puede leer y reescribir la memoria local. Con la clave puede además leer y escribir la copia de la nube, y el Worker no repite las reglas del motor (cuota, detector de secretos, cuarentena): solo comprueba la forma, el orden y que la historia siga. Los agentes en jaula (Clio) o en un sandbox no alcanzan esa carpeta. Que estas órdenes sean de la persona evita el accidente, no el ataque. El código del Worker es público: su única defensa es la clave.

### El código de enlace

`clio-memory cloud link` muestra en tu terminal una sola cadena con la dirección del Worker y la clave: `<url>#<clave>`. Quien la tenga puede leer y escribir tu memoria en la nube: llévala tú, no la pegues en un chat. Sin terminal no se muestra (`--force` la imprime igual). La clave no va en la bóveda de Clio, porque tienes que poder verla para llevarla a otro equipo.

### Unir otro equipo

En el equipo que ya tiene la nube, `clio-memory cloud link` da el código. En el otro, con clio-memory instalado:

```sh
clio-memory setup cloud
```

Un equipo sin nube ve un menú: «Sí, crear mi nube en Cloudflare» o «Conectar a la nube que ya tengo en otro equipo». La segunda pide el código y hace lo mismo que `clio-memory setup cloud --restore`.

Pide el código de enlace (sin eco en una terminal; si no, lee la primera línea de la entrada estándar), baja la memoria entera y la restaura. Una nube que manda páginas sin fin (vacías, o más allá de lo que dijo tener) se corta con un error sin escribir nada. No necesita Wrangler. Si este equipo ya tiene memoria (o quedaron `memory.db-wal` o `memory.db-shm` sueltos), pregunta si apartarla (por defecto, sí): `memory.db` y su registro van a `antes-de-unir/<momento>/` en la carpeta de datos, sin borrarse, y solo después de que la memoria de la nube ya bajó. Lo apartado no se junta con la nube. El demonio de la carpeta se detiene solo antes de escribir; la próxima llamada de un agente lo arranca. Este equipo toma el nombre de la máquina; si es el mismo del que escribe en la nube, le agrega `-2`. Los vectores se recalculan después; mientras tanto, la búsqueda es por texto.

### Unir otro equipo con Wrangler

Si este equipo tiene `wrangler` con sesión en la cuenta de Cloudflare donde está la nube, no hace falta el código de enlace. «Sí, con mi cuenta de Cloudflare» (o `clio-memory setup cloud`) encuentra la base `clio-memory` y:

1. Le da a este equipo **su propia llave**: 32 bytes al azar, de los que en la base solo queda su sha256 (`device_keys`), con el nombre del equipo (otro equipo con ese nombre: `-2`, `-3`…). La llave nunca va en un argumento ni en la base; el `CLIO_TOKEN` del Worker no se toca.
2. Si el Worker es anterior a la versión 2 (o su despliegue no anotó su dirección), lo despliega otra vez con el código de este binario, sin poner el secreto. Una colmena anterior se actualiza así solo si este binario la trae; si no, el paso manda al código de enlace. Si la nube es de una versión más nueva que este clio-memory, no toca nada y pide actualizarlo.
3. Espera a que la nube acepte la llave y sigue igual que con el código: trae la memoria (como arriba) o, en la colmena, sube la de este equipo.

`setup cloud --remove` no borra esa llave en la nube: sigue valiendo, y lo dice. Por ahora no hay una orden para revocarla; se borra a mano su fila en `device_keys`.

**Lo que parece un secreto.** `import` rechaza el archivo entero si algo parece un secreto, y esa regla no se afloja. Si la nube tiene memorias así (guardadas antes del detector de hoy), la restauración las nombra y pregunta si restaurar sin ellas. Por defecto no: cancela sin escribir nada. Sin ellas quiere decir que llegan purgadas, y su purga sube a la nube cuando este equipo pase a escribir. Si el secreto estaba en el motivo de una operación, ese texto sigue en el registro de la nube aunque la memoria se purgue. La restauración lo dice, y solo se borra a mano en D1.

**Tomar el relevo.** Al final pregunta si este equipo pasa a ser el que escribe (por defecto, no).

- Con un sí, este equipo sube desde ahora y el otro deja de subir. Justo antes, vuelve a mirar la nube: si el otro equipo escribió mientras restaurabas, no toma el relevo. Una subida de este equipo que vio al otro escribiendo antes del relevo no lo deja parado.
- Con un no, el otro equipo sigue escribiendo. Este tiene la copia, pero lo suyo no sube.

Si el relevo no se pudo tomar (el otro escribió, o falló la conexión), este equipo queda conectado sin poder subir. La salida es restaurar otra vez: `clio-memory setup cloud --restore`, que aparta la memoria de aquí.

### Cuando otro equipo escribe

Si otro equipo tomó el relevo, el de aquí sigue funcionando en local, pero lo suyo ya no sube. Cada respuesta de escritura de `clio-memory m` lleva un aviso, y `doctor` lo explica. La vuelta es `clio-memory setup cloud --restore` con el código del otro equipo: lo de aquí queda apartado en `antes-de-unir/`, no se mezcla con lo restaurado. Mezclar llega con la colmena.

Lo que la nube dice (el nombre del equipo que escribe, un error) se muestra limpio y corto: sin caracteres de control y con 64 caracteres como mucho. Una nube que dice tener más operaciones que este equipo, o operaciones sin su marca, no se cree: las subidas se paran, `purge` dice que la nube no aceptó el cambio y `doctor` que la historia de la nube no es la de este equipo.

### Actualizar el Worker

El binario sabe qué versión del Worker trae. Si la desplegada es más vieja, `update` en una terminal la vuelve a desplegar, con la misma clave; también una de otro protocolo, que a las subidas les dice que no. Sin terminal, `doctor` lo dice. Antes de desplegar, comprueba que la base de tu cuenta es la de este equipo (su registro es el comienzo del de aquí y la nombra como el que escribe); si no, no toca nada. Una subida parada porque la nube hablaba otro protocolo vuelve a intentarlo con el binario nuevo.

### Desconectar y borrar

`clio-memory setup cloud --remove` desconecta este equipo: borra `cloud.json` y `cloud-state.json`, y la próxima vez `setup` vuelve a preguntar. Una subida que estaba en curso no escribe nada después. No borra nada en Cloudflare: si no lo borras, `setup cloud` vuelve a usar esa nube. Muestra las órdenes que lo hacen, para que las corras tú:

```sh
wrangler delete --name clio-memory
wrangler d1 delete clio-memory
```

Borrar la base no tiene vuelta, salvo lo que guarde el *Time Travel* durante su plazo.

## `clio-memory doctor`

Después de sus comprobaciones de siempre, `doctor` agrega una línea por cada agente que encuentra en la máquina, con las mismas reglas de detección de la tabla:

```
ok   agente claude-code: conectado (skill)
ok   agente codex: conectado (MCP)
--   agente gemini: no conectado
FAIL agente opencode: el MCP apunta a /home/tú/.cargo/bin/clio-memory
```

- `ok`, con `conectado (MCP)`: el servidor MCP es de este binario y la skill de esta versión está en una carpeta que ese agente lee.
- `ok`, con `conectado (skill)`: el agente está anotado por skill en `agents.json`; se comprueba su modo, no un servidor: que `clio-memory` esté en el `PATH`, que sea este binario y que el agente vea la skill.
- `--`: el agente está, pero la memoria no está conectada. No cuenta como fallo. También sale `--`, con el motivo (`no se pudo leer su estado: …`), cuando el estado del agente no se puede leer y el agente no ve nuestra skill: lo más probable es que nunca se haya conectado.
- `FAIL`, con el motivo:
  - `el MCP apunta a <ruta>` (otra instalación);
  - `el MCP está desactivado`;
  - `otro servidor MCP se llama clio-memory: …`;
  - por skill: `por skill, pero «clio-memory» no está en el PATH (agrega <carpeta del binario> al PATH)`, `por skill, pero` otro `clio-memory` va antes en el `PATH`, o `por skill, pero no ve la skill (clio-memory setup la repone)`;
  - `skill ajena en <ruta>`, `skill desactualizada en <ruta>` o `falta la skill`;
  - el error al leer el estado, si el agente ve nuestra skill (estaba conectado y ya no se puede comprobar).

Antes de las líneas de los agentes, si otro `clio-memory` va antes que este en el `PATH` (por ejemplo, uno viejo de `cargo install` en `~/.cargo/bin`), `doctor` lo dice en una línea `--` («al escribir `clio-memory` corre <ruta>, no este (<ruta>): si es de `cargo install`, quítalo con `cargo uninstall clio-memory`»). No cuenta como fallo. `setup`, al terminar, lo quita si es una copia de `cargo install` de este crate: está en `<raíz>/bin/clio-memory` y `<raíz>/.crates2.json` la registra como `clio-memory`. Lo hace con `cargo uninstall --root <raíz> clio-memory`, para que los registros de cargo queden bien, y lo dice («Quité <ruta>, …»). Si no es de cargo, no hay `cargo` o falla, no toca nada y solo lo avisa como `doctor`.

Recién instalado, antes de que un agente guarde algo, `memory.db` todavía no existe. Entonces `doctor` no corre las comprobaciones del archivo: dice `--   todavía no hay memoria: se crea la primera vez que un agente la usa`, sigue con las líneas de los agentes y no lo cuenta como fallo.

`doctor` también dice dónde está [la nube](#la-nube), en una línea `info nube:`. La saca de `cloud.json` y `cloud-state.json`: nunca llama a la red.

- `sin conectar`;
- `al día (última subida hace 5 min)`;
- `N cambios sin subir (motivo)`, o `la subida está detenida (motivo)` cuando no queda nada pendiente pero la nube dejó de recibir. El motivo es el último error: el de la conexión tal como llegó (de `curl`, por ejemplo), o, cuando la nube se negó, en palabras: la nube no acepta la clave de este equipo, la historia de la nube no es la de este equipo, la nube habla otro protocolo;
- `otro equipo escribe ahora: «x»`, con la vuelta ([Cuando otro equipo escribe](#cuando-otro-equipo-escribe));
- y, detrás de cualquiera, `el Worker es viejo: corre clio-memory update en una terminal` o `sin timer del sueño: solo sube al usar la memoria`.

Ninguna es un fallo. Solo un `cloud.json` que no se puede leer (o que otros usuarios pueden leer) sale como `FAIL nube:`.

Si algo está en `FAIL`, `doctor` termina con código 1. `--json` agrega `"agents"`, con `agent`, `ok` y `detail` de cada uno, `"notes"` con las líneas `--` que no son de un agente (sin memoria todavía, otro `clio-memory` antes en el `PATH`), y `"cloud"`, con `ok` y `detail`; sin memoria, `"checks"` es `null`. No revisa la línea de instrucciones, que es opcional.

## `clio-memory uninstall`

```sh
clio-memory uninstall                      # todos los agentes, el sueño y el binario
clio-memory uninstall --agents codex,gemini   # solo esos agentes
clio-memory uninstall --models             # además, los modelos
clio-memory uninstall --data               # además, la memoria (pregunta antes)
```

Los nombres de `--agents`: `claude-code`, `opencode`, `codex`, `gemini`, `antigravity`.

**Qué quita, de cada agente:**

- el servidor MCP `clio-memory`, **solo si es el nuestro** (con otra ruta también: es una instalación vieja). Si otro servidor se llama así, no se toca y el paso lo dice. Si el agente estaba por skill, se olvida su modo anotado y, en Claude Code, se quita la regla `Bash(clio-memory m:*)`;
- la línea de instrucciones. Sale aunque el servidor ya no estuviera, y con ella, en OpenCode, `clio-memory.md` y su entrada en `instructions`;
- la skill, de las carpetas donde esté, **solo si es la nuestra** (la de esta versión o una publicada). Si quitas solo algunos agentes con `--agents`, la skill se vuelve a poner donde la necesiten los que se quedan.

**Solo sin `--agents`** (todos los agentes):

- el timer del sueño, si es el de un `clio-memory` (el de Clio u otro programa se deja y se dice);
- al final, el binario, si está en la carpeta donde lo deja `install.sh`: `~/.local/bin` o `$CLIO_MEMORY_BIN_DIR`, si la definiste. Un binario en otro sitio (por ejemplo de `cargo install`) no se borra. `--models` y `--data` se hacen antes. **Si algo no se pudo quitar (también los modelos o la memoria), el binario se queda**, el paso lo dice, y puedes correr `uninstall` otra vez.

**`agents.json`** (el modo de cada agente) se borra al final de un `uninstall` de todos los agentes; si algún paso quedó sin hacer, se queda, para que al correrlo otra vez se sepa cuáles eran por skill.

**Qué no hace:**

- No borra la memoria ni los modelos si no lo pides.
- No toca otros servidores MCP, otras skills ni otras líneas de tus archivos.
- No quita nada ajeno que se llame `clio-memory`.

**`--models`** borra la carpeta `~/.cache/clio-models` entera: Granite, potion y ONNX Runtime con sus bibliotecas. No pregunta. Esos modelos también los usa Clio: si los necesita después, se vuelven a bajar (`clio-memory setup model`, o el instalador de Clio).

**`--data`** borra para siempre estos archivos y nada más:

- `memory.db`, `memory.db-wal`, `memory.db-shm`, `memory.db.lock` y `memory.db.sleep.lock`, en la carpeta de la memoria (`~/.local/share/clio`, o `$CLIO_MEMORY_DATA`, o la de `--db`);
- la carpeta `sleep/` que está a su lado (el estado del sueño, sus informes y sus copias);
- lo del demonio y de Temis (`daemon.sock`, `daemon.lock`, `daemon.log`, `temis.json`);
- lo de la nube en este equipo: `cloud.json` (tiene la llave), `cloud-state.json`, `cloud.lock`, la copia local de la colmena (`copia/`), las escrituras sin conexión (`pending/`, `offline`) y la memoria apartada al unirse (`antes-de-unir/`, `memory.db.antes-de-la-colmena`). Si quedan escrituras sin subir, la pregunta y la salida dicen cuántas se pierden. El Worker y la base siguen en tu cuenta de Cloudflare, y la salida dice cómo borrarlos (`wrangler delete --name clio-memory` y `wrangler d1 delete clio-memory`).

El resto de esa carpeta se queda. Importa porque es la carpeta de Clio, que guarda ahí sus propios archivos. Si `--db` no se llama `memory.db`, se niega. En una terminal pregunta antes de hacer nada (`¿Borro la memoria: … y las copias del sueño en …? No se puede deshacer.`); un no no cambia nada. Sin terminal exige `--yes`, y sin él sale con código 2 sin hacer nada.

Cada paso imprime una línea, `✔` o `✖`. Si alguno falló, el código de salida es 1. Si no había nada que quitar, dice `nada que quitar`.

## El demonio

Es un proceso por carpeta de datos que atiende a todos los agentes: así comparten el modelo cargado y un solo escritor de la memoria. Se inicia solo con la primera llamada y se va a los 10 minutos sin uso. `clio-memory daemon --status` dice si corre y `clio-memory daemon --stop` lo detiene; `doctor` lo menciona en una línea. `setup` termina deteniendo uno de una versión anterior (el próximo uso lanza el de la versión nueva), `setup model` también lo detiene (el próximo uso carga el modelo nuevo; el demonio de otra carpeta de datos lo toma cuando sale, a los 10 minutos sin uso como mucho) y `uninstall` lo detiene antes de quitar nada; con `--data` también borra `daemon.sock`, `daemon.lock` y `daemon.log`. `CLIO_MEMORY_NO_DAEMON=1` lo desactiva: cada agente atiende por su cuenta. Un socket es de una sola carpeta de datos: con varias, cada una necesita su propio `CLIO_MEMORY_SOCK`; ninguno de estos comandos detiene el demonio de otra carpeta (lo dicen como error).

## El `PATH`

`install.sh` deja el binario en `~/.local/bin` (o en `$CLIO_MEMORY_BIN_DIR`) y **no edita ningún archivo de tu shell**. Si esa carpeta no está en tu `PATH`, `clio-memory` no se encuentra con ese nombre hasta que la agregues:

```sh
export PATH="$HOME/.local/bin:$PATH"     # bash y zsh: en ~/.bashrc o ~/.zshrc
fish_add_path ~/.local/bin               # fish
```

Mientras tanto, corre `~/.local/bin/clio-memory doctor` con la ruta completa. Que falte en el `PATH` no rompe nada de lo conectado: los servidores MCP y el timer del sueño usan la ruta absoluta del binario. Lo que sí necesita el `PATH` son los programas de los agentes (`claude`, `codex`, `gemini`, `opencode`, `agy`), porque así se detectan y así se ejecutan.

## El modelo

El instalador no guarda ninguna preferencia de modelo. El binario usa el mejor que haya en disco: Granite, si no potion, si no búsqueda por texto. `clio-memory setup` te deja elegir (en una terminal) o usa `--model`; `clio-memory setup model` instala Granite y `setup model potion` el estático. Los detalles están en el [README](../README.md#el-modelo-de-vectores).

- Tamaños: Granite 347 MB es el modelo cuantizado solo (con su tokenizador); encima se baja ONNX Runtime para el procesador. No se baja nada para la GPU. Al instalar Granite se quita lo que dejaron las versiones anteriores a la 0.9: el modelo completo (`model.onnx`, 1,25 GB) y las bibliotecas de CUDA. potion, 531 MB, no necesita nada más.
- Granite necesita ONNX Runtime, que `setup model` baja solo. Hay runtime publicado para Linux x86_64, Linux aarch64 y macOS arm64. En **macOS x86_64** no lo hay, así que ahí sirve potion, o texto.
- No hay forma de quitar un solo modelo: `uninstall --models` borra todos (ver arriba).
- En una terminal, elegir un modelo peor que el instalado ofrece borrar el mejor (y ONNX Runtime) y pregunta antes, con su tamaño y avisando que los modelos de `~/.cache/clio-models` también los usa Clio (si los necesita, se vuelven a bajar); un no lo deja. Sin preguntas (con `--yes` o sin terminal) nunca se borra un modelo, tampoco con `--model`.

## La firma de cada agente

Un cliente MCP escribe como `mcp:<su nombre>`, con el `clientInfo.name` que manda al iniciar; `clio-memory m` firma igual, con el nombre del agente que lo corre (`--agent`, `CLIO_MEMORY_AGENT` o lo que se deduce del entorno). El nombre se pasa a minúsculas y conserva solo `a-z`, `0-9` y `-` (lo demás pasa a `-`), sin guiones repetidos ni en los bordes; se corta en 40 caracteres, y si no queda nada, firma `mcp:cliente`. Cada firma tiene su cuota de 500 escrituras por hora.

Qué manda de verdad cada agente se ve en la firma de un recuerdo guardado desde él (`clio-memory history <id>`). Con lo que hay hoy en la memoria compartida de esta máquina (2026-11-05):

| Agente | Firma | Estado |
|---|---|---|
| Claude Code | `mcp:claude-code` | verificado: 26 operaciones firmadas así |
| OpenCode | — | sin verificar |
| Codex | — | sin verificar |
| Gemini CLI | — | sin verificar |
| Antigravity | — | sin verificar |
| Claude Desktop | — | sin verificar |

Los otros cinco quedan «sin verificar»: no hay ningún recuerdo guardado desde ellos en esa memoria, y no se corrieron los agentes para generarlo. Para comprobarlo, guarda un recuerdo desde el agente y mira `clio-memory history <id>`.

## La comprobación en cada agente

Lo que no se puede probar sin cada agente real. Después de instalar, abre una sesión nueva en cada uno y llena esta tabla a mano, una fila por agente:

| Agente | En una sesión nueva: «¿qué recuerdas de este proyecto?» corre `clio-memory m context` sin pedir permiso | «guarda que …» corre `clio-memory m save` y responde `saved` | Pasa a skill por defecto |
|---|---|---|---|
| Claude Code | | | ya lo es |
| OpenCode | | | ya lo es |
| Codex | | | |
| Gemini CLI | | | |
| Antigravity | | | |

Un agente cuya shell corre en un sandbox (Codex por defecto) puede no alcanzar el socket ni la carpeta de datos; si es así, se queda por MCP. El modo por defecto de un agente se cambia en `modes::default_mode` (`src/setup/modes.rs`), con su prueba, y solo cuando la fila de ese agente salió bien en las dos columnas.

## Modo sin terminal

`clio-memory setup` pregunta solo en una terminal (stderr es una terminal) y sin `--yes`. Sin terminal, o con `--yes`, no pregunta nada: cada pregunta se contesta con la bandera que la responde y, si falta, con el valor por defecto. En una terminal, una bandera también contesta su pregunta. Sin terminal, o con `--yes`, cada paso sale como una línea (`✓` o `✖`) y no se dibuja nada.

| Bandera | Qué hace | Si falta (sin preguntas) |
|---|---|---|
| `--yes` | No pregunta nada, ni siquiera en una terminal | |
| `--agents LISTA` | Conecta solo esos agentes. `LISTA` son claves separadas por comas (`claude-code`, `opencode`, `codex`, `gemini`, `antigravity`), o `all` | todos los agentes que encuentra; si ya hay alguno conectado (otra corrida), los conectados |
| `--model granite\|potion\|none` | El modelo de vectores a instalar; `none` es la búsqueda por texto | el que ya está instalado; si no hay ninguno, Granite donde hay ONNX Runtime publicado (Linux x86_64, Linux aarch64, macOS arm64), si no potion; en otra corrida sin modelo, ninguno (no se baja nada) |
| `--instructions` / `--no-instructions` | Agrega (o no) la línea de instrucciones a cada agente conectado | sí en la primera instalación; en otra corrida, como estaba (no se agrega a quien no la tiene) |
| `--mode skill\|mcp\|auto` | Cómo se conecta cada agente: por skill o por servidor MCP ([los dos modos](#los-dos-modos)) | `auto`: el modo anotado de cada agente, si no el de su defecto |
| `--replace` | Reemplaza sin preguntar un servidor o una skill ajenos llamados `clio-memory` | no reemplaza: ese agente queda en ✖ |

`--from-installer` es interna: la pasa `install.sh`. Hace que `setup` diga dónde quedó el binario y, si su carpeta no está en el `PATH`, la línea que la agrega ([El `PATH`](#el-path)); no cambia qué se instala.

Qué quieren decir:

- **Sin preguntas, las banderas solo agregan.** Con `--yes` o sin terminal, nada se desconecta, ni se quita una línea de instrucciones, ni se borra un modelo. Para eso está `uninstall` (o, en una terminal, la TUI, que pregunta antes de desconectar o borrar).
- **`--agents` no desconecta a los demás.** Un agente de la lista que no está en la máquina queda en ✖ (`no se encontró …`) y la salida es distinta de cero; los demás se conectan igual. Un nombre que no es una clave es un error de uso (código 2) y no se hace nada. Sin ningún agente en la máquina y sin `--agents`, `setup` lo dice e instala igual el modelo.
- **`--model` nunca borra.** Con `--model potion` y Granite ya instalado, no hace nada y lo dice (Granite es el que se usa); con `--model none` tampoco borra lo instalado, y dice cuál sigue en uso. Con `--model granite` en macOS Intel, donde no hay ONNX Runtime publicado, el modelo se baja y el paso del runtime queda en ✖.
- **`--yes` junto a `--yes`** (la de `install.sh` más la tuya) vale una vez.
- Estas banderas son de `setup` solo: con `setup claude-code`, `setup model` o `setup sleep` son un error de uso. Lo que sí tienen esos subcomandos: `setup claude-code --replace`, `--claude-md` y `--no-claude-md`, que contestan por la línea de instrucciones.
- `uninstall --data` exige `--yes` sin terminal.

Por el `curl`, las banderas van después de `sh -s --`:

```sh
curl -fsSL https://raw.githubusercontent.com/i-montes/clio-memory/main/install.sh | sh -s -- --yes --agents codex,gemini --model potion
```

`install.sh` pasa sus argumentos a `setup` como están. Si hay una terminal (`/dev/tty`), `setup` la lee aunque el script venga por una tubería; si no la hay, agrega `--yes` por su cuenta. Un código de salida distinto de cero quiere decir que algún paso quedó en ✖ (las líneas lo dicen), y los demás pasos se hicieron.

## Variables de entorno que se leen

| Variable | Para qué |
|---|---|
| `HOME` | dónde están las configuraciones de los agentes (debe ser una ruta absoluta) |
| `CODEX_HOME` | la carpeta de Codex en vez de `~/.codex`; se le pasa a `codex` tal cual |
| `CLIO_MEMORY_CLAUDE` | el programa `claude` que se usa en vez del del `PATH` |
| `CLIO_MEMORY_BIN_DIR` | `install.sh`: dónde deja el binario (por defecto `~/.local/bin`); `setup` la lee para decir si está en el `PATH`, y `uninstall` para borrarlo de ahí |
| `CLIO_MEMORY_DATA` | la carpeta de `memory.db` |
| `CLIO_MEMORY_VERSION` | `install.sh`: la versión que se baja (`vX.Y.Z`); por defecto, el último release |
| `CLIO_MEMORY_DOWNLOAD_URL` | `install.sh`: la base de los releases, por defecto `https://github.com/i-montes/clio-memory/releases` (la prueba de humo del release usa `file://`) |
| `CLIO_MEMORY_SKIP_ATTESTATION` | `install.sh`: con cualquier valor no vacío, no intenta `gh attestation verify` |
| `CLIO_MEMORY_HAND_OVER` | `install.sh`, gancho de prueba: con `0` instala el binario sin correr `setup` (la prueba de humo del release) |
| `CLIO_MEMORY_TTY` | `install.sh`, gancho de prueba: el archivo que se lee como terminal, por defecto `/dev/tty` |
| `CLIO_MEMORY_AGENT` | quién llama a `clio-memory m` (y a las órdenes de la persona): el nombre del agente, o `cli` para la persona; si no está, se deduce del entorno (`CLAUDECODE`) o del programa antecesor |
| `CLIO_MEMORY_AS_PERSON` | con `1`, las órdenes de la persona (`purge`, `promote`, …) corren aunque las lance un agente |
| `CLIO_MEMORY_NO_DAEMON` | con `1`, no se usa el demonio |
| `CLIO_MEMORY_DAEMON_TIMEOUT` | gancho de prueba: los segundos que se espera la respuesta del demonio (por defecto 120); pasados, esa llamada se atiende en el proceso del agente |
| `CLOUDFLARE_API_TOKEN` | `setup cloud`: Wrangler entra a tu cuenta con este token en vez de abrir el navegador |
| `CLIO_MEMORY_CLOUD_DELAY_MS` | gancho de prueba: cuánto espera el demonio para subir a la nube después de una llamada (por defecto 5000) |
| `NO_COLOR` | sin colores, en `install.sh` y en la TUI |
| `SHELL` | `setup --from-installer`: para qué shell es la línea que agrega la carpeta del binario al `PATH` |
