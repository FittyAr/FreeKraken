# Plugins de FreeKraken — guía de desarrollo

Los plugins amplían FreeKraken con comandos, hooks del ciclo de vida,
proveedores del mensaje de commit, columnas del grafo, acciones sobre el diff
y paneles sencillos. Se escriben en **Lua 5.4**, corren en una sandbox y solo
pueden hacer lo que declaran sus permisos.

- Código del runtime, el registro y las herramientas: `crates/plugins`.
- Integración en la ventana: `crates/workspace/src/plugins.rs`,
  `plugin_panel.rs` y `plugin_manager.rs`.
- Plugin de ejemplo completo: `examples/plugins/conventional-commits`.

## Empezar

```bash
freekraken plugin new mi-plugin --author mi-usuario   # crea ./mi-plugin desde la plantilla
cd mi-plugin
freekraken plugin check                               # valida todo antes de probar o publicar
```

Para probarlo en la app: paleta de comandos (Ctrl+Shift+P) → «Plugins…»,
activa el **Modo desarrollador** y pulsa **Instalar desde carpeta…**. Cada
vez que cambies el código, vuelve a instalarlo desde la carpeta (sustituye
la copia instalada y reinicia su hilo).

`new` admite `--dir <carpeta padre>`; `check` y `pack` reciben la carpeta
del plugin (por defecto, la actual).

## Estructura de un plugin

```
mi-plugin/
  manifest.toml      # identidad, permisos y puntos de extensión
  main.lua           # devuelve la tabla del módulo
  lang/en.toml       # textos; un archivo por idioma, todos con las mismas claves
  lang/es.toml
  help/en.md         # ayuda que muestra el gestor (opcional, recomendada)
  help/es.md
  LICENSE
  README.md
  *.lua              # módulos propios, cargados con require("nombre")
```

Límites: 500 archivos, 16 MiB por archivo y 64 MiB en total. No se admiten
archivos ocultos, rutas con `..` ni nombres que solo se distingan por
mayúsculas.

## manifest.toml

```toml
name = "mi-plugin"            # [a-z0-9_-]; único en el registro
version = "1.0.0"             # semver
author = "mi-usuario"         # usuario de GitHub: decide la carpeta del registro
description = "Una frase en el idioma por defecto."
license = "MIT"
homepage = "https://…"        # opcional
min_freekraken = "0.3.0"      # versión mínima de la app
default_language = "en"
languages = ["en", "es"]
icon = "icon.png"             # opcional
screenshots = ["shot.png"]    # opcional
tags = ["commits"]

permissions = ["repo:read"]
requires_trust = false        # true si usa freekraken.process.run
programs = []                 # programas que puede ejecutar en modo de confianza

hooks = ["before_commit"]

[[commands]]
id = "hola"
title = "commands.hola"       # clave de lang/ (o texto literal)
contexts = ["palette", "commit", "branch", "file"]

[commit_message]
title = "provider.title"

[[columns]]
id = "tipo"
title = "columns.tipo"
width = 80                    # píxeles (90 por defecto)

[[diff_actions]]
id = "revisar"
title = "diff.revisar"

[[panels]]
id = "principal"
title = "panels.principal"

[settings.modo]
type = "choice"               # bool, string, integer, number o choice
default = "avisar"
options = ["avisar", "bloquear"]
label = "settings.modo"
description = "settings.modo_ayuda"
```

Los campos desconocidos son un error. `freekraken plugin pack` añade la
tabla `[files]` con el SHA-256 de cada archivo; no la escribas a mano.

### Permisos

| Permiso      | Qué permite |
|--------------|-------------|
| `repo:read`  | `freekraken.repo.*` de lectura: HEAD, ramas, tags, remotos, estado, historial y detalle de commits |
| `repo:write` | `freekraken.repo.run(op)`: pedir operaciones a la app, que pasan por su cola y se pueden deshacer |
| `net:<host>` | `freekraken.http.*` hacia ese host (`net:*.ejemplo.com` cubre los subdominios). Sin redirecciones |
| `fs:<ruta>`  | `freekraken.fs.*` dentro de esa ruta del repo (`fs:.` es todo el repo). Nunca `.git` ni fuera del repo, tampoco por enlaces simbólicos |

La app muestra los permisos al instalar y pide confirmación; al actualizar,
vuelve a preguntar solo por los nuevos. Un plugin con permisos sin aceptar
queda en espera («Aceptar permisos» en el gestor).

