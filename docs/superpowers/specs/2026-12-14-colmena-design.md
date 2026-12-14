# La colmena: una sola memoria para todos los equipos y agentes

Fecha: 2026-12-14 · Estado: **para aprobar** · Sigue a [la nube, entrega 1](2026-12-09-nube-design.md) (publicada en v0.15.0–v0.17.2) y reemplaza su esbozo de la entrega 2.

Si un plan y este documento chocan, manda este documento.

## Intención

Iván, el 2026-12-14:

- **Un solo cerebro, no una copia de seguridad.** «Debe verse como un solo cerebro o memoria que Clio utiliza como colmena: muchos Clio conectados, o Claude, o lo que sea, utilizan la memoria al mismo tiempo.»
- **Con la nube conectada, la base local se deja de usar.** «No quiero que se pregunte si hay algo nuevo, sino que la base de datos local se deja de utilizar.» Nada de réplicas ni sincronización.
- **Se sabe qué equipo escribió cada memoria.**
- **La memoria de la nube necesita su sueño**, y quién lo hace se decide con reglas flexibles: por ejemplo, el equipo que pasa más tiempo encendido (un servidor) presta su máquina para dormir.
- **Limpiar**: hay muchas memorias que ya se podrían olvidar o purgar, sobre todo la bitácora («hoy hice este PR y pasó tal cosa»). Cómo, lo deja a este diseño.
- **Para todos, no solo para él**, y **compatible con macOS**.

**Lo que se deja.** El 2026-12-09 Iván pidió que sin internet la memoria funcionara local. Con la nube conectada eso ya no se cumple: sin conexión, las herramientas de memoria contestan rápido que no hay conexión con la memoria, y el agente sigue sin ella. Sin la nube conectada, todo sigue como hoy (un archivo local).

## Por qué el motor tiene que ir a la nube

Hoy el motor (`Engine`) hace muchas consultas pequeñas y síncronas por cada llamada, y se apoya en transacciones de SQLite: guardar una memoria mira la cuota, busca duplicados por hash y por vector, cuenta cuarentenas y escribe la operación con sus decisiones en una transacción. Todo pasa por un solo rasgo, `Store` (81 métodos, `src/store.rs`); `rusqlite` solo aparece en `src/sqlite/`.

Si el motor se quedara en cada equipo y solo la base viajara a Cloudflare, cada una de esas consultas sería una petición: un `memory_save` tardaría segundos, y dos equipos podrían intercalarse entre la lectura y la escritura, porque las transacciones no cruzan peticiones. Por eso el motor se muda **entero**.

## La arquitectura

```
equipo (Mac, servidor…)                     Cloudflare (cuenta de la persona)
───────────────────────                     ─────────────────────────────────
agente ─► clio-memory m / mcp / Clio        Worker clio-memory
          │                                   │
          ├─ Granite: vector de la consulta    ▼
          │  o de la memoria nueva           Durable Object «memoria»
          └─ una petición HTTPS por llamada ─► motor de clio-memory (Rust → WASM)
                                              Store sobre su SQLite (síncrono)
                                              │
                                              └─ copia legible en D1 (como hoy)
```

