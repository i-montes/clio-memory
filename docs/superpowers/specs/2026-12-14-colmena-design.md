# La colmena: una sola memoria para todos los equipos y agentes

Fecha: 2026-12-14 · Estado: **para aprobar** · Sigue a [la nube, entrega 1](2026-12-09-nube-design.md) (publicada en v0.15.0–v0.17.2) y reemplaza su esbozo de la entrega 2.

Si un plan y este documento chocan, manda este documento.

## Intención

Iván, el 2026-12-14:

- **Un solo cerebro, no una copia de seguridad.** «Debe verse como un solo cerebro o memoria que Clio utiliza como colmena: muchos Clio conectados, o Claude, o lo que sea, utilizan la memoria al mismo tiempo.»
- **Si la nube está conectada, se usa la base de Cloudflare**, no la local: «la base del local la tenemos que quitar». Así nadie ve una memoria vieja de otro equipo.
- **Se sabe qué equipo escribió cada memoria.**
- **La memoria de la nube necesita su sueño**, y quién lo hace se decide con reglas flexibles: por ejemplo, el equipo que pasa más tiempo encendido (un servidor) presta su máquina para dormir.
- **Limpiar**: hay muchas memorias que ya se podrían olvidar o purgar, sobre todo las que son bitácora («hoy hice este PR y pasó tal cosa»). Cómo se hace, lo deja a este diseño.
- **Para todos, no solo para él**, y **compatible con macOS**.

Y del 2026-12-09, que sigue en pie: «En el caso en el que no tenga datos o no tenga internet debe ser posible que funcione de forma local».

## La decisión de fondo: la nube es la memoria; lo local es su réplica

Las dos frases de Iván se cumplen a la vez así:

- **La memoria es una sola y vive en D1.** Su registro de operaciones (`operations`, con `seq`) es la verdad, con un orden único para todos. Ningún equipo tiene una memoria propia que pueda separarse de la de los demás.
- **Cada equipo guarda una réplica**: el mismo `memory.db` de hoy, pero que solo se llena con lo que viene de la nube. Se puede borrar en cualquier momento y se reconstruye sola. No es «la base local» de la entrega 1: no se mezcla con la nube ni compite con ella.

Por qué la réplica y no leer directo de D1:

| | Solo D1 (cada búsqueda va a Cloudflare) | Réplica (elegida) |
|---|---|---|
| Sin internet | La memoria no responde | Responde con lo último que bajó; lo que se escribe espera y sube al volver |
| Búsqueda por significado | Habría que llevar los vectores a Vectorize, con otro modelo (Granite y Temis no caben en un Worker) | Los vectores siguen locales, con Granite, como hoy |
| Lo que tarda una búsqueda | 100–300 ms de red cada vez | Lo de hoy (milisegundos), más una consulta corta de «¿hay algo nuevo?» |
| Plan gratis de Cloudflare | Cada búsqueda gasta peticiones y lecturas de filas | Solo se pide lo nuevo |

Si Iván prefiere de verdad «solo D1, sin nada local», se puede, pero se pierde el modo sin internet que pidió el 2026-12-09: es la primera decisión a confirmar.

## Cómo funciona

### Escribir

1. El agente llama `memory_save` (o cualquier escritura) en su equipo, como hoy.
2. El demonio de ese equipo baja lo nuevo de la nube, si lo hay, y corre el motor sobre la réplica al día: cuota, detector de secretos, cuarentena, casi-duplicados. **Las reglas siguen en el motor**; el Worker no las repite.
3. Sube la operación con **compare-and-swap**: «agrega esto después de `seq` N». Si nadie escribió entretanto, la nube la acepta y le da su `seq`. Los ids son los siguientes del registro, así que no chocan (no hacen falta los bloques de ids que esbozaba la entrega 1).
4. Si otro equipo escribió en ese instante, la nube contesta 409: se baja lo nuevo y se vuelve a decidir sobre la réplica al día (hasta 3 veces). Pasa poco: hace falta que dos escrituras caigan en el mismo segundo.
5. La respuesta al agente sale cuando la nube aceptó. Tiene un tope de 3 s: pasado ese tiempo, o sin internet, la escritura queda **pendiente** (abajo) y el agente recibe `guardada en este equipo; sube al volver la conexión`.

