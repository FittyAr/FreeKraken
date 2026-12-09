# FreeKraken — Especificación de interfaz

Tema oscuro por defecto, interfaz densa pero cómoda y centrada en el grafo. Los IDs remiten a [FEATURES.md](FEATURES.md).

---

## 1. Estructura de la ventana

```
┌───────────────────────────────────────────────────────────────────────────────────────────┐
│ ☰  📁  [⚡ Launchpad] [repo-a ×] [repo-b ×] [+] ▾                                    (perfil) │  barra de pestañas
├───────────────────────────────────────────────────────────────────────────────────────────┤
│ repo-a ▾ / main ▾ │ ↶ ↷ │ ⇣Pull▾ ⇡Push │ ⑂Rama │ ⊟Stash ⊞Pop │ LFS▾ │ >_ │  ⚠ objetivo  🔍 │  barra de herramientas
├──────────────┬──────────────────────────────────────────────────────────┬────────────────┤
│ 🔎 filtro    │ RAMA/TAG        │ GRAFO   │ MENSAJE              │ AUTOR │ FECHA │ SHA │  │ [Commit|Stash] │
│              ├─────────────────┼─────────┼──────────────────────┼───────┼───────┼─────┤  │                │
│ ▾ LOCAL   3  │                 │  ◌      │ // WIP  ✎3 +1 −0     │       │       │     │  │ Sin stagear (3)│
│   ✓ main ↑1  │ [💻✓ main]      │  ●      │ Ajusta layout        │ ana   │ 2m    │ a1b2│  │  M src/a.rs    │
│   ▸ feature/ │                 │  ●─╮    │ Merge PR #12         │ luis  │ 1h    │ c3d4│  │  A src/b.rs    │
│ ▾ REMOTO  1  │ [⭘ origin/dev]  │  │ ●    │ Agrega tests         │ ana   │ 3h    │ e5f6│  │ [Stagear todo] │
│   ▸ origin   │                 │  ●─╯    │ Refactor parser      │ luis  │ 1d    │ 0789│  │ Stageados (0)  │
│ ▸ WORKTREES  │ [🏷 v1.2.0]     │  ●      │ Release 1.2.0        │ ana   │ 2d    │ abcd│  │ ────────────── │
│ ▸ PULL REQ.  │                 │  ⊟      │ stash: WIP en dev    │       │       │     │  │ Resumen        │
│ ▸ ISSUES     │                 │  ⋮      │                      │       │       │     │  │ Descripción ✨ │
│ ▸ TAGS       │                 │         │                      │       │       │     │  │ ☐Amend ☐Push   │
│ ▸ STASHES    │                 │         │                      │       │       │     │  │ [Commit 2 arch]│
│ ▸ SUBMÓDULOS │                 │         │                      │       │       │     │  │                │
├──────────────┴──────────────────────────────────────────────────────────┴────────────────┤
│ >_ terminal (opcional, por repo)                                                          │
├───────────────────────────────────────────────────────────────────────────────────────────┤
│ ⚡ 3 PRs · 1 review │ fetch hace 2 min │ ⟳ Activity Log │                  100 % ▾ │ v1.0.0  │  barra de estado
└───────────────────────────────────────────────────────────────────────────────────────────┘
```

- **Columnas principales:** panel izquierdo (redimensionable, Ctrl+J) | área central (grafo, o la vista que la reemplace) | panel derecho (redimensionable, Ctrl+Shift+J).
- **Vistas que reemplazan al grafo** mientras están abiertas (Esc las cierra): diff o archivo, historial, blame, herramienta de conflictos, rebase interactivo, vista de PR, vista de issue.
- **Terminal** abajo, opcional, por repo o worktree.
- **Notificaciones** como toasts (posición configurable) y del SO.

## 2. Barra de pestañas (TAB-*)

De izquierda a derecha:

1. Menú de la app (☰) en Windows y Linux; menú nativo en macOS.
2. Botón del gestor de repos (Ctrl+Alt+O).
3. Pestaña Launchpad.
4. Pestañas de repos, con alias, indicador de cambios y botón × al hover.
5. **+** abre la página de nueva pestaña.
6. **▾** lista todas las pestañas.