- **Un Durable Object** guarda la memoria en su SQLite propio. Su API de SQL es síncrona (`ctx.storage.sql.exec`), igual que el `Store` de hoy, y soporta FTS5, que es la búsqueda por texto del motor.
- **El motor se compila a WebAssembly** y corre dentro del Durable Object, con un `Store` nuevo (`DurableStore`) sobre ese SQLite. Es el mismo código Rust: las reglas (cuota, detector de secretos, cuarentena, casi-duplicados, `fold`, purga) no se escriben dos veces.
- **Un solo escritor, gratis.** Un Durable Object atiende una petición a la vez, así que la regla «un archivo, un escritor» de hoy se cumple sola, para todos los equipos.
- **Cada equipo solo calcula vectores.** Granite y Temis no caben en un Worker (128 MB). El equipo calcula el vector de la consulta o de la memoria nueva y lo manda con la llamada. La búsqueda por vector la hace el motor en la nube, como hoy: recorre los vectores guardados (unos cientos de 384 dimensiones), sin Vectorize.
- **Una petición por llamada.** `memory_search`, `memory_save`, `memory_context`… se vuelven `POST /v1/call {tool, args, vector?, device, session}`. La respuesta es la misma que da hoy la herramienta.
- **D1 sigue siendo la copia legible** (lo que Iván pidió el 2026-12-09, y lo que leerá su aplicación). El Durable Object le pasa cada operación al código de D1 que ya existe en `cloud/worker.js`. Si D1 falla, la memoria no se detiene: lo pendiente se reintenta.
- **El archivo local**, al unirse, se sube una vez (abajo) y luego se aparta como `memory.db.antes-de-la-colmena`. No se vuelve a abrir mientras la nube esté conectada.

### Lo que gana además

- **Las reglas valen para todos.** En la entrega 1, quien tenía el token podía escribir en D1 saltándose cuota, detector y cuarentena; ahora toda escritura pasa por el motor, en la nube.
- **El uso se cuenta.** Hoy la tabla de usos está vacía (0 usos en 184 memorias activas del servidor), porque las búsquedas de los agentes abren la base solo para leer (`src/agent/memory.rs:505`) y en ese modo el motor no anota usos (`src/engine.rs:2783`). En el Durable Object toda llamada abre el motor para escribir, así que el uso se anota siempre.
- **No hay nada que sincronizar.** No hay réplica, ni conflictos, ni ids que reconciliar, ni relevo de escritor.

### De quién es cada memoria

Cada llamada trae `device` y `session`, y el motor ya guarda `actor` y `session` en cada operación. Se agrega `device` a las operaciones y a las memorias del Durable Object, y se muestra:

- `memory_get` dice `desde mac · claude-code · 2026-12-14`;
- `memory_search` muestra el equipo cuando no es el que pregunta;
- las del sueño dicen `desde <equipo> · sueño`.

### Unirse

`setup cloud`, en un equipo nuevo o en uno con memoria propia:

1. Conecta con Wrangler (el primero, que despliega) o con el código de enlace de `cloud link` (los demás), como hoy.
2. Si este equipo tiene memoria propia, **se sube como escrituras nuevas**: cada memoria activa pasa por el motor de la nube, con su fecha, su origen y su agente. Lo que el detector de secretos ve se queda fuera, como en la restauración de hoy. Lo repetido lo junta el siguiente sueño.
3. El archivo local se aparta (no se borra: es lo único que salva un error en el paso 2). `doctor` recuerda borrarlo pasados 30 días.

Desaparecen el relevo y `--restore` de la entrega 1.

### Clio

Clio enlaza la librería. Con la nube conectada, `clio_memory` le da un motor remoto: las mismas llamadas, por la misma petición. Clio entra a la colmena al subir su versión fijada, y su sueño propio se apaga (ver «El sueño»).

## El sueño de la colmena

El motor está en la nube, pero lo pesado del sueño no cabe ahí: los vectores (Granite) y el juez (Temis). Lo hace **un equipo a la vez**, el **soñador**, que llama al motor de la nube como cualquier otro: le pide lo que cambió, calcula vectores y preguntas, y le manda las decisiones (fusionar, cuarentena, purgar) como operaciones normales, con su `device`.

### Quién sueña

Cada equipo, al llamar, deja un latido (a lo sumo uno cada 10 minutos) con `can_dream`: verdadero si tiene Granite y Temis instalados y el timer del sueño activo. El Durable Object guarda las horas en línea de cada equipo en los últimos 7 días.

El turno lo toma, por este orden:

1. **El que la persona fijó**: `clio-memory cloud dreamer NOMBRE` (orden de la persona). Si lleva más de 24 h sin latido, se pasa a la regla 2 y `doctor` lo avisa.
2. **El que más horas estuvo en línea en la última semana**, entre los que pueden soñar. Un servidor encendido gana solo a un portátil que se duerme.
3. **Cualquiera que pueda soñar**, si el turno lleva vencido más de 2 horas.