**Sin internet.** Lo que se escribe se guarda en `<datos>/pending/` como la llamada misma (herramienta y argumentos, con su momento y su sesión), no como una operación ya numerada. Al volver la conexión se repite cada llamada, en orden, contra la memoria al día: así nunca hay ids que reconciliar. Mientras tanto, `memory_context` y `memory_search` las muestran aparte, como «pendientes de subir». Una que al repetirse se niega (por ejemplo, porque otro equipo ya guardó lo mismo) se anota en el próximo `memory_context`.

### Leer

Antes de contestar `memory_context` o `memory_search`, el demonio pregunta `GET state` (unos cientos de bytes, 500 ms de tope). Si la nube va adelante, baja lo que falta (`GET ops?after=seq`) y lo aplica a la réplica; si no contesta a tiempo, responde con la réplica tal como está. Además baja cada 60 s mientras el demonio está vivo, para que la primera lectura casi nunca espere.

Lo que guardas en el Mac aparece en el servidor en la siguiente lectura que haga cualquier agente allí: segundos, no media hora.

### De quién es cada memoria

Ya viaja en cada operación: `device` (el equipo), `actor` y `session` (el agente y su sesión). Se agrega a lo que se ve:

- `memory_get` dice `desde mac · claude-code · 2026-12-14`;
- `memory_search` muestra el equipo cuando no es este;
- la réplica guarda `device` en `memories` y en `history` (esquema local 3).

Las memorias del sueño dicen `desde <equipo> · sueño`.

### Unirse

`setup cloud` en un equipo nuevo, o en uno que ya tiene memoria propia:

1. Conecta con el código de enlace (`cloud link` en otro equipo) o con Wrangler, como hoy.
2. La memoria que ya tenía ese equipo **se sube como escrituras nuevas** (se repite cada memoria activa por el motor, conservando su fecha, su origen y su agente), no se mezcla tabla a tabla. Lo que el detector de secretos ve se queda fuera, como en la restauración. Lo repetido lo junta el siguiente sueño.
3. El archivo local de antes se guarda como `memory.db.antes-de-la-colmena` (no se borra: es lo único que salva un error en el paso 2) y la réplica se construye desde la nube. `doctor` recuerda borrarlo pasados 30 días.

Desaparece el «relevo» de la entrega 1: ya no hay un equipo que escribe y otros que miran. `setup cloud --restore` queda como «unirse con una memoria vacía».

### Clio

Clio usa la librería: la réplica, la subida con compare-and-swap y lo pendiente van en la librería (`clio_memory::cloud`), así que Clio entra en la colmena al subir su versión fijada. Su sueño propio deja de correr cuando la nube está conectada (ver «El sueño»).

## El sueño de la colmena

No puede correr dentro de Cloudflare: Granite (347 MB) y Temis (176 MB, hasta 900 MB cargado) no caben en un Worker. Lo hace **un equipo a la vez**, el **soñador**, con un turno que le presta la nube.

### Quién sueña

Cada equipo, al hablar con la nube, deja un latido: `POST heartbeat {device, can_dream}`, a lo sumo uno cada 10 minutos. `can_dream` es verdadero si tiene Granite y Temis instalados y el timer del sueño activo. El Worker guarda las horas en línea de los últimos 7 días de cada equipo.

El turno lo toma, por este orden:

1. **El que la persona fijó**: `clio-memory cloud dreamer NOMBRE` (orden de la persona). Si lleva más de 24 h sin latido, se pasa a la regla 2 y `doctor` lo avisa.
2. **El que más horas estuvo en línea en la última semana**, entre los que pueden soñar. Un servidor encendido gana solo a un portátil que se duerme.
3. **Cualquiera que pueda soñar**, si el turno lleva vencido más de 2 horas.

