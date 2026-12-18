# `setup --ask --protocol jsonl`

Así Clio hace las preguntas del setup de clio-memory en su propia pantalla, en vez de cederle la terminal. Hoy la única pregunta es la de la nube (`memory.cloud`). `clio-memory setup --pending` sigue igual: dice las que faltan, una por línea.

```sh
CLIO_MEMORY_AS_PERSON=1 clio-memory setup --ask --protocol jsonl
```

No hace falta una terminal. Es una orden de la persona: desde un agente, solo con `CLIO_MEMORY_AS_PERSON=1`. Sale siempre con código 0; lo que falló lo dicen las líneas.

## Lo que sale (stdout, una línea JSON por evento)

| `kind` | Campos | Se contesta |
|---|---|---|
| `hello` | `protocol` (hoy `1`). Siempre la primera línea | no |
| `choose` | `id`, `key`, `text`, `options` (`[{key, text}]`), `default` (índice) | el índice elegido (`0`, `1`…) |
| `confirm` | `id`, `key`, `text`, `default` (bool) | `true` o `false` |
| `input` | `id`, `key`, `text`, `default` (texto) | el texto |
| `secret` | `id`, `key`, `text` | el texto (el código de enlace) |
| `step` | `what` (id corto: `nube`, `Worker`, `memoria`, `sesión`…), `ok`, `text` | no |
| `note` | `text` | no |
| `open_url` | `url`: la página de entrar a Cloudflare. Wrangler intenta abrir el navegador; si no puede, Clio la muestra | no |
| `done` | `ok`: ningún paso falló. Siempre la última línea | no |

Los `text` están en español. `key` es estable y es lo que Clio debe usar para traducir o dibujar la pregunta. Es `null` cuando la pregunta no tiene una fija, como el nombre de una cuenta de Cloudflare en las opciones de `cloud.account`.

Claves de hoy:

- **Preguntas:** `cloud.question` (la de la nube), `cloud.menu` (la de `setup cloud`), `cloud.link_code` (secret), `cloud.account`, `cloud.no_cloud_here`, `cloud.upload_secrets`, `cloud.set_aside`, `cloud.restore_without_secrets` y `cloud.take_over`.
- **Opciones de `cloud.question`:** la primera es `cloud.connect_account` si hay `wrangler` en el `PATH` con sesión de Cloudflare, o `cloud.create` si no; luego `cloud.join` y `cloud.none`. `cloud.menu` tiene las dos primeras.
- **Opciones de `cloud.no_cloud_here`:** `cloud.create_here` y `cloud.join`. Sale tras `cloud.connect_account` cuando la cuenta elegida no tiene la nube.

Desde la v0.21.0:

- `cloud.device` ya no existe. El equipo toma el nombre de la máquina; si otro equipo ya lo tiene, se le agrega `-2`, `-3`…
- Antes de mirar si hay sesión de Wrangler, sale un `note` («Buscando tu sesión de Cloudflare…»), y también antes de preparar la llave del equipo. Así Clio tiene algo que mostrar mientras corre Wrangler.
- `cloud.connect_account` usa la nube que ya está en la cuenta de Cloudflare sin pedir el código de enlace. El equipo recibe su propia llave, y en la base solo queda su sha256. Si la cuenta no tiene la nube, pregunta `cloud.no_cloud_here`.

## Lo que entra (stdin, una línea JSON por respuesta)

```json
{"id": 1, "answer": 2}
```

- Una respuesta con `answer: null`, de otro tipo, o con un índice fuera de rango cancela esa pregunta. Cancelar deja todo como estaba y la pregunta queda pendiente.
- Se ignoran las líneas que no son JSON o que nombran otro `id`.
- Cerrar stdin cancela la pregunta que espera y todas las que vengan.
- El código de enlace va solo por esta vía: nunca en argumentos, archivos ni registros.

## Ejemplo

```
→ {"kind":"hello","protocol":1}
→ {"kind":"note","text":"Buscando tu sesión de Cloudflare…"}
→ {"kind":"choose","id":1,"key":"cloud.question","text":"¿Guardar tu memoria también en Cloudflare? …","options":[{"key":"cloud.create",…},{"key":"cloud.join",…},{"key":"cloud.none",…}],"default":2}
← {"id":1,"answer":1}
→ {"kind":"note","text":"Para conectar este equipo necesitas el código de enlace …"}
→ {"kind":"secret","id":2,"key":"cloud.link_code","text":"Código de enlace"}
← {"id":2,"answer":"https://…#…"}
→ {"kind":"step","what":"nube","ok":true,"text":"…"}
→ {"kind":"done","ok":true}
```