El turno dura 2 horas y el soñador lo renueva en cada latido. Como el Durable Object atiende de a una petición, dos equipos no pueden tomarlo a la vez.

### Cuándo duerme

Igual que hoy, pero contando a todos: si **ningún equipo** usó la memoria en 30 minutos (el Durable Object sabe cuándo fue la última llamada de cualquiera) y además cambió algo desde el último sueño o pasó un día. Si alguien la usa mientras duerme, el soñador se entera en su siguiente llamada, se detiene y sigue en el próximo turno, como hoy.

## Olvidar la bitácora

Lo que vi en la memoria del servidor (184 activas, solo lectura, el 2026-12-14):

- 21 títulos tienen forma de bitácora: versiones publicadas, PRs, «estado al…». Por ejemplo m118 «clio-memory instalado: v0.10.1…», m188 «Clio: estado al 2026-11-19…», m247 «clio-memory v0.17.1: CI de macOS verde otra vez» (esta la guardé yo).
- 24 son episódicas (resúmenes de sesión).
- 33 no tienen categoría.

Muchas mezclan bitácora con algo que sí vale (m248 dice qué se arregló, que está en git, pero también que la sesión de Iván ve dos cuentas). Por eso no basta con borrar por el título.

### Un paso nuevo del sueño: «se puede olvidar»

Para cada memoria que no es de la persona, no está fijada, tiene más de 14 días y lleva 30 sin usarse, el sueño le pregunta a Temis (pregunta `choice` nueva):

- `durable`: un hecho, una decisión con su porqué, una causa raíz, una preferencia, una configuración, un procedimiento;
- `bitácora`: qué se hizo y cuándo, qué versión salió, qué PR se fusionó; lo que ya está en git;
- `mezcla`: bitácora con algo durable dentro.

Con `bitácora` (≥ 0,80) va a cuarentena con «sueño: bitácora» (se deshace con `revert`, se purga a los 30 días). Con `mezcla`, queda «para revisar», y el agente que la vea puede reescribirla con solo lo durable. Las episódicas de más de 30 días van por el mismo camino, salvo el último resumen de cada proyecto.

**Antes de que el sueño lo use, se mide.** Temis aprendió sus preguntas afinándolo, no solo describiéndolas (memoria m193), así que esta pregunta nueva puede salir mal. Se etiquetan a mano las 184 memorias de hoy y se mide contra esas etiquetas, como en `bench/temis`. Se activa solo si no manda a cuarentena ninguna `durable` del conjunto; si no lo logra, se afina Temis o se queda en «para revisar».

**Y en la entrada.** La skill ya dice que no se guarde progreso de rutina. Se le agrega el ejemplo («no guardes "publiqué vX" ni "fusioné el PR N": eso está en git») y `memory_save` avisa, sin negarse, cuando el título tiene forma de bitácora.

## Para todos, y en macOS

**El plan gratis de Cloudflare** (comprobado el 2026-12-14 en la documentación de Cloudflare):

| Límite | Plan gratis | Lo que pesa aquí |
|---|---|---|
| Peticiones al Worker | 100 000 por día | Una por llamada de herramienta. 10 agentes × 300 llamadas ≈ 3 % |
| CPU por petición | **10 ms** | El motor en WASM tiene que buscar y decidir en ese tiempo: **es el riesgo principal** |
| Tamaño del Worker | **3 MB** (comprimido) | El motor en WASM, sin `rusqlite`, `ort` ni `tokenizers`: hay que medirlo |
| Memoria | 128 MB | Unos cientos de memorias con sus vectores caben de sobra |
| SQLite del Durable Object | 5 M filas leídas y 100 000 escritas por día; FTS5 cuenta filas de más | Unas cuantas filas por escritura |