Lado derecho: indicador del perfil y cambio de tema. Las preferencias (⚙) y las cuentas están en la barra de herramientas.

Las pestañas de worktrees del mismo repo se agrupan con un borde común.

## 3. Barra de herramientas

Botones en orden. Los nombres se quitan en Preferencias › Apariencia, y entonces cada botón lleva su texto al pasar el cursor:

| # | Elemento | Comportamiento |
|---|---|---|
| 1 | Breadcrumb `repo ▾ / rama ▾` | Selectores fuzzy de repo y rama; el de rama incluye la pestaña de PRs |
| 2 | Selector de worktree | Solo si el repo tiene worktrees |
| 3 | ↶ Deshacer / ↷ Rehacer | Tooltip con la operación que se va a deshacer o rehacer |
| 4 | **Pull ▾** | Botón dividido: fetch all, pull (ff si es posible), pull (solo ff), pull (rebase), y la opción por defecto. Muestra ↓N |
| 5 | **Push** | ↑N; si no hay upstream, pasa a «Publicar»; force-with-lease cuando hace falta. Barra de progreso integrada |
| 6 | Rama | Crea una rama en HEAD con un campo inline |
| 7 | Stash / Pop | Stash de todo y pop del último |
| 8 | LFS ▾ | Solo si LFS está activo: pull, prune, seguir un patrón |
| 9 | Sparse ▾ | Solo si sparse checkout está activo |
| 10 | >_ Terminal | Muestra u oculta la terminal integrada |
| — | Lado derecho | Indicador de rama objetivo y conflictos previstos (OP-14), insignia del PR actual con estado de checks (PR-06), búsqueda |

Con un submódulo abierto, aparece el botón «Cerrar submódulo».

## 4. Panel izquierdo (LEFT-*)

- Filtro arriba (Ctrl+Alt+F).
- **Secciones** en orden por defecto: Local · Remoto · Worktrees · Pull Requests · Issues · Tags · Stashes · Submódulos · Gitflow.
  - Cada encabezado tiene contador, «+» al hover y menú contextual (ocultar o mostrar secciones; ocultar o mostrar todo).
  - Doble clic en un encabezado maximiza la sección.
- **Filas:** icono, nombre, ahead/behind (↑1 ↓2) e iconos de ocultar (👁) y solo (◎) al hover. Ocultos en gris, solo en acento.
- **Ramas** agrupadas en carpetas por prefijo `feature/`, `fix/`, … La rama actual lleva ✓.
- **PRs:** número, título, icono de CI (✓ ✗ ●) y de review, avatar del autor; borradores atenuados.

## 5. Grafo de commits (GRAPH-*)

### Geometría

| Elemento | Medida inicial (ajustable con la densidad) |
|---|---|
| Alto de fila | 28 px (compacto 22 px, cómodo 32 px) |
| Ancho de carril | 16 px |
| Nodo con avatar | 22 px de diámetro, anillo de 2 px del color del carril |
| Nodo de merge | Punto de 8 px |
| Líneas | 2 px; curvas Bézier en forks y merges |
| Nodo WIP | Círculo hueco con borde punteado, unido a HEAD por una línea punteada |
| Nodo de stash | Cuadrado redondeado con icono de caja |

### Paleta de carriles

Diez colores propios, elegidos para el contraste sobre fondo oscuro y claro. El índice del color es estable por rama mientras la rama exista.

| Índice | Oscuro | Claro |
|---|---|---|
| 0 | `#4FB3FF` | `#0B73C9` |
| 1 | `#A78BFA` | `#6D4AE0` |
| 2 | `#F472B6` | `#C2256F` |
| 3 | `#FB923C` | `#C25A0C` |
| 4 | `#FACC15` | `#A37F00` |
| 5 | `#4ADE80` | `#178A45` |
| 6 | `#2DD4BF` | `#0E8A7C` |
| 7 | `#60A5FA` | `#2A5FC1` |
| 8 | `#F87171` | `#C42B2B` |
| 9 | `#E879F9` | `#A21CAF` |