El turno dura 2 horas y el soñador lo renueva en cada latido (`POST dream/lease`, con compare-and-swap, como las escrituras). Los demás equipos no corren el paso compartido del sueño; sí calculan sus propios vectores.

### Cuándo duerme

Igual que hoy, pero contando a todos: duerme si **ningún equipo** usó la memoria en 30 minutos (`GET state` trae el momento de la última lectura o escritura de cualquiera) y además cambió algo desde el último sueño o pasó un día. Si alguien escribe mientras duerme, su siguiente operación del sueño recibe 409: se detiene y sigue en el próximo turno, como hoy.

Lo que hace el sueño (fusionar, poner en cuarentena, purgar) son operaciones normales, con `device` del soñador, que bajan a todos. Una purga llega a cada réplica en su siguiente bajada.

### El uso, que hoy no se cuenta

Hoy el contador de uso está vacío: en la memoria del servidor, 0 usos en 184 memorias activas. Las búsquedas de los agentes abren la base solo para leer (`src/agent/memory.rs:505`) y el motor no anota usos en ese modo (`src/engine.rs:2783`). El sueño, que entre dos casi iguales deja «el más usado», decide a ciegas, y no hay base para olvidar lo que nadie usa.

En la colmena, el uso se suma en la nube: cada demonio junta los usos de sus lecturas y manda `POST usage {memoria: +n, último_uso}` con la subida. Son sumas, así que el orden no importa y nunca hay conflicto. No entra al registro de operaciones (cambia en cada búsqueda). El arreglo se puede adelantar a la colmena: es la primera entrega del plan.

## Olvidar la bitácora

Lo que vi en la memoria del servidor (184 activas, solo lectura, el 2026-12-14):

- 21 títulos tienen forma de bitácora: versiones publicadas, PRs, «estado al…». Por ejemplo m118 «clio-memory instalado: v0.10.1…», m188 «Clio: estado al 2026-11-19…», m247 «clio-memory v0.17.1: CI de macOS verde otra vez» (esta la guardé yo ayer).
- 24 son episódicas (resúmenes de sesión).
- 33 no tienen categoría.

Muchas mezclan bitácora con algo que sí vale (m248 dice qué se arregló, que está en git, pero también que la sesión de Iván ve dos cuentas). Por eso no basta con borrar por el título.

### Un paso nuevo del sueño: «se puede olvidar»

Para cada memoria que no es de la persona, no está fijada, tiene más de 14 días y lleva 30 sin usarse, el sueño le pregunta a Temis con una pregunta nueva (`choice`):

- `durable`: un hecho, una decisión con su porqué, una causa raíz, una preferencia, una configuración, un procedimiento;
- `bitácora`: qué se hizo y cuándo, qué versión salió, qué PR se fusionó; lo que ya está en git o en el changelog;
- `mezcla`: bitácora con algo durable dentro.

Con `bitácora` (≥ 0,80) va a cuarentena con «sueño: bitácora» (se deshace con `revert`, se purga a los 30 días, como las demás). Con `mezcla`, queda «para revisar», y el agente que la vea puede reescribirla con solo lo durable. Las episódicas (resúmenes de sesión) de más de 30 días van por el mismo camino, salvo el último resumen de cada proyecto.

**Antes de que el sueño lo use, se mide.** Temis aprendió a contestar sus preguntas afinándolo, no solo describiéndolas (memoria m193), así que esta pregunta nueva puede salir mal. Se etiquetan a mano las 184 memorias de hoy (durable, bitácora, mezcla) y se mide la pregunta contra esas etiquetas, como en `bench/temis`. Se activa solo si no manda a cuarentena ninguna `durable` en ese conjunto; si no lo logra, se afina Temis o se queda en «para revisar» (sin cuarentena).

**Y en la entrada.** La skill ya dice que no se guarde progreso de rutina. Se le agrega el ejemplo concreto («no guardes "publiqué vX" ni "fusioné el PR N": eso está en git») y `memory_save` avisa, sin negarse, cuando el título tiene forma de bitácora.

