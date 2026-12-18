# Llave por equipo (v0.21.0)

Lo pidió Iván, coordinado con la sesión del repo clio (plan `2026-12-17-aprobar-sin-estorbar.md`) y revisado por la sesión de la colmena (clio-memory-91). Sale de `main` 18a5915 (#44 y #45 ya fusionados).

## Qué cambia

- **A. Unirse por Wrangler, sin el código de enlace.**
  - El Worker acepta dos cosas: su `CLIO_TOKEN`, o una llave cuyo sha256 esté en `device_keys(hash PK, device UNIQUE, at)`.
  - Hay una sola función `authorized` (en `cloud/worker.js`) y la colmena la importa.
  - Si falta la tabla, la respuesta es 401. Solo se guardan en caché los aciertos, por 60 s.
  - `WORKER_VERSION` pasa a 2. La colmena lo dice en su `/v1/state` (lo inyecta `worker.js`). Una colmena que no lo dice cuenta como versión 1 y se vuelve a desplegar.
- **Cada despliegue anota en `meta`** la dirección del Worker (la de `cloud.json` si existe) y su versión.
- **El equipo nuevo, desde `connect`:** cuando la base tiene otro escritor y este equipo no tiene `cloud.json`:
  - `join_by_account` aplica el esquema y genera una llave.
  - Inserta su hash con `add_key`. El nombre es el de la máquina, o `-2`, `-3`… cuando choca con el `UNIQUE`, y nunca el del escritor.
  - Despliega otra vez sin `secret put` solo si `meta` no tiene la dirección o la versión es menor que 2.
  - Espera a que la llave valga.
  - Sigue con `restore` en el Worker clásico, o con `join` en la colmena.
  - Una nube de una versión más nueva no se toca.
- **Un equipo con llave propia nunca pone `CLIO_TOKEN`.** Antes de volver a desplegar, se mira `device_keys` (`has_key`).
- **Menú:**
  - Con `wrangler` en el `PATH` y sesión (solo `whoami`), la primera opción es `cloud.connect_account`. Antes sale un `note`.
  - La cuenta se elige después, con `cloud.account`.
  - Si la cuenta no tiene la nube, sale `cloud.no_cloud_here`, con las opciones `cloud.create_here` y `cloud.join`.
- **c. Sin `ask_device`.** Se usa `device_name(hostname)`. `device_beside` ya no pregunta.
- **d. `uninstall --data`** suma `cloud.json`, `cloud-state.json`, `cloud.lock`, `antes-de-unir/` y `memory.db.antes-de-la-colmena*`.
  - Dice cuántas escrituras pendientes se pierden (`pending::list`) y cómo borrar el Worker y la base.
- **`setup cloud --remove`** avisa que la llave propia sigue valiendo.

## Fuera

- Revocar llaves.
- Atar el `device` del cuerpo a la llave en la colmena.

## Pruebas

- Node: llave por hash, otra llave, el hash como llave, y la tabla que falta.
- `tests/cloud_setup.rs`:
  - unirse por Wrangler con nombre `-2` sin volver a desplegar;
  - una nube más nueva;
  - el despliegue anota `meta`;
  - un equipo con llave propia no pone el secreto;
  - el menú en jsonl con su `note`.
- `tests/cli.rs`: lo que borra `--data`.