### Etiquetas de refs

- Píldoras con fondo tintado del color del carril.
- Iconos: 💻 local, logo del proveedor para remotos, 🏷 tag, ⑂ worktree, PR #N.
- Local y remoto en el mismo commit se combinan en una sola píldora con ambos iconos.
- Varias refs en un commit: se muestra la principal + «+N», que se expande al hover.

### Interacción

- **Clic** selecciona y abre el detalle en el panel derecho; **doble clic** en una etiqueta hace checkout.
- **Shift o Ctrl + clic** hace multiselección (GRAPH-17).
- **Hover** en una rama resalta su camino y atenúa el resto; en un commit muestra un ghost label con la rama más cercana.
- **Nodos de otros worktrees:** los que tienen cambios muestran su propia fila; doble clic abre el worktree. Durante un merge o rebase con conflictos, la fila de arriba lo indica.
- **Encabezado de columnas:** arrastrar para reordenar; arrastrar el borde para redimensionar; arrastrar sobre las líneas del grafo para ensanchar esa columna.
  - El menú ⚙ del encabezado contiene: columnas visibles, visibilidad inteligente, saltar a la rama fijada.
- **Fechas:** relativas («3 h») o absolutas, en el formato elegido en Preferencias.

### Render

- `uniform_list` con un `canvas` por fila que pinta los segmentos de carril de esa fila desde el layout precalculado.
- Avatares cacheados en disco y en memoria (texturas GPUI).

## 6. Panel derecho

### Modo staging (WIP seleccionado)

1. Pestañas: **Commit | Stash**.
2. Cabecera: «N cambios en <rama>», papelera (descartar todo o lo seleccionado), conmutador ruta/árbol, «ver todos los archivos».
3. **Sin stagear (N)** con el botón «Stagear todo»; filas con icono de estado y «Stagear» al hover.
4. **Stageados (N)** con «Quitar todo»; filas con «Quitar» al hover.
5. **Conflictos (N)**, solo durante un merge o rebase.
6. Mensaje:
   - Resumen con contador.
   - Descripción redimensionable.
   - Botón ✨ IA (si está activa).
   - Co-autores con avatares.
7. Opciones: ☐ Amend, ☐ Push tras commit, ☐ Saltar hooks, menú ⋯ (signoff, commit vacío, ortografía).
8. Botón primario: «Commit de N archivos» / «… y push» / «Commit y merge».

### Modo detalle (commit seleccionado)

- SHA (copiar) e insignia de firma.
- Padres, autor y committer con avatar, fecha, co-autores.
- Mensaje completo; en HEAD es editable, con «Actualizar mensaje».
- Lista de archivos (ruta o árbol) con +/−.
- Acciones: explicar (IA), ver en el proveedor.

## 7. Vista de diff y archivo (DIFF-*)

**Cabecera:**

- Ruta del archivo.
- `Hunk | Inline | Split`.
- `Diff | Archivo`.
- Historial · Blame · Editar.
- Ajuste de línea · Ocultar espacios.
- ◀ ▶ cambio anterior y siguiente.
- ✕ cerrar.

**Hunks:** cada encabezado de hunk tiene «Stagear hunk», «Quitar hunk» y «Descartar hunk» (o «Revertir hunk» en un commit histórico).

**Líneas:** clic o arrastre en el margen para seleccionarlas; menú contextual con «Stagear», «Quitar» o «Descartar» las líneas seleccionadas.

**Minimapa** a la derecha con las marcas de los cambios.

**Imágenes:** pestañas «Lado a lado · Deslizar · Piel de cebolla · Diferencia».

## 8. Herramienta de conflictos (CONF-02)

