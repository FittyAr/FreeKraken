# FreeKraken — Catálogo funcional

Lo que hace la aplicación. Todas las funciones son gratuitas. La columna **F** es la fase en la que se planteó cada una (0 a 6); se conserva como referencia. Lo que falta para la 1.0 está en la [hoja de ruta](PLAN.md#12-hoja-de-ruta).

---

## 1. Repositorios

| ID | Función | F |
|---|---|---|
| REPO-01 | Abrir un repo local con el diálogo del SO (Ctrl+O) o arrastrando una carpeta a la ventana | 1 |
| REPO-02 | Si la carpeta no es un repo, ofrecer «Inicializar aquí». Validar `safe.directory` y ofrecer agregarla | 1 |
| REPO-03 | Gestor de repos: recientes, favoritos, grupos (orden arrastrando su cabecera o desde su menú, color, ocultar) y búsqueda fuzzy | 1 |
| REPO-04 | Indicadores por repo en el gestor: rama, cambios sin commitear y ahead/behind (refresco en segundo plano al abrirlo) | 2 |
| REPO-05 | Alias (nombre visible) por repo y por pestaña | 1 |
| REPO-06 | Quitar repo de la lista, con opción de mover la carpeta a la papelera (con confirmación configurable) | 1 |
| REPO-07 | Repo faltante: localizar, volver a clonar (con la URL guardada del remoto o, si no se conoce, escribiéndola en el diálogo) o quitar (y recuperar worktrees movidos) | 1 |
| REPO-08 | Crear repo nuevo: nombre, descripción, ruta, README, plantilla .gitignore, licencia, .gitattributes, rama por defecto, LFS opcional | 2 |
| REPO-09 | Clonar por URL u `owner/name`: ruta destino (recuerda la última), `--recursive`, protocolos inseguros bloqueados | 2 |
| REPO-10 | Opciones de clonado: shallow (rama, profundidad, desde fecha), blobless, sparse checkout, flags personalizados | 3 |
| REPO-11 | Clonar desde la lista de repos de una cuenta conectada (agrupados por propietario, archivados marcados) | 4 |
| REPO-12 | Publicar un repo local en un proveedor (cuenta, organización, nombre, descripción, privado) | 4 |
| REPO-13 | Ajustes del repo: URL de remotos y cuenta asignada, editor de .gitignore, identidad git local/global, uso del fork, firma y `core.hooksPath` (paleta «Ajustes del repo») | 2 |
| REPO-14 | Workspaces locales: conjuntos de repos con clonar, fetch, pull, abrir, localizar y quitar en masa; renombrar y eliminar el grupo; un repo puede estar en varios a la vez | 5 |
| REPO-15 | Mantenimiento del repo (`git maintenance run`, gc) y mantenimiento programado (`git maintenance start`/`unregister`) desde el menú de la pestaña | 5 |
| REPO-16 | Abrir el repo en el gestor de archivos, una terminal externa, un editor externo o la herramienta de diff externa | 2 |
| REPO-17 | Soporte de repos en WSL (Windows): las carpetas `\\wsl.localhost\<distro>\…` usan el `git` de la distribución vía `wsl.exe` (rutas de los argumentos traducidas a Linux y las que devuelve git, de worktrees, `rev-parse` y hooks, de vuelta a `\\wsl.localhost\…`); la terminal integrada abre el shell de la distribución y lanza los agentes dentro de ella (con el `PATH` de su shell de inicio de sesión); la terminal externa «WSL» abre la distribución del repo; la detección de agentes ve los procesos de la distribución | 5 |
| REPO-18 | Soporte de repos shallow y de sparse checkout en modo cono (activar, editar carpetas, reaplicar, desactivar; también al clonar); indicador de clon superficial en la pestaña y «completar la historia» desde su menú | 3 |

## 2. Pestañas y ventana

| ID | Función | F |
|---|---|---|
| TAB-01 | Una pestaña por repo: nueva (Ctrl+T), cerrar (Ctrl+W, clic central), ir a la 1–8 o a la última (Ctrl+9), ciclar con Ctrl+Tab | 1 |
| TAB-02 | Reordenar arrastrando; tooltip con la ruta; menú: alias, cerrar, cerrar otras, abrir en gestor de archivos | 1 |
| TAB-03 | Página de nueva pestaña: recientes, favoritos, buscar, abrir, clonar e inicializar | 1 |
| TAB-04 | Restaurar pestañas al arrancar, por perfil | 1 |
| TAB-05 | Grupos de pestañas de worktrees del mismo repo (borde común; se mueven y cierran juntas; desactivable) | 3 |
| TAB-06 | Pestaña Launchpad fija a la izquierda | 4 |
| TAB-07 | Barra de título propia con menú de la app en Windows y Linux; menú nativo en macOS | 0 |
| TAB-08 | Zoom de 80 % a 300 % y pantalla completa | 0 |
| TAB-09 | Instancia única: abrir una ruta o URL reenvía a la ventana existente; el socket sigue al perfil activo | 5 |

## 3. Grafo de commits

| ID | Función | F |
|---|---|---|
| GRAPH-01 | Una fila por commit, el más nuevo arriba; carriles de color (paleta de 10 colores estables por carril); curvas en merges y forks | 1 |
| GRAPH-02 | Nodos con el avatar del autor (proveedor, Gravatar o iniciales, configurable); merges como punto pequeño | 1 |
| GRAPH-03 | Columnas: Ramas/Tags, Grafo, Mensaje (por defecto); Autor, Fecha, SHA (opcionales). Reordenar, redimensionar y ocultar; guardado por repo | 1 |
| GRAPH-04 | Etiquetas de refs con el color del carril: icono local o de proveedor remoto; local y remoto en una sola etiqueta si apuntan al mismo commit; marca en HEAD; «+N» al hover | 1 |
| GRAPH-05 | Nodo **WIP** arriba, unido a HEAD con línea punteada, con conteo de cambios; nombre de stash editable en la fila | 1 |
| GRAPH-06 | Nodos de stash enganchados a su commit base | 1 |
| GRAPH-07 | Filas WIP para otros worktrees con cambios (doble clic abre el worktree) | 3 |
| GRAPH-08 | Fila de conflicto durante un merge o rebase | 3 |
| GRAPH-09 | **Ghost labels**: al seleccionar o pasar el cursor sobre un commit, muestra traslúcida la rama más cercana; doble clic hace checkout | 1 |
| GRAPH-10 | Resaltar los commits de una rama al pasar el cursor sobre ella; atenuar el resto (desactivable) | 1 |
| GRAPH-11 | **Ocultar / Solo** ramas, remotos, tags y stashes (solo afecta a la vista) | 1 |
| GRAPH-12 | **Fijar rama a la izquierda** (carril 0) y saltar a la rama fijada | 1 |
| GRAPH-13 | Visibilidad inteligente: solo la rama actual, su rama objetivo y sus upstreams | 3 |
| GRAPH-14 | Carga perezosa: N commits iniciales (por defecto 2 000, mínimo 500) y «mostrar todos» | 1 |
| GRAPH-15 | Búsqueda (Ctrl+F) por mensaje, SHA y autor, con resaltado; Enter va a la siguiente coincidencia y Esc limpia | 1 |
| GRAPH-16 | Filtro de autor (persona o grupo de emails) | 1 |
| GRAPH-17 | Multiselección: Ctrl+clic suma o quita commits (dos → diff entre ellos; más → diff combinado); Mayús+clic selecciona un tramo → diff combinado de N commits (Mayús+↑/↓ lo amplía o lo encoge); WIP + commit → diff contra el árbol de trabajo | 1 |
| GRAPH-18 | Indicadores de commits y tags sin publicar | 2 |
| GRAPH-19 | Insignia de firma (verificada, no verificada, desconocida) con detalle al hover | 3 |
| GRAPH-20 | Atribución de co-autores (recuento en el nodo) y bots (nodo cuadrado) en el grafo y el detalle | 2 |
| GRAPH-21 | Minimapa del grafo y operadores de búsqueda (`author:`, `message:`, `file:`, `after:`, `before:`, `is:merge`, `@me`), combinables con texto libre (adelantado a la Fase 1) | 1 |
| GRAPH-22 | Notes, prefetch refs y refs ambiguas en el grafo: las de prefetch como etiqueta de su commit, las de notes como marca del commit anotado (la nota se lee en el detalle), las ambiguas con un aviso; cada tipo se puede ocultar | 1 |

## 4. Panel izquierdo

| ID | Función | F |
|---|---|---|
| LEFT-01 | Secciones plegables con contador y «+» al hover: Local, Remoto, Worktrees, Pull Requests, Issues, Tags, Stashes, Submódulos, Gitflow | 1 (PR/Issues en 4) |
| LEFT-02 | Filtro del panel (Ctrl+Alt+F); `origin/` filtra por remoto | 1 |
| LEFT-03 | Ramas agrupadas en carpetas por prefijo `/`; ahead/behind respecto al upstream; marca en la rama actual | 1 |
| LEFT-04 | Remotos con icono del proveedor; «+» añade un remoto (URL o elegir de la lista de forks) | 2 |
| LEFT-05 | Iconos de ocultar y solo por elemento; ocultar o mostrar todo por sección | 1 |
| LEFT-06 | Mostrar u ocultar secciones (clic derecho en un encabezado); doble clic maximiza una sección; redimensionar | 1 |
| LEFT-07 | Multiselección (Shift / Ctrl) para acciones masivas: borrar ramas locales, borrar ramas remotas en su remoto, publicar o borrar tags y descartar stashes, cada sección con su barra | 2 |
| LEFT-08 | Doble clic en una rama hace checkout; en un tag, salta a su commit | 1/2 |
| LEFT-09 | Tooltips: PR asociado, revisores, estado de CI, anotación del tag, ruta del worktree | 1/4 |
| LEFT-10 | Panel plegable (Ctrl+J) | 1 |

## 5. Cambios, staging y commit

| ID | Función | F |
|---|---|---|
| STAGE-01 | Listas de archivos sin stagear y stageados, con icono de estado (modificado, nuevo, borrado, renombrado, conflicto), etiqueta LFS y submódulos | 2 |
| STAGE-02 | Vista por ruta o por árbol; «ver todos los archivos» con filtro (todos los de `HEAD` en árbol bajo la lista de cambios; un clic abre el historial, y el menú, el blame o el editor) | 2 |
| STAGE-03 | Stagear o quitar del stage por archivo (hover, tecla S/U), todo (Ctrl+Shift+S / Ctrl+Shift+U) o por selección múltiple | 2 |
| STAGE-04 | Stagear, quitar del stage o descartar por **hunk** y por **línea** (clic, arrastrar rango, asa de hunk en el margen) | 2 |
| STAGE-05 | Descartar archivo, selección o todo: los archivos se mueven a la papelera del SO (recuperable), con confirmación configurable | 2 |
| STAGE-06 | Ignorar archivo, extensión o carpeta (se escribe en .gitignore); «ignorar y dejar de seguir» | 2 |
| STAGE-07 | Filtro de cambios (texto y tipo: sin stagear, stageados, nuevos, modificados, borrados, renombrados, en conflicto) y confirmación al commitear archivos ocultos por el filtro | 2 |
| STAGE-08 | Aviso de archivos grandes (> 100 MiB) con sugerencia de LFS | 2 |
| STAGE-09 | Aviso de finales de línea (CRLF/autocrlf) y de cambios solo de espacios | 2 |
| STAGE-10 | Vista sin cambios con acciones sugeridas: abrir en editor o gestor de archivos, publicar rama, crear PR, ver stash | 2 |
| COMMIT-01 | Mensaje con resumen y descripción, contador de longitud y aviso configurable | 2 |
| COMMIT-02 | Autocompletado: `@` usuarios, `#` issues/PRs, `:` emoji (también en los comentarios de PRs e issues) | 4 |
| COMMIT-03 | Co-autores como campo propio (trailers `Co-authored-by`): selector del historial y del `.mailmap`, entrada manual de autores desconocidos y recuperación al enmendar, con avatares | 2 |
| COMMIT-04 | Opciones: amend, push tras el commit (recordado por repo), saltar hooks (`--no-verify`), signoff, commit vacío, corrector ortográfico (diccionarios Hunspell del sistema o de la carpeta `dictionaries`; no se incluye ninguno, pero se descargan desde la app: Preferencias › Git o el aviso de la caja de commit cuando falta el de un idioma; repositorio de diccionarios de LibreOffice fijado en un commit, licencia visible antes de descargar y SHA-256 comprobado) | 2 |
| COMMIT-05 | Plantilla de mensaje de commit por repo | 2 |
| COMMIT-06 | Commit (Ctrl+Enter); stagear todo y commitear (Ctrl+Shift+Enter); botón dinámico («Commit de N archivos», «… y push», «Commit y merge» con un merge a medias sin conflictos) | 2 |
| COMMIT-07 | Editar el mensaje de HEAD en el panel de detalle (amend de solo mensaje) | 2 |
| COMMIT-08 | Deshacer el último commit (soft reset; el mensaje vuelve al cuadro) | 2 |
| COMMIT-09 | Avisos: rama protegida en el proveedor o en las preferencias, sin permiso de escritura (ofrecer fork), reglas del repo (patrón de mensaje, email), email que no coincide con ninguna cuenta; en Bitbucket (Cloud y Data Center) por sus restricciones de push y en Azure DevOps por sus directivas de rama y la validación de emails | 4 |
| COMMIT-10 | Identidad: config global o local, o una identidad por cuenta gestionada por la app (con `includeIf`; puede cambiar solo el nombre o solo el email, y se quita con la cuenta) | 2/4 |
| COMMIT-11 | Borradores de mensaje persistidos por repo y rama | 2 |
| COMMIT-12 | Advertir al commitear archivos que aún tienen marcadores de conflicto, o que añaden un token, una clave privada o un `.env` (se mira en el equipo; desactivable) | 3 |
| COMMIT-13 | Restaurar uno o varios archivos desde cualquier commit al árbol de trabajo | 3 |

## 6. Detalle de commit, diff, historial y blame

| ID | Función | F |
|---|---|---|
| DIFF-01 | Panel de detalle: SHA copiable, padres, autor y committer con avatar, fechas, co-autores, mensaje completo expandible, +/− por archivo, insignia de firma, PR mergeado | 1 |
| DIFF-02 | Modos **Hunk / Inline / Split**; vista de diff o de archivo completo | 1 |
| DIFF-03 | Resaltado de sintaxis y resaltado intra-línea a nivel de palabra | 1 |
| DIFF-04 | Ocultar cambios de espacios (desactiva el staging parcial mientras está activo) | 1 |
| DIFF-05 | Expandir contexto por hunk (arriba y abajo) o el archivo completo | 1 |
| DIFF-06 | Ajuste de línea, números de línea, tamaño de tabulación, minimapa del archivo, cambio anterior/siguiente | 1 |
| DIFF-07 | Buscar en el diff (Ctrl+F) | 1 |
| DIFF-08 | Diff de imágenes: lado a lado, deslizar, piel de cebolla y diferencia (png, jpg, gif, webp, bmp, ico, avif, svg rasterizado) | 1 |
| DIFF-09 | Archivos binarios: «abrir con el programa predeterminado»; info del puntero LFS (OID, tamaño) | 1 |
| DIFF-10 | Diffs enormes: límite suave con «mostrar de todos modos» y límite duro | 1 |
| DIFF-11 | Diff de submódulo (en commits y en los cambios del WIP): SHA anterior → nuevo, estado sucio, «abrir repo» | 1 |
| DIFF-12 | Revertir un hunk de un commit ya hecho | 3 |
| DIFF-13 | Menú contextual del diff: copiar, seleccionar todo, stagear, quitar del stage o descartar líneas, expandir; en el de un commit, revertir líneas, historial y blame | 2 |
| DIFF-14 | Abrir en la herramienta de diff externa (Ctrl+D) | 3 |
| HIST-01 | Historial de un archivo (sigue renombres): lista de commits con diff o archivo completo | 1 |
| HIST-02 | Blame: anotación por línea o bloque, color por autor (las dos opciones se recuerdan entre sesiones), clic para ir al commit | 1 |
| HIST-03 | Buscador fuzzy de archivos para historial o blame (Ctrl+Shift+H) | 1 |
| HIST-04 | Comparar con una rama: listas «detrás» y «adelante», con predicción de conflictos y llamada a mergear | 3 |

## 7. Ramas

| ID | Función | F |
|---|---|---|
| BR-01 | Crear rama desde HEAD, otra rama, un commit, un tag o un issue (Ctrl+B); nombre inline o en diálogo; sanitizado y validación con la regla del repo (`freekraken.branchPattern`, una expresión regular en la configuración de git) | 2 |
| BR-02 | Checkout (doble clic o menú); si hay cambios: preguntar, llevarlos a la rama nueva, o hacer stash en la rama actual (configurable) | 2 |
| BR-03 | Diálogo «tus cambios locales se sobrescribirían» con stash o descartar (y stash automático al repetir un pull o un merge) | 2 |
| BR-04 | Checkout de una rama remota: crea una local con seguimiento o, si ya existe y solo está por detrás, la avanza | 2 |
| BR-05 | Renombrar (aviso si ya está publicada), borrar local, remota o ambas, borrar en masa; aviso si tiene un PR abierto | 2 |
| BR-06 | Establecer o cambiar el upstream | 2 |
| BR-07 | Fast-forward de otra rama sin hacer checkout | 2 |
| BR-08 | Fast-forward automático tras el fetch de las ramas locales que siguen a su upstream | 2 |
| BR-09 | Poda automática (opt-in) de ramas mergeadas con upstream eliminado; no toca las protegidas | 4 |
| BR-13 | Ramas protegidas en el equipo (Preferencias › Git, con `*`): aviso al commitear en ellas y confirmación obligatoria antes de un force push o de borrarlas | 2 |
| BR-10 | Checkout de un commit (HEAD separado) con confirmación y aviso permanente para volver a la rama o crear una | 2 |
| BR-11 | Selector rápido de ramas (fuzzy) en el breadcrumb de la barra de herramientas | 1 |
| BR-12 | Progreso de checkout en repos grandes | 2 |

## 8. Merge, rebase y reescritura de historia

| ID | Función | F |
|---|---|---|
| OP-01 | Mergear una rama en la actual (Ctrl+Shift+M), con indicador limpio/conflictos/calculando por rama (`merge-tree`) | 3 |
| OP-02 | Squash-merge en la rama actual | 3 |
| OP-03 | Actualizar desde la rama por defecto (o upstream si es fork) | 3 |
| OP-04 | Rebase de la rama actual sobre otra (Ctrl+Shift+E), con vista previa de N commits y aviso de force-push | 3 |
| OP-05 | Rebase sobre un commit; «rebasear N commits seleccionados sobre <rama>» | 3 |
| OP-06 | **Rebase interactivo visual**: pick, reword, squash, fixup, drop, edit; reordenar arrastrando; teclas P, R, S, F, D, E; restablecer, cancelar, iniciar | 3 |
| OP-07 | Cherry-pick de un commit o de varios seleccionados en el grafo, de merges (`-m 1`), hacia otra rama (soltando el commit, o la selección entera, sobre ella) o hacia una rama nueva | 3 |
| OP-08 | Revert de un commit (también de merges) | 3 |
| OP-09 | Reset de la rama a un commit: soft, mixed o hard (con aviso) | 3 |
| OP-10 | Squash de N commits seleccionados con mensaje editable (se juntan tras el más antiguo); revert de varios a la vez; reordenar commits arrastrándolos en el grafo (soltarlos sobre otro commit los deja justo encima) | 3 |
| OP-11 | **Arrastrar y soltar** en el panel izquierdo y en el grafo: rama sobre rama o sobre un commit (merge, rebase) | 3 |
| OP-12 | Banner de operación en curso con continuar, abortar y saltar; banners de éxito con «Deshacer» | 3 |
| OP-13 | **Deshacer / rehacer** de varios niveles para commit, amend, checkout, reset, merge, rebase, cherry-pick, revert, squash, borrar rama (local o publicada), remoto o stash, y descartar (Ctrl+Z / Ctrl+Y) | 2 |
| OP-14 | Detección de conflictos con una rama objetivo: indicador en la barra con acción de merge o rebase | 3 |
| OP-15 | Gitflow sin la extensión, con comandos `git`: inicializar (nombres, prefijo de tag), iniciar y terminar feature, release y hotfix (borra la rama o la conserva en features, rebase sobre develop en features, mensaje del tag; si se detiene por conflictos, termina al continuar el merge) | 3 |
| OP-16 | Parches: crear desde un commit, varios commits (uno tras otro en un solo archivo) o archivos (un archivo de un commit, o los cambios del árbol de trabajo de uno o de varios elegidos a la vez); aplicar un `.patch` como commits o solo en el árbol de trabajo | 3 |
| OP-17 | Más acciones al soltar: rebase interactivo, fast-forward, reset, crear PR; rama local sobre remota (push, upstream, push + PR); commits sobre rama (cherry-pick) | 3 |

## 9. Conflictos

| ID | Función | F |
|---|---|---|
| CONF-01 | Lista de archivos en conflicto bajo el aviso de la operación (fuera del panel de cambios), con estado resuelto o pendiente, abrir la herramienta y tomar un lado | 3 |
| CONF-02 | **Herramienta de 3 paneles**: A (actual) arriba a la izquierda, B (entrante) arriba a la derecha, salida editable abajo; botones por hunk y checkbox por línea (y una columna por lado en los conflictos de Jujutsu con más de dos); navegar entre archivos en conflicto; guardar = marcar resuelto y stagear; buscar (Ctrl+F) en los tres lados y en la salida | 3 |
| CONF-03 | Resolución rápida: tomar actual o tomar entrante, por archivo | 3 |
| CONF-04 | Conflictos delete/modify: conservar o eliminar; binarios y de submódulo: ver o abrir cada versión (tamaños o commits) y conservar una | 3 |
| CONF-05 | Abrir en la herramienta de merge externa o en el editor | 3 |
| CONF-06 | Mensaje de merge pre-rellenado; banner para reabrir el diálogo de conflictos | 3 |
| CONF-07 | Detección de marcadores de conflicto (`git diff --check`) | 3 |
| CONF-08 | Sugerencia de resolución con IA dentro de la herramienta de conflictos: una propuesta por bloque, con explicación y nivel de confianza, que se acepta o rechaza bloque a bloque o todas a la vez (opcional) | 5 |

## 10. Stash

| ID | Función | F |
|---|---|---|
| STASH-01 | Crear stash (con nombre desde el campo WIP), pop, aplicar, borrar, editar el mensaje, ocultar | 2 |
| STASH-02 | Stash parcial (archivos o hunks seleccionados) y aplicar archivos sueltos de un stash | 2 |
| STASH-03 | Ver los cambios de un stash (lista de archivos + diff) | 2 |
| STASH-04 | Stash automático al cambiar de rama (según la estrategia elegida en BR-02), asociado a la rama | 2 |
| STASH-05 | Mensaje de stash generado con IA (opcional) | 5 |

## 11. Tags

| ID | Función | F |
|---|---|---|
| TAG-01 | Crear tag ligero o anotado en un commit; anotar uno existente | 2 |
| TAG-02 | Push de tags (individual o `--follow-tags`); indicador de tags sin publicar: los que apuntan a commits sin publicar y los que no tiene ninguno de los remotos (`git ls-remote --tags` de cada remoto en segundo plano, sin preguntar credenciales; los remotos que no responden no cuentan) | 2 |
| TAG-03 | Borrar tag local, remoto o ambos | 2 |
| TAG-04 | Crear rama desde un tag; merge o rebase desde un tag; anotación al hover | 2/3 |
| TAG-05 | Sugerencia del siguiente tag a partir del anterior (semver) | 5 |

## 12. Remotos y sincronización

| ID | Función | F |
|---|---|---|
| SYNC-01 | Botón dividido de pull: fetch all, pull (ff si es posible), pull (solo ff), pull (rebase), con opción por defecto configurable | 2 |
| SYNC-02 | Push con `--set-upstream` cuando hace falta; publicar rama | 2 |
| SYNC-03 | Force push con `--force-with-lease` y confirmación (con «no volver a preguntar») | 2 |
| SYNC-04 | Push rechazado por commits nuevos en el remoto: diálogo «hacer pull y reintentar» | 2 |
| SYNC-05 | Barra de progreso ponderada por etapas en fetch, pull, push y clone, también para LFS | 2 |
| SYNC-06 | Auto-fetch configurable (0–240 min) con `--prune`; «último fetch hace X» | 2 |
| SYNC-07 | Añadir, editar, renombrar y quitar remotos | 2 |
| SYNC-08 | Fetch con `--recurse-submodules=on-demand` | 3 |
| SYNC-09 | Rechazo por push protection del proveedor: mostrar las ubicaciones de los secretos, los enlaces de remediación y las opciones de bypass que ofrezca el proveedor | 4 |
| SYNC-10 | Re-autenticación cuando faltan scopes (por ejemplo, workflows) o SSO/SAML | 4 |

## 13. Autenticación y credenciales

| ID | Función | F |
|---|---|---|
| AUTH-01 | Shim askpass y credential helper propios (el ejecutable se registra como último `credential.helper`: responde solo con lo que la app ya sabe y olvida lo rechazado); respuestas desde el llavero o con un diálogo; nunca prompts en operaciones en segundo plano | 2 |
| AUTH-02 | Credenciales HTTPS genéricas por host (usuario + contraseña o token) guardadas en el llavero cuando git no tiene credential helper, solo si la operación sale bien; «olvidar todas» | 2 |
| AUTH-03 | SSH: passphrases de claves (opcionalmente guardadas), hosts desconocidos con huella, uso del ssh-agent del sistema | 2 |
| AUTH-04 | Gestión de claves SSH: generar ed25519, copiar la clave pública, subirla al proveedor conectado, usar una siempre (`core.sshCommand`) y, en Windows, elegir el OpenSSH del sistema | 4 |
| AUTH-05 | Certificados autofirmados: confiar por sesión o de forma persistente (por servidor, con aviso), CA propia global o por repo (`http.sslCAInfo`); lo que se acepta es el certificado concreto (clave pública fijada) y el aviso sale también al clonar | 2 |
| AUTH-06 | Proxy del sistema (incluido PAC) exportado a git: variables de entorno, GNOME, KDE, Windows y macOS, o proxy manual o ninguno (preferencias › Red); con PAC o WPAD, el proxy de cada servidor de los remotos abiertos y de la URL de un clonado nuevo (`http.<servidor>.proxy`, con `proxyres`; en Linux necesita JavaScriptCoreGTK y, si falta, se avisa en vez de ir sin proxy en silencio); las demás conexiones de la app (proveedores, IA, avatares, plugins, diccionarios, actualizaciones) usan el mismo | 2 |
| AUTH-07 | Opción de usar Git Credential Manager | 2 |
| AUTH-08 | Firma GPG, SSH y X.509: selector de clave, firmar commits y tags por defecto, ruta del programa GPG, allowed-signers, generar clave GPG; para todos los repos o para uno | 3 |

## 14. Submódulos, worktrees, LFS y hooks

| ID | Función | F |
|---|---|---|
| SUB-01 | Lista de submódulos con su estado (sin inicializar, desincronizado, en conflicto): añadir (URL + ruta), inicializar, actualizar, editar, abrir (y «cerrar submódulo» para volver al padre), borrar | 3 |
| SUB-02 | Submódulos desincronizados: commitear (registrar el commit actual) o descartar (volver al registrado); opción de mantenerlos siempre actualizados (`submodule.recurse`) | 3 |
| WT-01 | Worktrees: crear desde una rama, un commit o un PR; abrir en la pestaña actual o en una nueva; renombrar o mover; bloquear y desbloquear; quitar (y opcionalmente borrar su rama, la local o también la publicada, si sus commits están en otra) | 3 |
| WT-02 | Selector de worktrees en la barra; estado WIP y ahead/behind por worktree | 3 |
| LFS-01 | Detectar LFS, inicializarlo (instalar hooks) y actualizar filtros globales desactualizados | 3 |
| LFS-02 | Seguir un patrón (menú contextual → .gitattributes, o el diálogo Git LFS de la pestaña, que también deja de seguirlos); bloquear y desbloquear archivos (también forzando); pull y prune; etiqueta LFS en archivos; progreso de LFS | 3 |
| LFS-03 | Aviso de archivos que deberían estar en LFS | 3 |
| HOOK-01 | Ejecutar hooks (pre-commit, prepare-commit-msg, commit-msg, post-commit, pre-rebase, post-checkout, post-merge, post-rewrite, pre-push) con el entorno del shell de login del usuario (se puede releer sin reiniciar) | 2 |
| HOOK-02 | Progreso en vivo del hook con botón de abortar (la última línea de salida del commit o del push en la barra de estado y la completa en un diálogo); diálogo de fallo (abortar o «Commit sin hooks»); salida en el Activity Log | 2 |
| HOOK-03 | `core.hooksPath` o ruta de hooks por repo | 2 |

## 15. Integraciones de hosting

| ID | Función | F |
|---|---|---|
| HOST-01 | Proveedores: GitHub (+ Enterprise Server), GitLab (+ self-managed), Bitbucket (Cloud + Data Center), Azure DevOps (+ Server), Forgejo/Gitea | 4 |
| HOST-02 | Varias cuentas por proveedor; asignación de cuenta por repo; cerrar sesión conservando o borrando asignaciones | 4 |
| HOST-03 | Token personal, u OAuth con una aplicación propia registrada en el proveedor (flujo de dispositivo en GitHub, GitLab y Azure DevOps con Microsoft Entra ID; flujo de código con vuelta a loopback en Bitbucket Cloud); tokens de vida corta con refresco; diálogos de token inválido o caducado | 4 |
| HOST-04 | Detectar la versión y capacidades de las instancias self-hosted | 4 |
| HOST-05 | Avatares del proveedor (también los de Bitbucket Data Center, que se piden con la sesión de la cuenta) y logotipo del proveedor en los remotos (Simple Icons; Azure DevOps, con iniciales) | 4 |
| HOST-06 | «Ver en el proveedor»: repo, rama, commit, archivo, comparar; crear issue en el proveedor; respeta la ruta de contexto de Bitbucket Data Center | 4 |
| FORK-01 | Crear fork (también al hacer push sin permisos); añadir el remoto `upstream` automáticamente | 4 |
| FORK-02 | Comportamiento del fork: contribuir al padre o uso propio (afecta a la base de los PRs, al autocompletado de issues y a «actualizar desde») | 4 |
| PR-01 | Sección Pull Requests en el panel izquierdo: «mis PRs», «todos», filtros personalizados (texto, `autor:` y `revisor:`); iconos de CI y review; borrador | 4 |
| PR-02 | Crear PR: título y descripción (plantillas; IA opcional), revisores, asignados, etiquetas, borrador, aviso de conflictos; PRs apilados | 4 |
| PR-03 | Vista del PR: editar título, descripción, rama de destino, borrador, revisores, asignados y etiquetas (lo que la API de cada proveedor admite), comentarios, estado de los checks, sugerencias de código (de una en una o varias en un solo commit, con confirmación y la oferta de publicar la rama después), merge del PR (merge, squash o rebase) | 4 |
| PR-04 | Previsualizar el PR dentro de la app (diff de la punta del PR contra su base común con la rama destino) | 4 |
| PR-05 | Checkout de un PR (también desde forks, por URL o por la ref del PR sin remotos temporales; las ramas `pr/N` de PRs que ya no están abiertos se podan) o en un worktree nuevo | 4 |
| PR-06 | Insignia del PR de la rama actual con el estado combinado; popover de checks con pasos de los jobs, ver online y relanzar los fallidos o todos; los pasos en GitHub, GitLab, Bitbucket Pipelines, builds de Azure DevOps y Gitea Actions (no en Bitbucket Data Center, cuya API de builds no los tiene) | 4 |
| PR-07 | «Ver cambios de #N» y navegación por la pila de PRs (el árbol entero, también cuando sobre un PR hay varios), con «rebasear la pila» (rebase con `--update-refs` sobre la base traída, cada otra cima con `--onto` desde la rama de la que sale, las ramas que falten en local creadas desde el remoto, y push con `--force-with-lease`); al crear se sugiere apilar | 4 |
| ISS-01 | Sección Issues: GitHub, GitLab, Jira (JQL), Azure Boards, Trello; filtros; preview al hover; crear issues en Jira y tarjetas en Trello desde la app | 4 |
| ISS-02 | Detalle del issue: editar título, descripción, estado y asignado; comentar. En Jira y Trello el detalle es de lectura, con su descripción en formato, abrir en la web y crear la rama | 4 |
| ISS-03 | Crear issue; crear una rama para el issue (con icono de vínculo) | 4 |
| LP-01 | **Launchpad**: pestañas PRs, Issues, WIPs, Todo y Pospuestos; columnas (actualizado, estado, título, autor, repo y rama, acciones); fijar y posponer; vistas filtradas guardadas | 4 |
| NOTIF-01 | Notificaciones del SO, opcionales por tipo: checks fallidos, reviews (aprobado, comentado, cambios pedidos), comentarios en mis PRs; opcionalmente también con la ventana cerrada (la app se oculta o minimiza en lugar de salir); al hacer clic se abre un diálogo con «ir al PR» y «relanzar checks» | 4 |
| NOTIF-02 | Notificaciones dentro de la app (toasts) con posición configurable | 2 |

## 16. Productividad

| ID | Función | F |
|---|---|---|
| CMD-01 | **Paleta de comandos** (Ctrl+Shift+P o F1; Ctrl+P va a una pestaña, un repo o una rama): fuzzy, contextual según el estado del repo, con comandos parametrizados («Checkout <rama>», «Blame <archivo>», «Cambiar a perfil <nombre>») | 1 (completa en 5) |
| CMD-02 | Buscador de repos (Ctrl+Shift+O) y breadcrumb de repo y rama con búsqueda | 1 |
| TERM-01 | Terminal integrada por repo o worktree, con pestañas, autocompletado de comandos git (Ctrl+Espacio: subórdenes, ramas, etiquetas y remotos), fuente, cursor y shell configurables, «matar todas»; con lector de pantalla expone el historial y anuncia la salida nueva | 5 |
| EDIT-01 | Editor integrado: editar, guardar (Ctrl+S), «guardar y stagear», encoding (con detección, y reabrir o guardar con otra elegida a mano), preview de Markdown, crear y borrar archivos; los cambios sin guardar se protegen al abrir otro archivo, cerrar la pestaña o la ventana, cambiar de perfil, reiniciar o salir | 5 |
| EXT-01 | Editores externos detectados por SO (VS Code, VSCodium, Cursor, Zed, Sublime, JetBrains, Neovim, Kate, GNOME Text Editor, Emacs, Notepad++, Xcode, …) + editor personalizado (ruta + args con `%TARGET_PATH%`); «Abrir con…» | 2 |
| EXT-02 | Shells y terminales externas detectadas por SO (GNOME Console, Konsole, Kitty, Alacritty, WezTerm, Ghostty, Windows Terminal, PowerShell, Git Bash, WSL, iTerm/Terminal, Warp, …) + personalizada | 2 |
| EXT-03 | Herramientas de diff y merge externas (Beyond Compare, Meld, KDiff3, P4Merge, Kaleidoscope, FileMerge, Araxis, o la configurada en git) | 3 |
| CLI-01 | CLI `freekraken [ruta]`, `freekraken open <ruta>`, `freekraken clone [-b rama] <url\|owner/name>` (abre el diálogo de clonado; `owner/name` se busca en las cuentas conectadas); instalación en el PATH (en Windows, desde el instalador o el alias de ejecución del paquete MSIX) | 5 |
| CLI-02 | Esquema de URL `freekraken://open?repo=…&branch=…&pr=…&file=…` (también `path=`), `clone?url=…&branch=…` y `focus` | 5 |
| PROF-01 | Perfiles: ajustes, pestañas, integraciones e identidad git separados (un gitconfig global por perfil que incluye el del usuario); nombre, avatar e indicador en la barra de título; cambio rápido y renombrado; llavero propio por perfil (sobrevive al renombrado) | 5 |
| LOG-01 | **Activity Log**: pestañas Aplicación y Repositorio; hora, descripción, duración y, al desplegar la fila, el comando y su salida | 0/2 |
| LOG-02 | Ver logs, errores y rendimiento; paquete de soporte sin datos personales; registro de auditoría exportable a JSONL | 0 |

## 17. IA (opcional, BYOK, desactivada por defecto)

| ID | Función | F |
|---|---|---|
| AI-01 | Proveedores: OpenAI, Anthropic, Gemini, Azure OpenAI, endpoint compatible con OpenAI (Ollama, LM Studio, OpenRouter); modelo por función; instrucciones personalizadas | 5 |
| AI-02 | Generar mensaje de commit desde los cambios stageados (respeta el patrón de mensaje del repo); aviso antes de sobrescribir; botón de detener | 5 |
| AI-03 | Explicar un commit, un rango, los cambios de trabajo o los cambios de una rama | 5 |
| AI-04 | Generar título y descripción de PR; mensaje de stash | 5 |
| AI-05 | Componer commits: dividir lo stageado en varios commits con mensajes, que el usuario revisa y edita, también por bloques (hunks) de un mismo archivo; se valida que cada archivo o bloque esté en un solo commit y se aplican sobre un índice temporal, sin tocar lo no stageado | 5 |
| AI-06 | Ayuda con conflictos (ver CONF-08) | 5 |
| AI-07 | Vista previa del contenido que se envía, con redacción de secretos (el contenido de `.env`, claves y certificados no se envía nunca); registro de uso local (fecha, función, proveedor, modelo y tamaños; nunca el contenido) | 5 |

## 18. Preferencias

Cada cambio se aplica y se guarda al momento, en `settings.toml`.

| Sección | Contenido |
|---|---|
| General | Idioma, reabrir las pestañas, fetch automático (0 a 240 minutos), commits iniciales del grafo, confirmar al quitar un repo |
| Perfil | Descripción, avatar e identidad de git del perfil; cambio de perfil |
| Apariencia | Tema, densidad, avatares o iniciales, fechas absolutas y su formato, zoom, fuente y tamaño del código, nombres en la barra de herramientas, reducir las animaciones, agrupar pestañas de worktrees, posición de las notificaciones |
| Grafo y diff | Columnas, resaltado, marcas laterales, refs ocultas, firmas; modo de diff, contexto, ajuste y números de línea, tabulación, modo de imagen |
| Git | Pull por defecto, cambios locales al cambiar de rama, confirmar descartar y force push, firma, signoff, ramas protegidas, aviso de secretos, rama inicial de los repos nuevos, ejecutable de git, fast-forward y poda tras el fetch, herramientas de diff y merge, tags con el push, corrector y diccionarios, entorno del shell |
| Git › Conexiones seguras y Red | Credenciales guardadas, certificados aceptados, CA propia; proxy y Git Credential Manager |
| Git › Servicios de hosting y Avisos | Cuentas, claves SSH, frecuencia de refresco, aplicaciones OAuth propias; avisos del sistema por tipo y seguir en segundo plano |
| Herramientas | Editor, terminal externa, agentes de código; terminal integrada (shell, fuente, tamaño, interlineado, cursor, historial, anuncios) |
| IA | Proveedor, modelo general y por función, clave, instrucciones, vista previa, redacción de secretos, uso |
| Plugins | Activar, modo seguro, modo desarrollador, registro y límites |
| Privacidad | Datos de uso (con su cola a la vista), informes de fallos, avatares remotos, retención y exportación de los registros, actualizaciones, nivel de los logs y paquete de soporte |
| Por repo | Identidad, firma, remotos, cuenta, uso del fork, hooks, plantilla de commit, gitflow, LFS y sparse checkout, desde el menú de la pestaña |

## 19. Onboarding y ciclo de vida

| ID | Función | F |
|---|---|---|
| ONB-01 | Bienvenida: configurar nombre y email de git, primeros pasos y consentimiento de telemetría | 5 |
| ONB-02 | Vista sin repos: clonar, crear, añadir, tutorial | 1 |
| ONB-03 | Repo tutorial guiado: stagear → commit → merge → push → rama → publicarla → integrarla como un PR, contra un remoto bare local, con la parte de la interfaz resaltada y avance al detectar el paso hecho | 5 |
| UPD-01 | Auto-update desde la última release estable, verificado con minisign; la variante de la tienda de Microsoft se actualiza por la tienda; en macOS se reemplaza el `.app` entero; aviso con «Reiniciar ahora» tras actualizar; paquete MSIX para la tienda en el flujo de release | 5 |
| UPD-02 | Diálogo «Acerca de» (paleta y versión de la barra de estado): versión, plataforma y git, enlaces de soporte, copiar la información para un reporte, buscar actualizaciones a mano, licencia propia y lista filtrable de librerías de terceros con su licencia | 5 |
| ERR-01 | Diálogos de error con acciones: lock file, hook fallido, git no encontrado (descargar o volver a comprobar), safe.directory, editor o shell no encontrado (reintentar o abrir Preferencias), fallo al mover a la papelera (reintentar o borrar definitivamente) | 2 |

## 20. Agentes, Jujutsu y plugins

| ID | Función | F |
|---|---|---|
| AGENT-01 | Tarjeta de estado por worktree: rama y base, cambios, último commit, commits por delante y por detrás de la base y si el agente de su terminal sigue activo, terminó o se lanzó a mano (en un shell de la terminal integrada, en una terminal externa con la carpeta de trabajo dentro del worktree o dentro de la distribución de un worktree de WSL); también en el panel izquierdo; se actualiza con el vigilante de archivos; la terminal del agente vuelve a un shell al terminar | 6 |
| AGENT-02 | Crear un worktree para una tarea (rama nueva desde la base elegida y carpeta) y abrirlo en una pestaña o en una terminal con uno de los agentes de `[[tools.agents]]` (línea de comando con `{task}` y `{path}`, sin proveedor por defecto) | 6 |
| AGENT-03 | Revisar el diff del worktree contra su rama base en la vista de comparación, fusionarlo (merge, squash o rebase; aunque la base no esté en ningún worktree, con `git merge-tree` si no hay conflictos) o descartarlo (guardando también, si se pide, los archivos ignorados), con deshacer que recrea el worktree, sus cambios sin commitear y los ignorados guardados | 6 |
| JJ-01 | Detectar repos jj colocados, ofrecer la vista jj y volver a la vista Git del mismo repo en cualquier momento; grafo de changes (change id, descripción, autor, bookmarks, conflictos, working copy commit), operation log y diff de un change con la vista de diff (merges: combinado o contra cada padre); conflictos de un change con sus marcadores, resolución por lado, con un archivo del disco (binarios) y a tres vías (base y lados a la vista, cada lado en su columna también con más de dos, resultado editable, guardado en el change aunque no sea el working copy); inicializar jj desde la paleta y colocar un repo no colocado al abrirlo | 6 |
| JJ-02 | Mutaciones con el binario `jj`: nuevo change, describir, editar, squash (en el padre o en un destino), split por archivos o por bloques y líneas (también renombrados, borrados y copias; binarios, enteros), rebase, abandonar, bookmarks (crear, mover, borrar, seguir), fetch y push, deshacer y rehacer integrados con los de la app, restaurar o revertir desde el operation log | 6 |
| PLUG-01 | Registro de plugins en la rama huérfana `plugin-registry`: índice y lista de bloqueo firmados con minisign, con serial y fecha (se rechazan los repetidos, viejos o alterados); firma en CI con `scripts/sign_registry.py`; rama publicada y firmada con la clave real | 6 |
| PLUG-02 | Gestor de plugins: buscar, instalar (verificando firma y `sha256.sum`), actualizar, desactivar y desinstalar; permisos declarados con confirmación, modo de confianza, modo seguro, ajustes, ayuda e instalar desde carpeta (modo desarrollador); icono y capturas (las del registro se comprueban con su hash firmado); sección en Preferencias (los cambios recargan los plugins en segundo plano) | 6 |
| PLUG-03 | Runtime Lua en sandbox (un hilo por plugin, límites de tiempo y memoria) con puntos de extensión: comandos, menús, hooks, mensaje de commit (paleta y botón en la caja de commit), columnas del grafo (todos los commits cargados), acciones del diff (menús de archivo y barra del diff) y paneles declarativos (en un diálogo o acoplados a la derecha) | 6 |
| PLUG-04 | Plantilla (`plugin-template`) y comandos de desarrollo `freekraken plugin new | check | pack`; guía en `docs/PLUGINS.md` y plugin de ejemplo `conventional-commits` | 6 |

---

## Fuera de alcance

- Funciones que necesitan un servidor propio: parches compartidos en la nube, vista de equipo, workspaces en la nube, detección de solapamiento con el trabajo no publicado de compañeros.
- Panel de ejecución de CI completo (los checks del PR sí están incluidos).
- Revisión de código línea por línea de PRs dentro de la app (se enlaza al proveedor). Puede reconsiderarse después de 1.0.