**Modo de confianza** (por plugin, lo activa el usuario en el gestor): solo
para plugins con `requires_trust = true`; permite `freekraken.process.run`
con los programas listados en `programs`. **Modo seguro** (global, en el
pie del gestor): prohíbe la red y los programas externos a todos los
plugins, aunque los tengan concedidos.

## main.lua

`main.lua` devuelve una tabla. La app llama a sus funciones según lo que
declara el manifiesto; si declaras algo que no existe, `check` falla.

```lua
local M = {}

M.setup = function() end                      -- opcional, al cargar

M.commands = {
  hola = function(ctx) end,                   -- ctx.target: palette | commit | branch | file
}                                             -- ctx.oid, ctx.name, ctx.remote, ctx.path, ctx.repo

M.hooks = {
  repo_opened = function(ctx) end,            -- ctx.branch
  branch_changed = function(ctx) end,         -- ctx.from, ctx.to
  before_commit = function(ctx)               -- ctx.message, ctx.amend, ctx.staged
    return false, "motivo"                    -- false cancela el commit; true o nada lo deja pasar
  end,
  after_commit = function(ctx) end,           -- ctx.operation
  fetch = function(ctx) end,                  -- también tras un pull
  push = function(ctx) end,
}

M.commit_message = function(ctx)              -- ctx.message, ctx.staged, ctx.unstaged, ctx.branch
  return "feat: …"                            -- nil: no propone nada
end

M.columns = {
  tipo = function(commits)                    -- { {oid, summary, author}, … } (lotes de hasta 300)
    return { [commits[1].oid] = "feat" }      -- oid → texto de la celda
  end,
}

M.diff_actions = {
  revisar = function(ctx) end,                -- ctx.path, ctx.diff (parche unificado), ctx.repo
}

M.panels = {
  principal = {
    render = function(ctx) return { blocks = {} } end,
    on_event = function(event, ctx) return nil end,   -- nil: deja el panel como está
  },
}

return M
```

Todas las llamadas reciben `ctx.repo`, la carpeta del repo de la pestaña
activa (o `nil` si no hay).

### API `freekraken`

| Función | Permiso | Devuelve |
|---|---|---|
| `freekraken.plugin.name`, `.version`, `freekraken.locale` | — | textos |
| `freekraken.settings.<clave>` | — | valor efectivo del ajuste |
| `freekraken.t(clave, {var = valor})` | — | texto traducido (`{var}` se sustituye) |
| `freekraken.log.debug/info/warn/error(…)` | — | al registro de la app (`print` también) |
| `freekraken.notify(texto, nivel)` | — | aviso en la ventana; nivel `info`, `warning` o `error` |
| `freekraken.json.encode(valor)`, `.decode(texto)` | — | |
| `freekraken.ui.open_panel(id)` | — | abre un panel del plugin |
| `freekraken.ui.set_commit_message(texto)` | — | escribe en la caja del commit |
| `freekraken.repo.root()` | `repo:read` | carpeta del repo |
| `freekraken.repo.head()` | `repo:read` | `{branch, oid, detached}` |
| `freekraken.repo.branches()` | `repo:read` | `{ {name, oid, upstream, current, ahead, behind}, … }` |
| `freekraken.repo.tags()`, `.remotes()` | `repo:read` | `{name, oid, annotated}` / `{name, url}` |
| `freekraken.repo.status()` | `repo:read` | `{staged = {…}, unstaged = {…}}` con `{path, status}` |
| `freekraken.repo.log(n)` | `repo:read` | últimos `n` commits desde HEAD (50 por defecto) |
| `freekraken.repo.commit(oid)` | `repo:read` | detalle con cuerpo y archivos |
| `freekraken.repo.run(op)` | `repo:write` | pide una operación (ver abajo) |
| `freekraken.fs.read(ruta)`, `.write(ruta, texto)`, `.exists(ruta)`, `.list(ruta)` | `fs:` | rutas relativas al repo |
| `freekraken.http.get(url, {headers, body})`, `.post(…)` | `net:` | `{status, body}` |
| `freekraken.process.run(programa, {args})` | confianza | `{code, stdout, stderr}` |

Operaciones de `repo.run` (siempre con su deshacer en la app):