```
┌───────────── A: main (actual) ─────────────┬──────────── B: feature/x (entrante) ────────┐
│ ☐ fn parse(input: &str) {                  │ ☑ fn parse(input: &str, opts: Opts) {       │
│ ☑   validate(input)?;                      │ ☐   check(input)?;                          │
├────────────────────────────────── Salida (editable) ──────────────────────────────────────┤
│ fn parse(input: &str, opts: Opts) {                                                       │
│     validate(input)?;                                                                     │
└───────────────────────────────────────────────────────────────────────────────────────────┘
  ▲ ▼ conflicto 1/3   🔍   Tomar A · Tomar B · Ambos   Abrir externo   [Guardar y marcar resuelto]
```

- Colores separados para A, B y la salida (fondo y borde).
- Las líneas elegidas se insertan en la salida en el orden en que se marcan.
- La salida se puede editar libremente.

## 9. Rebase interactivo (OP-06)

```
 Rebase interactivo: feature/x sobre main                                    [Restablecer]
 ┌────┬──────────┬──────┬───────────────────────────────┬─────────┐
 │ ⋮⋮ │ pick   ▾ │ (av) │ Agrega parser                 │ a1b2c3d │
 │ ⋮⋮ │ squash ▾ │ (av) │   └ Corrige typo              │ e4f5a6b │
 │ ⋮⋮ │ reword ▾ │ (av) │ Agrega tests  ✎               │ c7d8e9f │
 │ ⋮⋮ │ drop   ▾ │ (av) │ ~~Debug temporal~~            │ 0a1b2c3 │
 └────┴──────────┴──────┴───────────────────────────────┴─────────┘
  Teclas: P pick · R reword · S squash · F fixup · E edit · D drop · Alt+↑/↓ mover
                                                     [Cancelar]  [Iniciar rebase]
```

- Arrastrar ⋮⋮ reordena las filas.
- Reword abre un modal con resumen y descripción.
- La misma vista sirve para cherry-pick de varios commits.

## 10. Historial y blame (HIST-*)

- **Historial:** lista de commits del archivo a la izquierda (avatar, resumen, fecha); diff o archivo completo a la derecha.
- **Blame:** gutter con autor y fecha por bloque, color por autor (10 tonos), clic para ir al commit, hover con el mensaje.

## 11. Paleta de comandos (CMD-01)

- Diálogo centrado con un campo de texto y una lista con búsqueda difusa. Cada fila lleva un icono, el texto y, si hace falta, un detalle (ruta, tipo de rama).
- Solo aparecen los comandos que tienen sentido con el estado del repo.
- Según el atajo, se abre con todo (Ctrl+Shift+P), solo con destinos (Ctrl+P), repos (Ctrl+Shift+O), ramas (Ctrl+E) o archivos (Ctrl+Shift+H).
- Los comandos con parámetro se ofrecen ya completos («Checkout de <rama>») o abren la lista de archivos (blame).

## 12. Launchpad (LP-01)

- **Cabecera:** selector de workspace o repos y pestañas `PRs · Issues · WIPs · Todo · Pospuestos · +vista`.
- **Tabla:** actualizado · estado (CI y review) · título · autor y colaboradores · repo y rama · acciones (abrir, checkout, checkout en worktree, ver en el proveedor, fijar, posponer).

## 12 bis. Worktrees y agentes de código (AGENT-01 a AGENT-03)

- **Apertura:** botón «Agentes» de la barra de herramientas, Ctrl+Alt+A o la paleta. Ocupa el área central, como el Launchpad.
- **Tarjeta por worktree** del repo activo: tarea (o carpeta), rama → base, carpeta, cambios sin commitear, último commit con su fecha relativa, ↑ por delante y ↓ por detrás de la base, e insignia «Agente en marcha» (borde verde) o «Agente terminado». Se relee con el vigilante de archivos de cada worktree y con la foto nueva del repo.
- **Acciones:** Abrir (pestaña), un botón por agente configurado (abre la pestaña y lanza el agente en una terminal suya, que lleva su nombre), Revisar (abre el worktree y compara la base común con su árbol de trabajo en la vista de comparación), Fusionar (diálogo con Fusionar, Squash y Rebase) y Descartar (confirmación; quita el worktree y la rama, guarda los cambios sin commitear y Ctrl+Z lo recupera todo).
- **Nueva tarea** (Ctrl+Alt+N): tarea, rama (por defecto `task/<tarea>`), rama base (la actual), carpeta (por defecto `<repo>-<tarea>` junto al repo) y botones «Crear y abrir» o «Crear con <agente>».
- **Agentes:** Preferencias → Herramientas → Agentes de código; cada uno con nombre y línea de comando con `{task}` y `{path}`. No hay ninguno por defecto: la app no depende de ningún proveedor.

