# La colmena: una sola memoria para todos los equipos y agentes

Fecha: 2026-12-14 · Estado: **aprobado** (Iván, 2026-12-15; plan de la entrega 1 en `docs/superpowers/plans/2026-12-15-colmena-1-prototipo.md`, de la 2 en `docs/superpowers/plans/2026-12-15-colmena-2.md`) · Sigue a [la nube, entrega 1](2026-12-09-nube-design.md) (publicada en v0.15.0–v0.17.2) y reemplaza su esbozo de la entrega 2.

Si un plan y este documento chocan, manda este documento.

## Intención

Iván, el 2026-12-14:

- **Un solo cerebro, no una copia de seguridad.** «Debe verse como un solo cerebro o memoria que Clio utiliza como colmena: muchos Clio conectados, o Claude, o lo que sea, utilizan la memoria al mismo tiempo.»
- **Con internet, todo va a la nube.** «No quiero que se pregunte si hay algo nuevo, sino que la base de datos local se deja de utilizar.» Cada llamada la contesta la nube.
- **Sin internet, la base local es el respaldo.** «Cuando no hay conexión a internet entonces se utiliza la local que se alimenta de Cloudflare.» La copia local no es una memoria propia: solo se llena con lo que viene de la nube.
- **Se sabe qué equipo escribió cada memoria.**
- **La memoria de la nube necesita su sueño**, y quién lo hace se decide con reglas flexibles: por ejemplo, el equipo que pasa más tiempo encendido (un servidor) presta su máquina para dormir.
- **Limpiar**: hay muchas memorias que ya se podrían olvidar o purgar, sobre todo la bitácora («hoy hice este PR y pasó tal cosa»). Cómo, lo deja a este diseño.
- **Para todos, no solo para él**, y **compatible con macOS**.

Así se cumple también lo del 2026-12-09 («sin internet debe ser posible que funcione de forma local»). Sin la nube conectada, todo sigue como hoy: un archivo local, que es la memoria.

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
          ├─ con internet: una petición ─────► motor de clio-memory (Rust → WASM)
          │  HTTPS por llamada                 Store sobre su SQLite (síncrono)
          │                                    │
          │                                    └─ copia legible en D1 (como hoy)
          │
          └─ sin internet: copia local ◄──── se alimenta de la nube en segundo plano
             (memory.db, solo lectura           (las operaciones nuevas, por seq)
              + llamadas pendientes)