```lua
freekraken.repo.run({ kind = "create_branch", name = "x", start = "HEAD", checkout = true })
freekraken.repo.run({ kind = "checkout", branch = "main" })
freekraken.repo.run({ kind = "create_tag", name = "v1", target = "HEAD", message = "…" })
freekraken.repo.run({ kind = "stage", paths = { "a.txt" } })
freekraken.repo.run({ kind = "unstage", paths = { "a.txt" } })
freekraken.repo.run({ kind = "fetch", remote = "origin" })
freekraken.repo.run({ kind = "stash", message = "…" })
```

### Sandbox

Solo están las bibliotecas `string`, `table`, `math`, `utf8` y `coroutine`.
No existen `io`, `os`, `debug`, `package`, `load`, `loadfile`, `dofile`,
`collectgarbage` ni `string.dump`. `require("modulo")` carga
`modulo.lua` (o `a/b.lua` con `require("a.b")`) de la carpeta del plugin.

### Hilos y límites

Cada plugin tiene su hilo y una cola de hasta 32 llamadas; si está llena,
la llamada falla con «el plugin está ocupado». Por defecto cada llamada
dispone de **2 s** de CPU y la máquina Lua de **64 MiB**; las peticiones
HTTP y los programas tienen su propio tope de 20 s, que no cuenta en el de
CPU. Los límites se cambian en Preferencias → Plugins o en `settings.toml`
(`[plugins] time_limit_ms` y `memory_limit_mb`); al cambiarlos, los plugins
se cargan de nuevo.

Si una función lanza un error, se pasa de tiempo o de memoria, el plugin se
**desactiva** (también tras reiniciar) y la app muestra un aviso con el
motivo. Se reactiva desde el gestor. Un `pcall` no evita el límite de
tiempo.

`before_commit` retrasa el commit hasta que responden los plugins que lo
escuchan; si uno falla, el commit sigue adelante.

## Textos, ayuda y ajustes

`lang/<idioma>.toml` es TOML con tablas; las claves se aplanan con puntos
(`[commands] hola = "…"` es `commands.hola`). Los títulos del manifiesto son
claves de estos archivos; si no hay traducción se muestran tal cual. El
idioma se resuelve como el de la app y cae en `default_language`. `check`
exige que todos los idiomas tengan las mismas claves. La clave
`plugin.description` traduce la descripción en el índice del registro.

`help/<idioma>.md` es Markdown y se ve en el gestor con el botón «Ayuda».

Los ajustes se declaran en `[settings.<clave>]` y el gestor dibuja el
formulario (casilla, opciones o campo de texto). Al cambiar uno, el plugin
se reinicia con el valor nuevo en `freekraken.settings`.

## Paneles

Un panel es una lista de bloques que la app dibuja con sus componentes, en
un diálogo que se puede acoplar a la derecha de la ventana. El plugin no toca la interfaz: recibe eventos y devuelve otro
panel.

```lua
return {
  title = "Opcional",
  blocks = {
    { type = "text", text = "Hola", style = "heading" },  -- normal, heading, muted, mono, error
    { type = "list", id = "ramas", items = {
        { id = "main", label = "main", detail = "rama actual" } } },
    { type = "form", id = "datos", submit = "Guardar", fields = {
        { id = "nombre", label = "Nombre", value = "", placeholder = "…" },  -- kind = "text" por defecto
        { id = "activo", label = "Activo", kind = "bool", value = true },
        { id = "modo", label = "Modo", kind = "choice", options = { "a", "b" }, value = "a" } } },
    { type = "button", id = "refrescar", label = "Refrescar" },
  },
}
```

Eventos que recibe `on_event`:

- `{ type = "item", list = "ramas", item = "main" }`
- `{ type = "submit", form = "datos", values = { nombre = "…", activo = true, modo = "a" } }`
- `{ type = "button", id = "refrescar" }`

Límites: 200 bloques, 2000 filas por lista y 64 KiB por texto.

## Dónde aparece cada cosa

- **Comandos**: `palette` en la paleta de comandos; `commit` en el menú de
  un commit del grafo; `branch` en el de una rama local o remota; `file` en
  el de un archivo del WIP o del detalle de un commit.
- **Proveedor del mensaje**: en la paleta, «Mensaje de commit: <título>», y
  como botón en la cabecera de la caja de commit.
- **Columnas**: al final de las columnas del grafo. Se calculan para todos
  los commits cargados, en lotes de hasta 300 (la función se llama una vez
  por lote) y en segundo plano; con cada cambio del repo solo se piden los
  commits nuevos, y todo se recalcula al cambiar los plugins o sus ajustes.