## 13. Activity Log (LOG-01)

- Panel que se abre desde la barra de estado, con pestañas «Aplicación» y «Repositorio».
- Cada entrada: hora · icono de resultado · descripción · duración. Al pulsarla se despliega con el comando y su salida, también la de los hooks.

---

## 14. Atajos de teclado por defecto

En macOS, Ctrl se sustituye por ⌘ y Alt por ⌥. Todos los atajos se pueden reasignar en `keymap.toml`.

| Ámbito | Atajo | Acción |
|---|---|---|
| Global | Ctrl+Shift+P · F1 | Paleta de comandos |
| | Ctrl+P | Ir a una pestaña, un repo o una rama |
| | Ctrl+, · Ctrl+/ | Preferencias · lista de atajos |
| | Ctrl+T · Ctrl+W | Nueva pestaña · cerrar pestaña |
| | Ctrl+1…8 · Ctrl+9 | Ir a una pestaña · a la última |
| | Ctrl+Tab · Ctrl+Shift+Tab | Pestaña siguiente · anterior |
| | Ctrl+O · Ctrl+N · Ctrl+Shift+O | Abrir un repo · repo nuevo · cambiar de repo |
| | Ctrl+Alt+O | Gestor de repos |
| | Ctrl+J · Ctrl+Shift+J | Panel izquierdo · panel derecho |
| | Ctrl+= · Ctrl+- · Ctrl+0 · F11 | Zoom +, zoom −, restablecer, pantalla completa |
| | Ctrl+Z · Ctrl+Y / Ctrl+Shift+Z | Deshacer · rehacer |
| | Ctrl+Q | Salir |
| Repo | F5 · Ctrl+R | Recargar |
| | Ctrl+L · Ctrl+Shift+L · Ctrl+Shift+K | Fetch · pull · push |
| | Ctrl+B · Ctrl+E · Ctrl+Shift+B | Nueva rama · cambiar de rama · comparar con una rama |
| | Ctrl+Shift+M · Ctrl+Shift+E · Ctrl+Alt+U | Merge en la actual · rebase de la actual · actualizar desde la rama por defecto |
| | Ctrl+Alt+S · Ctrl+Alt+Shift+S | Stash · pop |
| | Ctrl+Alt+P | Crear un PR |
| | Ctrl+Alt+F · Ctrl+Shift+H | Filtro del panel izquierdo · buscar un archivo para su historial o blame |
| | Ctrl+Shift+A · Alt+O · Alt+T | Abrir en el editor · en el gestor de archivos · en una terminal externa |
| | Ctrl+Alt+A · Ctrl+Alt+N | Worktrees y agentes de código · nueva tarea en un worktree |
| Grafo | J/↓ · K/↑ | Commit siguiente o anterior |
| | Shift+J · Shift+K | Siguiente o anterior en la misma rama |
| | Shift+↓ · Shift+↑ | Ampliar o encoger la selección |
| | Inicio · Fin (también con Ctrl) | Primero · último |
| | Enter | Abrir el diff del commit |
| | Ctrl+F · Esc | Buscar · limpiar la búsqueda |
| Cambios | S · U · Supr · Ctrl+A | Stagear · quitar · descartar · seleccionar todo |
| | Ctrl+Shift+S · Ctrl+Shift+U | Stagear todo · quitar todo |
| | Ctrl+K | Ir al mensaje de commit |
| | Ctrl+Enter · Ctrl+Shift+Enter | Commit · stagear todo y commitear |
| Diff | F7 · Shift+F7 | Cambio siguiente o anterior |
| | Alt+↑ · Alt+↓ | Archivo anterior o siguiente |
| | Espacio | Stagear o quitar las líneas seleccionadas |
| | Ctrl+F · Enter · Shift+Enter · Esc | Buscar en el diff · coincidencia siguiente · anterior · cerrar |
| | Ctrl+D | Herramienta de diff o merge externa |
| | Esc | Cerrar el diff |
| Conflictos | ↑ · ↓ · Ctrl+S | Conflicto anterior o siguiente · guardar y marcar resuelto |
| Rebase interactivo | P R S F E D · Alt+↑/↓ | Acción de la fila · mover la fila |
| Editor | Ctrl+S · Ctrl+Shift+S | Guardar · guardar y stagear |
| Terminal | Ctrl+` · Ctrl+Shift+` | Mostrar u ocultar · nueva terminal |
| | Ctrl+Espacio | Autocompletar comandos de git |
| | Ctrl+Shift+C · Ctrl+Shift+V · Shift+RePág/AvPág | Copiar · pegar · desplazar el historial |
| | Arrastrar · doble clic · triple clic | Seleccionar texto · una palabra · una línea |