```

- **Un Durable Object** guarda la memoria en su SQLite propio. Su API de SQL es síncrona (`ctx.storage.sql.exec`), igual que el `Store` de hoy, y soporta FTS5, que es la búsqueda por texto del motor.
- **El motor se compila a WebAssembly** y corre dentro del Durable Object, con un `Store` nuevo (`DurableStore`) sobre ese SQLite. Es el mismo código Rust: las reglas (cuota, detector de secretos, cuarentena, casi-duplicados, `fold`, purga) no se escriben dos veces.
- **Un solo escritor, gratis.** Un Durable Object atiende una petición a la vez, así que la regla «un archivo, un escritor» de hoy se cumple sola, para todos los equipos.
- **Cada equipo solo calcula vectores.** Granite y Temis no caben en un Worker (128 MB). El equipo calcula el vector de la consulta o de la memoria nueva y lo manda con la llamada. La búsqueda por vector la hace el motor en la nube, como hoy: recorre los vectores guardados (unos cientos de 384 dimensiones), sin Vectorize.
- **Una petición por llamada.** `memory_search`, `memory_save`, `memory_context`… se vuelven `POST /v1/call {tool, args, vector?, device, session}`. La respuesta es la misma que da hoy la herramienta.
- **D1 sigue siendo la copia legible** (lo que Iván pidió el 2026-12-09, y lo que leerá su aplicación). El Durable Object le pasa cada operación al código de D1 que ya existe en `cloud/worker.js`. Si D1 falla, la memoria no se detiene: lo pendiente se reintenta.
- **La copia local** es el respaldo sin internet (abajo). La memoria propia que el equipo tenía antes, al unirse, se sube una vez y se aparta como `memory.db.antes-de-la-colmena`; la copia nueva se llena desde la nube.

### Lo que gana además

- **Las reglas valen para todos.** En la entrega 1, quien tenía el token podía escribir en D1 saltándose cuota, detector y cuarentena; ahora toda escritura pasa por el motor, en la nube.
- **El uso se cuenta.** Hoy la tabla de usos está vacía (0 usos en 184 memorias activas del servidor), porque las búsquedas de los agentes abren la base solo para leer (`src/agent/memory.rs:505`) y en ese modo el motor no anota usos (`src/engine.rs:2783`). En el Durable Object toda llamada abre el motor para escribir, así que el uso se anota siempre.
- **No hay conflictos.** Con internet todos escriben en el mismo motor; la copia local nunca escribe por su cuenta, así que no hay ids que reconciliar ni relevo de escritor.

### Sin internet: la copia local

**Cómo se alimenta.** El demonio de cada equipo baja en segundo plano lo nuevo de la nube (`GET /v1/ops?after=seq`) y lo aplica a su copia local con el motor (las operaciones del export, tal cual). Lo hace después de cada llamada que contestó la nube (la respuesta trae el `seq` de la nube, así que sabe si va atrás sin preguntar), cada 10 minutos mientras el demonio está vivo y en cada vuelta del timer del sueño (cada 30 minutos), aunque nadie use ese equipo. **Nunca retrasa una respuesta**: ninguna llamada espera a esa bajada.

**Cuándo se usa.** Si la nube no contesta (sin conexión, o más de 3 s), la llamada la contesta la copia local, y la respuesta lo dice en una línea: `sin conexión: memoria hasta el 2026-12-14 09:12`. Durante el minuto siguiente las llamadas van directo a la copia, sin esperar los 3 s de nuevo; después se vuelve a probar la nube.

**Lo que se escribe sin internet.** La copia local no escribe por su cuenta: si lo hiciera, tendría memorias que la nube no conoce, con ids propios. Cada escritura se anota en `<datos>/pending/` como la llamada misma: herramienta, argumentos, vector, momento, sesión y un id propio (`p1`, `p2`…). Si cambia una memoria que ya existe (`memory_update`, `memory_forget`, `memory_consolidate`, `memory_pin`), se anota también la huella (`content_hash`) de esa memoria tal como el agente la vio en la copia. El agente recibe `pendiente p3: sube al volver la conexión`. `memory_context` y `memory_search` muestran las pendientes aparte. Una pendiente no se puede revertir hasta que sube (no tiene número de cambio todavía); sí se puede descartar con `clio-memory pending drop p3` (orden de la persona).

#### Cuando vuelve la conexión

**Cómo se nota.** Mientras no hay conexión, el demonio prueba la nube cada minuto con `GET state` (2 s de tope), aunque nadie la use. También la prueba la primera llamada pasado el minuto. La primera respuesta buena dispara, en este orden:

1. **Suben las pendientes**, una a una, en el orden en que se escribieron, cada una como una llamada normal al motor de la nube, con su equipo, su sesión y su momento original. El motor no se salta ninguna regla por venir atrasada.
2. **La copia local baja lo nuevo**, incluido el resultado de las pendientes, y vuelve a estar al día.
3. **Las llamadas vuelven a ir a la nube.** Mientras suben las pendientes, las llamadas nuevas ya van a la nube; una escritura nueva espera a que terminen de subir las pendientes, para que el orden se respete.

**Qué recibe cada pendiente.** El motor de la nube decide con todo lo que tiene en ese momento, que puede ser más de lo que el equipo vio sin conexión:

| Caso | Qué pasa |
|---|---|
| Nadie tocó lo mismo | Se aplica. Su memoria recibe un número de la nube (`p3 → m260`) |
| Otro equipo guardó lo mismo mientras tanto | El motor la trata como duplicada, como a cualquier escritura repetida |
| Cambia una memoria que otro equipo cambió mientras tanto (la huella no coincide) | **No pisa el cambio del otro.** Se guarda como memoria nueva y el par queda «para revisar», como una contradicción |
| Cambia una memoria que ya no está activa (otro la olvidó, la reemplazó, o el sueño la fusionó o la purgó) | No se aplica. Se dice en qué terminó: `m12 ya no existe: el sueño la juntó en m70` |
| La niega una regla (secreto, cuota, cuarentena) | No se aplica, con el mismo motivo que daría con conexión |

La cuota cuenta cada pendiente en el momento en que se escribió, no al subir: horas sin conexión no se convierten en un golpe que la agota.

**Lo que se le dice al agente.** El siguiente `memory_context` empieza con una línea, como la del sueño: `Al volver la conexión: 5 subidas (p1→m260 … p5→m264), 1 para revisar (p3 con m41, que cambió en servidor), 1 negada (p4: parecía un secreto)`. Las negadas quedan 30 días en `<datos>/pending/rejected/` para que la persona las vea; no suben nunca solas.

**Si se corta otra vez a mitad de camino.** Cada pendiente sube con su id, y la nube recuerda 30 días los ids que ya aplicó: si la respuesta se perdió y el equipo la manda de nuevo, la nube contesta lo mismo de la primera vez, sin aplicarla dos veces. Las que no alcanzaron a subir siguen pendientes, en su orden, para la próxima vez.

**Dos equipos sin conexión a la vez.** Cada uno guarda sus pendientes. El que vuelve primero sube primero; el segundo se encuentra lo del primero y cae en la tabla de arriba (duplicada, o «para revisar» si los dos cambiaron la misma memoria).

**Mucho tiempo sin conexión.** Si la copia local quedó muy atrás (más de 5000 operaciones, o la nube purgó cosas que la copia todavía tiene), no aplica operación por operación: se reconstruye entera desde el export de la nube, y la vieja se borra al terminar bien. Lo purgado en la nube nunca sobrevive en una copia local.

**El soñador sin conexión.** Pierde el turno cuando vence (2 horas) y otro equipo lo toma. Al volver, entra a la elección como cualquiera.

**Lo que no hace sin internet**: el sueño (lo hace el soñador, con la nube), ni las órdenes de la persona que cambian la nube (`purge`, `promote`…): esas dicen que no hay conexión.

### De quién es cada memoria

Cada llamada trae `device` y `session`, y el motor ya guarda `actor` y `session` en cada operación. Se agrega `device` a las operaciones y a las memorias del Durable Object, y se muestra:

- `memory_get` dice `desde mac · claude-code · 2026-12-14`;
- `memory_search` muestra el equipo cuando no es el que pregunta;
- las del sueño dicen `desde <equipo> · sueño`.

### Unirse

`setup cloud`, en un equipo nuevo o en uno con memoria propia:

1. Conecta con Wrangler (el primero, que despliega) o con el código de enlace de `cloud link` (los demás), como hoy.
2. Si este equipo tiene memoria propia, **se sube como escrituras nuevas**: cada memoria activa pasa por el motor de la nube, con su fecha, su origen y su agente. Lo que el detector de secretos ve se queda fuera, como en la restauración de hoy. Lo repetido lo junta el siguiente sueño.
3. El archivo local de antes se aparta como `memory.db.antes-de-la-colmena` (no se borra: es lo único que salva un error en el paso 2; `doctor` recuerda borrarlo pasados 30 días) y la copia local nueva se llena desde la nube, con todo lo de la colmena.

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

## Qué necesita credenciales de Cloudflare, y cuándo

Iván pidió el 2026-12-14 que nada, y menos el sueño, tenga que volver a pedir una sesión o una variable de entorno. Así queda:

| Qué | Qué usa | Se pide |
|---|---|---|
| Las llamadas de los agentes, la copia local, las pendientes | El token de la memoria, en `cloud.json` | Nunca: lo crea el `setup` |
| **El sueño** (el soñador llama al motor de la nube) | El mismo token | **Nunca**: no toca Wrangler ni la cuenta |
| Unir otro equipo | El código de enlace (`cloud link`) | Una vez, al unirse |
| Desplegar o actualizar el Worker y el Durable Object | La sesión de Wrangler y la cuenta guardada en `cloud.json` (`account`, desde v0.17.3) | Solo la primera vez (`wrangler login` en el navegador); la sesión de Wrangler queda en el equipo y se renueva sola |

**Actualizar el Worker** lo hace, como hoy, el `update` de un equipo con sesión de Wrangler cuando trae un Worker más nuevo. Los equipos sin sesión (un servidor sin navegador) no la necesitan: siguen hablando con el Worker que hay. Por eso el protocolo 2 tiene que aceptar binarios un poco más viejos o más nuevos que el Worker (lo que queda a quien construya), y `doctor` dice desde qué equipo actualizarlo cuando haga falta.

No se guarda un token de la API de Cloudflare en ningún equipo: daría poder sobre toda la cuenta, no solo sobre la memoria.

**El prototipo de la entrega 1 tampoco pide nada.** El tamaño se mide sin cuenta (`wrangler deploy --dry-run`, que compila y dice el tamaño comprimido), y la CPU por llamada con el mismo Worker corriendo localmente (`wrangler dev`, que usa workerd, el motor de Cloudflare). La comprobación en Cloudflare de verdad la hace el `update` de Iván en su Mac, con su sesión, cuando salga la versión.

## Seguridad

- El token da acceso a toda la memoria. Solo lo maneja la persona: `setup cloud`, `cloud link` y `cloud dreamer` se niegan desde un agente, y el token nunca entra a la conversación.
- **Mejora sobre la entrega 1:** toda escritura pasa por el motor en la nube, así que un equipo comprometido ya no puede saltarse la cuota, el detector de secretos ni la cuarentena.
- El soñador puede purgar. Una purga se deshace hasta que pasa su plazo, y la persona puede fijar como soñador al equipo en el que más confía.

## Entregas

1. **Prototipo medido.** Compilar el motor a WASM con un `DurableStore` y medir, sin cuenta de Cloudflare, el tamaño (`wrangler deploy --dry-run`) y la CPU por llamada (buscar, guardar, `memory_context`) en `wrangler dev`, con una memoria del tamaño de la de Iván. Si no cabe en el plan gratis, se vuelve a este documento antes de seguir.
2. **La colmena.** El Durable Object con el motor, `POST /v1/call`, el motor remoto en la librería, `device` en lo que se ve, la copia en D1, unirse con memoria propia.
3. **El respaldo sin internet.** La copia local que se alimenta de la nube, el paso a ella cuando no hay conexión y las llamadas pendientes.
4. **El soñador.** Latido, turno, elección, `cloud dreamer`, el sueño que cuenta a todos.
5. **La bitácora.** Etiquetar las 184, medir la pregunta de Temis y, si pasa, el paso nuevo del sueño, más el cambio de la skill y el aviso de `memory_save`. Se puede hacer en paralelo a la 2.
6. **Clio** sube su versión fijada y apaga su sueño propio cuando hay nube.

El arreglo del uso para quien no conecta la nube (archivo local) va aparte, cuando convenga: con la nube conectada se arregla solo.

## Lo que hay que confirmar

1. **Sin internet, la copia local contesta y lo escrito queda pendiente** hasta volver la conexión. Los 3 s de espera antes de pasar a la copia (y el minuto sin volver a probar) se pueden ajustar.
2. **El motor en un Durable Object**, compilado a WASM, con D1 como copia legible. La alternativa (motor en cada equipo con D1 como única base) hace lentas las escrituras y pierde la atomicidad, así que no la recomiendo.
3. **El soñador por defecto: el que más horas estuvo en línea.** Alternativa: siempre el primero que se conectó.
4. **La bitácora a cuarentena** (reversible) solo si la medida pasa; si no, solo «para revisar».
5. **Una pendiente que cambia una memoria que otro equipo cambió mientras tanto no pisa ese cambio**: queda como memoria nueva y «para revisar». La alternativa, que gane la última en llegar, es más simple pero pierde el cambio del otro sin avisar.
6. **La memoria local de un equipo que se une se sube entera** como escrituras nuevas, y el sueño junta lo repetido.

## Lo que queda a quien construya

- El `DurableStore`: cómo se pasan los 81 métodos de `Store` a `ctx.storage.sql.exec` (las transacciones del motor, `backup_to` y `vacuum` no aplican igual), y qué partes del crate se apagan en WASM (`sqlite`, `granite`, `model2vec`, el demonio, `setup`).
- Cómo migrar la memoria que la entrega 1 ya subió a D1 hacia el Durable Object (el export de D1 es el del motor: `Engine::import`).
- El protocolo 2 del Worker y qué pasa con un binario de la entrega 1 que llama a un Worker 2.
- Los textos de `doctor`, `cloud status` (quién sueña, cuántos equipos) y del mensaje sin conexión.
- Que la cuota y las fechas de una pendiente usen su momento original: hoy `bump_quota` y el motor usan la hora del reloj al aplicar.
- Dónde guarda la nube los ids de pendientes ya aplicadas (30 días) y qué contesta al repetir una.
- Cómo aplica la copia local las operaciones que baja (el motor de hoy ya sabe importar el export, pero en un archivo vacío) y cómo se reconstruye si se daña o se queda muy atrás.
- **Clio depende de** `setup::install_sleep`/`sleep_present` (la misma etiqueta y el mismo archivo del sueño: `com.clio-memory.sleep.plist`, `clio-memory-sleep.service`), `sleep::run_judged` y el motor. Antes de cambiar cualquiera, avisar a quien lleva Clio (acordado con su sesión el 2026-12-14).
- La prueba de dos equipos llamando a la vez contra el Worker servido localmente (`wrangler dev` o miniflare), en Ubuntu y macOS.