- **Acciones de diff**: en el menú de un archivo del WIP o del detalle de un
  commit y en la barra de la vista de diff; reciben el parche de ese archivo.
- **Paneles**: en la paleta, o con `freekraken.ui.open_panel(id)`. Se abren
  en un diálogo y «Acoplar a la derecha» los deja en la columna derecha.
- **Icono y capturas**: los del manifiesto (`icon`, `screenshots`) se ven en
  el gestor; las del registro se comprueban con su hash de `[files]`. PNG,
  JPEG, WebP, GIF o SVG, de hasta 4 MiB cada una; se muestran seis capturas
  como mucho.

## Publicar en el registro

1. `freekraken plugin check` sin errores.
2. Haz fork del repo y una rama desde `plugin-registry`.
3. `freekraken plugin pack --out <checkout de plugin-registry>`: copia los
   archivos a `registry/plugins/<inicial del autor>/<autor>/<nombre>/`,
   escribe `[files]` y `sha256.sum` y actualiza `registry/index.toml`.
4. PR contra `plugin-registry`. Tras la revisión, la CI firma el manifiesto,
   el índice y la lista de bloqueo con la clave de las releases.

Seguridad del registro:

- `index.toml` y `blocklist.toml` llevan una firma minisign cuyo comentario
  de confianza es `file:<archivo> serial:<n> timestamp:<segundos>`. La app
  rechaza firmas alteradas, seriales menores que el último visto (alguien
  repite un índice viejo) y fechas de más de `registry_max_age_days` (30 por
  defecto; alguien congela el registro para que no llegue un bloqueo).
- Cada `manifest.toml` lleva su firma (`file:plugins/<ruta>/manifest.toml`)
  y la tabla `[files]` con el hash de cada archivo. La app lo comprueba al
  instalar y otra vez al arrancar.
- La lista de bloqueo se aplica al arrancar (también la última guardada, sin
  conexión) y desactiva los plugins o versiones retirados.

En Preferencias → Plugins o en `settings.toml` (`[plugins] registry`) se
cambia de dónde se lee el
registro: una URL base que apunte a la carpeta `registry/` o una carpeta
local (útil para probar un checkout de `plugin-registry`). Las firmas se
comprueban siempre con la clave de las releases incluida en la app, así que
un registro firmado con otra clave solo sirve con una compilación propia.

## Publicar las ramas huérfanas

El repo tiene dos ramas sin historia común con `main`:

- `plugin-template`: la misma plantilla que usa `freekraken plugin new`, con
  `TEMPLATE.md` explicando los marcadores.
- `plugin-registry`: el registro (estructura, `scripts/sign_registry.py`,
  workflows de comprobación y firma, `minisign.pub` y el plugin de ejemplo
  `conventional-commits`).

Están publicadas (2026-12-07) y la CI ya hizo la primera firma con la clave real.
Para publicarlas en un fork, o volver a hacerlo:

```bash
git push origin plugin-template plugin-registry
```

Después, en GitHub:

1. **Settings → Secrets and variables → Actions**: el secreto
   `MINISIGN_SECRET_KEY` ya existe para las releases; los workflows de
   `plugin-registry` lo usan igual (clave sin contraseña).
2. **Settings → Actions → General**: permisos de escritura para
   `GITHUB_TOKEN` (el workflow de firma hace commit de las firmas).
3. Si `plugin-registry` está protegida, permite que `github-actions` haga
   push en ella (o que el workflow abra un PR con las firmas).
4. Ejecuta a mano el workflow **Firmar el registro** (`workflow_dispatch`)
   en la rama `plugin-registry` para la primera firma. Cada lunes se vuelve
   a firmar sola para que el índice no caduque.
5. Comprueba que `https://raw.githubusercontent.com/FittyAr/FreeKraken/plugin-registry/registry/index.toml.minisig`
   existe: desde ese momento el gestor de la app muestra los plugins.

Para regenerar la rama `plugin-template` cuando cambie la plantilla
(`crates/plugins/template`), conservando `TEMPLATE.md`:

```bash
git worktree add /tmp/tpl plugin-template
find /tmp/tpl -mindepth 1 -maxdepth 1 ! -name .git ! -name TEMPLATE.md -exec rm -rf {} +
cp -r crates/plugins/template/. /tmp/tpl/
git -C /tmp/tpl add -A && git -C /tmp/tpl commit -m "Plantilla: …"
git worktree remove /tmp/tpl
```