---

## 15. Arrastrar y soltar (OP-11)

| Origen → destino | Menú que aparece |
|---|---|
| Rama → rama local | Merge `src` en `dst` · Rebase `dst` sobre `src` · Rebase interactivo · Fast-forward `dst` a `src` · Reset `dst` a este commit · Crear PR `src` → `dst` |
| Rama local → rama remota | Push `src` a `remota` · Establecer upstream · Push y crear PR |
| Rama → sección PRs (+) | Crear PR |
| Commit(s) → rama | Cherry-pick a `rama` |
| Commit → commit | Squash en el destino · Reordenar (insertar antes o después) |
| Archivo (sin stagear) → zona de stageados | Stagear (y a la inversa) |
| Carpeta del SO → ventana | Añadir repo (o inicializar) |
| Pestaña → pestaña | Reordenar |

Durante el arrastre, los destinos válidos se resaltan con el token `drop-target` y los inválidos se atenúan. Esc cancela.

## 16. Menús contextuales

**Commit:**

- Checkout de este commit · Crear rama aquí · Crear worktree aquí.
- Cherry-pick (o «Cherry-pick N commits»).
- Reset `<actual>` a este commit ▸ Soft / Mixed / Hard.
- Revert.
- Rebase `<actual>` sobre este commit · Rebase interactivo desde aquí.
- Squash N commits · Reordenar.
- Editar mensaje (solo HEAD) · Amend.
- Crear tag · Crear tag anotado.
- Copiar SHA · Copiar enlace en el proveedor.
- Comparar con el árbol de trabajo.
- Crear parche · Explicar (IA) · Componer commits (IA, rango).
- Ocultar o Solo (con HEAD separado).

**Rama:**

- Checkout.
- Fast-forward `<actual>` a esta.
- Merge en `<actual>` · Rebase `<actual>` sobre esta · Rebase interactivo.
- Pull · Push · Establecer upstream (rama actual).
- Crear rama aquí · Crear worktree desde esta.
- Renombrar · Borrar local · Borrar remota · Borrar ambas.
- Crear PR · Ver PR · Ver cambios de #N.
- Fijar a la izquierda · Ocultar · Solo.
- Copiar nombre · Copiar SHA.
- Crear tag aquí · Crear parche · Comparar con el árbol de trabajo · Explicar cambios (IA).
- Terminar (solo ramas de gitflow).

**Tag:** Push · Borrar (local, remoto o ambos) · Anotar · Crear rama aquí · Merge · Rebase · Ocultar o Solo · Copiar nombre.

**Stash:** Aplicar · Pop · Borrar · Editar mensaje · Ocultar · Crear rama desde el stash.