## Para todos, y en macOS

- Nada lleva datos de una cuenta concreta: el Worker, el soñador y la elección salen de lo que cada persona tiene.
- **Plan gratis de Cloudflare** (a comprobar al construir): 100 000 peticiones al Worker por día; en D1, 5 millones de filas leídas y 100 000 escritas por día. Con la réplica, una lectura cuesta una petición pequeña (`GET state`) y una escritura dos o tres. Unos 10 agentes con 300 búsquedas diarias cada uno usan ~3 % de las peticiones. `doctor` avisa si se acerca al límite.
- **macOS**: todo va por el demonio y `curl`, que ya corren en macOS; el latido y el turno no dependen del sistema; un Mac puede ser soñador (launchd ya instala el sueño). Un Mac Intel no puede soñar (no hay ONNX Runtime publicado): entra a la colmena igual, con `can_dream` falso. El CI corre todas las pruebas de la colmena en Ubuntu y en macOS.
- **Sin nube** no cambia nada: la memoria sigue siendo un archivo local, como hoy.

## Seguridad

Lo de la entrega 1 sigue: el token da lectura y escritura de toda la memoria, solo lo maneja la persona (`setup cloud`, `cloud link` y `cloud dreamer` se niegan desde un agente), y nunca entra a la conversación. Lo nuevo:

- Cada equipo con el token puede escribir. El Worker solo comprueba forma, orden y `seq`; las reglas las pone el motor de cada equipo. Un equipo comprometido puede escribir lo que quiera: es el mismo límite de la entrega 1, ahora en todos los equipos.
- El soñador puede purgar. Una purga se deshace hasta que pasa su plazo, como hoy, y la persona puede fijar como soñador al equipo en el que más confía.

## Entregas

1. **El uso se cuenta** (independiente, sirve ya): las lecturas de los agentes anotan su uso sin hacer esperar a la respuesta (cómo, sin el candado de escritura en cada lectura, es de quien construya), y `doctor` dice cuántas memorias se usaron en 30 días.
2. **La bitácora**: etiquetar las 184, medir la pregunta de Temis y, si pasa, el paso nuevo del sueño. El cambio de la skill y el aviso de `memory_save` van aquí.
3. **La colmena**: la nube como verdad (compare-and-swap, `GET ops`, réplica, pendientes, unirse con memoria propia, `device` en lo que se ve). Worker con protocolo 2. Esquema local 3.
4. **El soñador**: latido, turno, elección, `cloud dreamer`, el sueño que cuenta a todos.
5. **Clio** sube su versión fijada y deja su sueño propio cuando hay nube.

Las entregas 1 y 2 no dependen de la nube y se pueden publicar antes.

## Lo que hay que confirmar

1. **Réplica local, o solo D1.** Recomiendo la réplica: es la única forma de que funcione sin internet y de seguir usando Granite.
2. **Escrituras: esperar hasta 3 s a la nube** antes de dejarlas pendientes. Más espera da menos pendientes; menos espera, respuestas más rápidas.
3. **El soñador por defecto: el que más horas estuvo en línea.** Alternativa: siempre el primero que se conectó.
4. **La bitácora a cuarentena** (reversible) solo si la medida pasa; si no, solo «para revisar».
5. **La memoria local de un equipo que se une se sube entera** como escrituras nuevas, y el sueño junta lo repetido.

## Lo que queda a quien construya

- El formato exacto de `GET ops`, `POST heartbeat`, `POST dream/lease` y `POST usage`, y el protocolo 2 del Worker con su prueba de que un Worker 2 sigue sirviendo a binarios de la entrega 1 hasta que se actualicen (o el corte, con su mensaje).
- Cómo se repite una llamada pendiente cuando su sesión ya terminó.
- Los textos de `doctor`, `cloud status` (quién sueña, cuántos equipos, pendientes) y de las respuestas con `pendiente`.
- La prueba de dos equipos escribiendo a la vez contra `cloud/dev-server.mjs`, con un 409 de por medio, en Ubuntu y macOS.
