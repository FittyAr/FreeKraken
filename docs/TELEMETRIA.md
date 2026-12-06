# Telemetría y reportes de errores

FreeKraken puede enviar dos cosas a [Atalaya](https://atalaya.fitty.ar), el servidor del
proyecto. Cada una tiene su propio interruptor en **Preferencias → Privacidad**. Las dos están
**apagadas** hasta que el usuario las acepta en el aviso del primer arranque o en Preferencias.
Retirar el consentimiento tiene efecto inmediato, y además vacía la cola de eventos pendientes.

Nada más sale del equipo: los logs técnicos, el Activity Log y la auditoría son solo locales.

## Estadísticas de uso

Sirven para saber qué funciones se usan, cuáles fallan y cuánto tarda en arrancar la aplicación.
Son eventos de tipos cerrados (`crates/telemetry/src/events.rs`). Solo llevan nombres fijos del
código, números y booleanos:

| Evento | Campos |
|---|---|
| `app_started` | `startup_ms`: milisegundos hasta mostrar la ventana |
| `repo_opened` | ninguno (no se dice qué repositorio) |
| `command_invoked` | `command`: acción de la paleta de comandos, como `workspace::Fetch` |
| `operation_finished` | `operation`: tipo de operación de Git, como `commit` o `push`; `result`: `ok`, `stopped` (conflictos), `auth_failed`, `rejected` o `failed`; `background`: si la lanzó la aplicación sola |

Cada envío añade la versión de FreeKraken, el sistema operativo (`linux`, `macos`, `windows`) y
la arquitectura (`x86_64`, `aarch64`).

**No se envía:**
- ningún identificador de la instalación, del usuario, del equipo ni del repositorio, así que el
  servidor no puede saber qué eventos vienen de la misma persona;
- rutas, URLs, nombres de ramas o remotos;
- mensajes de commit, contenido ni mensajes de error.

Los eventos esperan en una cola local (tabla `telemetry_queue` de la base de datos) y se envían
cada 15 minutos como logs OTLP/HTTP. Antes de enviar cada evento se vuelve a comprobar su esquema,
y se descarta cualquier campo que no sea uno de los de la tabla. Sin conexión, la cola guarda como
mucho 5000 eventos y descarta los más viejos.

## Reportes de errores

Solo se reportan los **panics**, es decir, los cierres por un fallo del programa. Los errores
normales de las operaciones (un push rechazado, una red caída) no se reportan, porque su mensaje
puede nombrar rutas o ramas. Se usa el protocolo de Sentry.

El evento se reconstruye con una lista blanca antes de salir (`crates/telemetry/src/crash.rs`):

- **Panic:** el tipo y el mensaje, depurado. Se quita lo que está entre comillas y las palabras
  con `/`, `\` o `@` (rutas, URLs, correos). Los hashes largos se reemplazan por `<hash>`.
- **Pila de llamadas:** funciones, archivos de código relativos al proyecto (`crates/…`) y
  números de línea.
- **Versión** de FreeKraken, **sistema operativo** (nombre y versión), **arquitectura** y
  **versión de Rust**.

Se descartan, entre otros:
- el nombre del equipo, el modelo y el usuario;
- las rutas absolutas;
- las migas de pan y los datos extra.

## Dónde se configura

- Las releases oficiales se compilan con el DSN de Atalaya en `FREEKRAKEN_TELEMETRY_DSN` (un
  secreto del repositorio). Las compilaciones locales no lo traen y no envían nada.
- `privacy.collector_dsn` en `settings.toml` cambia el destino, por ejemplo a un Atalaya propio o
  de pruebas. El formato es `https://<clave>@<host>/<id>`. La clave de ingesta solo permite enviar
  datos, no leerlos.
- Atalaya no guarda la IP de quien envía. Solo la usa, en memoria, para limitar la frecuencia de
  envíos.