**Remoto:** Fetch · Editar URL · Renombrar · Quitar · Ocultar o Solo · Ver en el proveedor.

**Worktree:** Abrir en una pestaña · Abrir en esta pestaña · Renombrar · Bloquear o desbloquear · Mover · Quitar · Quitar y borrar la rama (local, o local y remota).

**Submódulo:** Abrir · Inicializar · Actualizar · Editar · Commitear cambios · Descartar cambios · Borrar.

**Archivo en staging:**

- Stagear o quitar · Descartar.
- Stash del archivo.
- Ignorar ▸ archivo, `*.ext` o carpeta · Ignorar y dejar de seguir.
- LFS ▸ seguir patrón.
- Editar · Borrar · Abrir en editor · Abrir con… · Mostrar en el gestor de archivos.
- Copiar ruta (absoluta o relativa).
- Historial · Blame · Crear parche.
- Tomar actual o entrante (solo con conflicto).

**Archivo en un commit:** Historial · Blame · Restaurar desde este commit · Crear parche · Abrir · Copiar ruta · Ver en el proveedor.

**Pestaña:** Alias · Cerrar · Cerrar otras · Cerrar a la derecha · Abrir en el gestor de archivos · Copiar ruta.

---

## 17. Tokens de tema

Formato JSON de gpui-kit, extendido con estos grupos propios:

| Grupo | Tokens |
|---|---|
| Superficies | `app.bg`, `toolbar.bg`, `tabbar.bg`, `panel.bg`, `panel.bg.alt`, `input.bg`, `border`, `border.section` |
| Texto | `text`, `text.secondary`, `text.disabled`, `text.accent`, `text.bright`, `text.dimmed`, `text.selected` |
| Filas | `row.hover`, `row.selected`, `row.selected.border`, `row.danger`, `row.warning` |
| Estado de refs | `ref.checked-out`, `ref.soloed`, `ref.hidden`, `filter.match`, `sig.verified`, `sig.unverified`, `wip` |
| Drag & drop | `drop.target`, `drop.valid`, `drop.invalid` |
| Grafo | `graph.lane.0` … `graph.lane.9`, `graph.wip`, `graph.stash` |
| Archivos | `file.added`, `file.modified`, `file.deleted`, `file.renamed`, `file.conflicted`, `file.untracked`, `file.ignored` |
| Diff | `diff.added.bg`, `diff.added.word`, `diff.deleted.bg`, `diff.deleted.word`, `diff.hunk.header`, `diff.gutter` |
| Blame | `blame.0` … `blame.9` |
| Conflictos | `conflict.a.bg/border`, `conflict.b.bg/border`, `conflict.output.bg/border` |
| Estadísticas | `stats.added`, `stats.deleted`, `stats.files` |
| Terminal | paleta ANSI de 16 colores + `terminal.bg/fg/cursor/selection` |

**Temas incluidos:** Oscuro (por defecto), Claro, Alto contraste oscuro, Alto contraste claro, y la opción de seguir al sistema.

**Fuentes:**

- UI: Inter (incluida, OFL), con la fuente del sistema como alternativa.
- Código: JetBrains Mono (incluida, OFL), configurable.

**Iconos:** Lucide (ISC).

---

## 18. Accesibilidad

GPUI publica un árbol de accesibilidad (AccessKit) que leen NVDA y Narrador en Windows, VoiceOver en macOS y Orca en Linux (AT-SPI).