Si el motor no cabe en los 10 ms o en los 3 MB, hay dos salidas: el plan pago de Workers (5 USD al mes, 30 s de CPU, 10 MB) o quitar trabajo del motor en la nube. Para algo que debe servir a cualquiera, la meta es el plan gratis, y por eso la primera entrega es medirlo.

**macOS**: el equipo solo necesita `curl` y Granite para los vectores, que ya corren en macOS. Un Mac puede ser soñador (launchd ya instala el sueño). Un Mac Intel no tiene Granite (no hay ONNX Runtime publicado): sin un modelo de vectores, sus búsquedas son solo por texto y no puede soñar. Cuando se mida el prototipo se decide si la nube calcula vectores para esos equipos (Workers AI, otro modelo) o si se publica ONNX Runtime para Intel. El CI corre todo en Ubuntu y macOS.

Nada lleva datos de una cuenta concreta.

## Seguridad

- El token da acceso a toda la memoria. Solo lo maneja la persona: `setup cloud`, `cloud link` y `cloud dreamer` se niegan desde un agente, y el token nunca entra a la conversación.
- **Mejora sobre la entrega 1:** toda escritura pasa por el motor en la nube, así que un equipo comprometido ya no puede saltarse la cuota, el detector de secretos ni la cuarentena.
- El soñador puede purgar. Una purga se deshace hasta que pasa su plazo, y la persona puede fijar como soñador al equipo en el que más confía.

## Entregas

1. **Prototipo medido.** Compilar el motor a WASM con un `DurableStore`, desplegarlo en una cuenta gratis y medir tamaño, CPU por llamada (buscar, guardar, `memory_context`) y tiempo de respuesta desde el Mac y el servidor, con una memoria del tamaño de la de Iván. Si no cabe en el plan gratis, se vuelve a este documento antes de seguir.
2. **La colmena.** El Durable Object con el motor, `POST /v1/call`, el motor remoto en la librería, `device` en lo que se ve, la copia en D1, unirse con memoria propia, el mensaje sin conexión.
3. **El soñador.** Latido, turno, elección, `cloud dreamer`, el sueño que cuenta a todos.
4. **La bitácora.** Etiquetar las 184, medir la pregunta de Temis y, si pasa, el paso nuevo del sueño, más el cambio de la skill y el aviso de `memory_save`. Se puede hacer en paralelo a la 2.
5. **Clio** sube su versión fijada y apaga su sueño propio cuando hay nube.

El arreglo del uso para quien no conecta la nube (archivo local) va aparte, cuando convenga: con la nube conectada se arregla solo.

## Lo que hay que confirmar

1. **Sin conexión, sin memoria**, cuando la nube está conectada. Es la consecuencia de dejar la base local.
2. **El motor en un Durable Object**, compilado a WASM, con D1 como copia legible. La alternativa (motor en cada equipo con D1 como única base) hace lentas las escrituras y pierde la atomicidad, así que no la recomiendo.
3. **El soñador por defecto: el que más horas estuvo en línea.** Alternativa: siempre el primero que se conectó.
4. **La bitácora a cuarentena** (reversible) solo si la medida pasa; si no, solo «para revisar».
5. **La memoria local de un equipo que se une se sube entera** como escrituras nuevas, y el sueño junta lo repetido.

## Lo que queda a quien construya

- El `DurableStore`: cómo se pasan los 81 métodos de `Store` a `ctx.storage.sql.exec` (las transacciones del motor, `backup_to` y `vacuum` no aplican igual), y qué partes del crate se apagan en WASM (`sqlite`, `granite`, `model2vec`, el demonio, `setup`).
- Cómo migrar la memoria que la entrega 1 ya subió a D1 hacia el Durable Object (el export de D1 es el del motor: `Engine::import`).
- El protocolo 2 del Worker y qué pasa con un binario de la entrega 1 que llama a un Worker 2.
- Los textos de `doctor`, `cloud status` (quién sueña, cuántos equipos) y del mensaje sin conexión.
- La prueba de dos equipos llamando a la vez contra el Worker servido localmente (`wrangler dev` o miniflare), en Ubuntu y macOS.