- **Nombres:** todo botón tiene nombre. Los que solo muestran un icono usan `.hint(...)` de `freekraken_ui::ButtonHint`, que pone el tooltip y el nombre accesible a la vez. Un test (`icon_only_buttons_have_an_accessible_name`) revisa el código y falla si aparece uno sin nombre.
- **Anuncios:** la barra de estado tiene una región viva que anuncia la operación en curso, cómo terminó (bien, con error o detenida por conflictos) y el avance de las acciones en lote, sin mover el foco.
- **Grafo de commits:** la lista se expone como un cuadro de lista (`ListBox`) con el número de filas, y cada fila como una opción con una frase completa: tipo (commit, merge, stash o cambios sin commitear), SHA corto, mensaje, autor, fecha y las referencias con su tipo («rama actual main», «rama remota origin/main», «etiqueta v1.0»), porque los carriles y los colores no tienen equivalente hablado. La fila seleccionada se marca como seleccionada y como descendiente activo, así que al moverse con ↑/↓ el lector anuncia la nueva fila y su posición («3 de 120»). El texto sale de `graph_view::a11y`, con tests.
- **Terminal:** se expone con el rol de terminal y su título. Cada línea es un nodo de texto hijo (`TextRun`), sin el relleno del final y con los inicios de palabra, y el cursor de la terminal se publica como el cursor de texto; el lector puede leer línea a línea, por palabras o por caracteres. Además de lo que se ve, se exponen las 300 líneas del historial que quedan justo encima, así que se leen sin desplazar la vista (solo se preparan si hay un lector activo). La salida nueva se anuncia sola, con mesura: con la terminal enfocada, tras 0,4 s sin salida (o 4 s si no para), con al menos 2 s entre anuncios; la orden que el usuario acaba de escribir no se repite, y si hay más de tres líneas se dice cuántas son y se leen las tres últimas. Los programas a pantalla completa (editores, paginadores) no se anuncian. Se puede desactivar en Preferencias › Terminal (`terminal.announce_output`). Lo prepara `terminal_view::a11y`, con tests.
- **Teclado:** toda acción está en la paleta de comandos (Ctrl+Shift+P); los paneles se muestran y ocultan con atajos (§14); la terminal se abre, crea y oculta sin ratón.

**Limitaciones conocidas:**

- El grafo es una lista virtual: solo existen en el árbol las filas que se ven. El lector recorre esas y anuncia el total y la posición, pero para llegar a un commit lejano hay que moverse con el teclado (↑/↓, Inicio/Fin, la búsqueda), que desplaza la lista. El dibujo de carriles y uniones no se describe más allá de «merge».
- La terminal expone 300 líneas de historial; lo anterior se lee desplazándolo (Mayús+RePág). GPUI 0.3.15 (gpui-kit 0.12) no tiene notificaciones de texto añadido para los `TextRun`, así que el anuncio de la salida nueva va por una región viva (`LiveRegion`) oculta dentro de la terminal, que solo existe mientras tiene el foco. Saber qué es nuevo es una heurística: se buscan las últimas líneas ya vistas en la salida actual; si la pantalla se borró o salió más de lo que se mira, se cuenta todo como nuevo. Las líneas de más de 255 caracteres no llevan inicios de palabra, porque AccessKit los guarda como `u8`; el lector usa entonces sus propias reglas.
- El adaptador de Linux (AT-SPI, `accesskit_unix`) solo publica el árbol cuando hay un lector activo (Orca). En macOS y Windows lo publican VoiceOver, NVDA y Narrador.
- Los tests comprueban los textos y nodos que se generan (`graph_view::a11y`, `terminal_view::a11y`) y el ritmo de los anuncios, no el árbol completo de una ventana. Se revisó si se podía: en GPUI 0.3.15, el motor por defecto de gpui-kit 0.12, la accesibilidad de una ventana solo se activa cuando la plataforma llama a los callbacks que recibe `a11y_init`, y la plataforma de test deja ese método vacío (la implementación por defecto de `PlatformWindow`). Así `Window::is_a11y_active()` es siempre falso en los tests y `Window::debug_a11y_tree_json()` no devuelve nada. El otro motor de gpui-kit (gpui-fast) sí la activa en los tests con `GPUI_A11Y_ACTIVE=1`, pero no sirve cambiar de motor solo para probar: las features de Cargo se unifican y la app entera pasaría a usarlo. Cuando el motor por defecto permita activarla en la ventana de test, se puede añadir un test del árbol completo. Con un lector real conviene revisar a mano el grafo y la terminal en cada sistema.
- El orden de tabulación entre paneles sigue el de los componentes de gpui-kit.
