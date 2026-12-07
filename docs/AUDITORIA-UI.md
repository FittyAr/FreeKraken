# Auditoría de la interfaz — FreeKraken 0.1.1 (publicada como 1.0.1)

Fecha: 2026-12-06 · Compilación: `target/debug` de `main` (`c85a378`) · Linux (X11 bajo Xwayland).

La app se usó como lo haría una persona: con el ratón y el teclado sobre la ventana real, sin tocar el código. Se trabajó con varios repos a la vez: un repo `demo` con ramas, tags, conflictos y un logo binario; un clon de `demo`; un worktree de `demo`; un repo `tercero`. Como hosting se usó un Forgejo 11 local en Docker (`127.0.0.1:3300`) con dos usuarios: autor y revisor. Cada operación se comprobó después en disco con `git` y, si correspondía, en el servidor con su API.

Severidades:

- **Crítico**: cierra la app, toca datos fuera de lo pedido o bloquea una función entera.
- **Alto**: la función falla o engaña al usuario.
- **Medio**: molesta o confunde, pero hay forma de seguir.
- **Menor**: texto, pulido.

## Estado de las correcciones (2026-12-06)

Todos los hallazgos críticos (C1–C7) y altos (A1–A11) están corregidos, con tests que fallan sin la corrección. Lo que quedaba de los medios y menores se resolvió así:

- **Textos de gpui-kit en inglés.** gpui-kit no trae español, pero comparte el idioma activo con la app y acepta traducciones externas. `locales/gpui-kit.yml` le da sus 124 textos en español. Entre ellos:
  - las líneas sin cambios del diff;
  - las etiquetas de la herramienta de conflictos;
  - «Buscar…» en Preferencias.

  Un test avisa si una versión nueva de gpui-kit añade o quita textos.
- **No reproducidos al volver a probar.**
  - La barra del diff ya no se corta con el tamaño de ventana de la prueba.
  - «Explicar con IA» ahora solo aparece con la IA configurada, y así no se volvió a probar.
  - El tooltip del nombre de archivo ya no tapa el menú contextual.
  - La lista de Recientes muestra todos los repos de la base de datos.
- **Actualización automática.** Sigue activada por defecto, y ahora la primera instalación pregunta. Lo hacen el instalador de Windows, `install.sh` e `install.ps1`.
- **«OK» de fusionar un PR (A1).** Se volvió a probar con un Forgejo local: un solo clic fusiona el PR, el panel pasa a «Fusionado» y el fetch trae el commit de merge.
Además del arreglo directo, se añadió lo siguiente:

- **Recientes:** distinguen «No encontrado» de «No es un repositorio».
- **Pestañas:** dos pestañas con el mismo nombre añaden la carpeta que las contiene.
- **Diff del WIP:** menú contextual para stagear, quitar o descartar las líneas seleccionadas o el archivo, y una pista que explica que se eligen líneas en el margen.
- **Ramas para un issue:** el nombre ya no rompe las tildes («botón» → `boton`).
- **Cuentas:** el token se escribe oculto, con un botón para mostrarlo. Si un servidor propio usa http y no se indicó la URL de la API, el error lo explica.
- **Preferencias:** las variables de entorno `FREEKRAKEN_*` que no son preferencias, como las de los instaladores, ya no hacen rechazar la configuración.

---

## Críticos

### C1. Enter en cualquier diálogo de texto cierra la app (panic)
- **Pasos:** «Rama» → escribir un nombre → Enter. Lo mismo en renombrar, crear tag y cualquier diálogo de `prompt_text` o `prompt_fields`.
- **Resultado:** panic por reentrada de la entidad y la app se cierra. Con el botón «Aceptar» funciona.
- **Pista:** `crates/workspace/src/git_actions.rs` (`prompt_text` ~196, `prompt_fields` ~219). El callback de `subscribe_in` llama a `this.update(...)` dentro de una actualización de la misma entidad. Se llama desde `repo_tools.rs:578`, `ref_menu.rs:251,266,374,497` y `git_actions.rs:158`. Habría que diferir con `cx.defer` / `window.defer` o despachar una acción.

### C2. «Crear un repositorio…» hace `git init` sin validar la carpeta
- **Pasos:** paleta → «Crear un repositorio…» → elegir una carpeta existente (en la prueba, el HOME).
- **Resultado:** crea `~/.git` sin preguntar. Después la app intenta abrir el HOME como repo y la UI se cuelga.
- **Pista:** `crates/workspace/src/repo_tools.rs:387` (`init_repository`). Falta comprobar:
  - si la carpeta ya está dentro de un repo;
  - si es el HOME o una raíz;
  - si no está vacía (en ese caso, confirmar).

### C3. Los servidores propios con puerto nunca se asocian a la cuenta
- **Pasos:** añadir una cuenta Gitea/Forgejo con host `127.0.0.1:3300` → abrir un repo con remoto `http://127.0.0.1:3300/...`.
- **Resultado:** las secciones PR e Issues quedan vacías y no se puede crear un PR. Funciona solo si la cuenta se da de alta con el host sin puerto.
- **Pista:** `crates/hosting/src/remote.rs` (`split_url` descarta el puerto) y `crates/workspace/src/hosting.rs:131-165` (`resolve_hosting` compara `a.host` con el host sin puerto).

### C4. Nuevo PR: la rama destino por defecto es `origin/main` y da 404
- **Pasos:** crear un PR desde cualquier rama (se reprodujo dos veces).
- **Resultado:** el servidor responde 404 porque la base debe ser `main`. Se pierde lo escrito en el formulario.
- **Esperado:** usar el nombre de la rama remota sin el prefijo del remoto y conservar el formulario si falla.

### C5. Cherry-pick que queda vacío: el banner dice «Sin conflictos» y «Continuar» falla en silencio
- El Activity Log dice que hay conflictos (en realidad el commit quedó vacío).
- No hay forma de salir desde la UI salvo «Abortar». Debería ofrecer «Saltar» o «Commit vacío».

### C6. Enter en el diálogo de credenciales hace fallar el push
- **Resultado:** `unable to read askpass response`. Con «Aceptar» funciona.

### C7. La instancia única no funciona
- **Pasos:** con la app abierta, ejecutar `freekraken <ruta>` con el mismo `--data-dir`.
- **Resultado:** arranca un segundo proceso sobre la misma base de datos. Las sesiones se pisan y se pierden pestañas al cerrar.
- `docs/PLAN.md` (Fase 5) da esta función por hecha.

---

## Altos

### A1. Clics ignorados de forma intermitente
- **Cuándo pasa:** tras cerrar un diálogo o al terminar una operación en segundo plano, el primer clic en un botón no hace nada.
- **Casos observados:**
  - «Deshacer» justo después de confirmar un reset duro;
  - «Stash» tras cancelar el rebase interactivo: tres clics sin efecto hasta hacer clic en el grafo;
  - «OK» del diálogo «Fusionar pull request»;
  - «Crear rama para la issue» tras publicar un comentario.
- **Efecto:** parece que la app está colgada.
- **Hipótesis:** un re-render (refresco del repo o del hosting) entre el *mouse down* y el *mouse up* cambia el hitbox y GPUI no reconoce el clic.

### A2. Push desde la rama de un PR publica una rama nueva
- **Pasos:** en el clon, PR #3 → «Cambiar a la rama del PR» → Push.
- **Resultado:** se crea la rama local `pr/3` sin upstream. El push publica `origin/pr/3` en el servidor en lugar de actualizar `2-fallo-al-dividir-por-cero`, que es la rama del PR.
- **Esperado:** si el PR es del mismo repo, hacer checkout de la rama de origen con su upstream; si viene de un fork, configurar `pushRemote`.

### A3. El Launchpad duplica elementos con varias pestañas del mismo remoto
- **Pasos:** abrir el repo original, su clon y un worktree (los tres con el mismo `origin`) → Launchpad.
- **Resultado:** el issue #2 aparece tres veces. Hay que deduplicar por repo remoto y número.

### A4. Las credenciales no se recuerdan
- Cada push pide usuario y contraseña; en la sesión se pidieron más de cinco veces.
- El token de la cuenta de hosting no se usa para Git por HTTPS.
- «Crear pull request» hace un push extra que vuelve a pedirlas, aunque la rama ya esté publicada y al día.

### A5. Rebase interactivo con cambios sin commitear
- **Resultado:** se rellena el diálogo (por ejemplo, reescribir un mensaje), se pulsa «Empezar rebase» y Git falla («Tienes cambios sin marcar»). El diálogo se cierra y lo escrito se pierde.
- **Esperado:** avisar antes de abrir el diálogo u ofrecer autostash.
- Tampoco avisa al reescribir commits ya publicados en el remoto.

### A6. Revisiones de PR
- No hay UI para aprobar ni pedir cambios.
- Las reviews hechas desde el servidor no aparecen en el detalle del PR.
- «Fusionar» no avisa si hay cambios pedidos.

### A7. Fusionar un PR
- **Confirmación:**
  - no tiene «Cancelar», solo «OK»;
  - no dice el método elegido: el texto es el mismo para «Fusionar», «Squash y fusionar» y «Rebase y fusionar».
- **Después de fusionar** (en el servidor el squash quedó bien):
  - el panel no muestra el estado «fusionado» y sigue ofreciendo «Cambiar a la rama del PR» y comentar;
  - no se hace fetch, así que `origin/main` queda atrás en el grafo.

### A8. Issues
- El detalle no muestra comentarios: ni los que ya existen ni el que se acaba de publicar, aunque este sí llega al servidor.
- No se puede crear, cerrar ni editar un issue desde la app. No hay «+» en la sección ni comando en la paleta (ISS-02 e ISS-03 de `docs/FEATURES.md`). El cliente de hosting ya sabe crearlos.

### A9. Historial de archivo con el diff en modo «Dividido»
- **Resultado:** las líneas salen vacías; solo se ven los números. En «Unificado» se ven bien.
- La barra del diff también queda cortada («Dividi…»).

### A10. Con zoom al 120 % la columna SHA se parte en dos líneas
- El hash ocupa dos líneas y se monta sobre las filas vecinas del grafo.

### A11. Deshacer un commit no restaura su mensaje en la caja de commit

---

## Medios

### Inicio y apertura de repos
- La pestaña Inicio dice que no hay repos, mientras la barra y los paneles siguen actuando sobre el repo anterior.
- Recientes:
  - la lista está incompleta;
  - conserva la carpeta personal del usuario (que se abrió tras C2).
- Abrir por línea de comando una carpeta que no es un repo sale con código 0 sin decir nada. No ofrece «Inicializar aquí».

### Menús y paleta
- La paleta no depende del contexto: ofrece «Continuar» y «Abortar la operación en curso» sin ninguna operación en curso.
- Los menús de commit y de rama ofrecen cosas que no aplican:
  - fusionar, hacer cherry-pick o rebase de commits que ya están en la rama actual;
  - fusionar o hacer squash de una rama ya fusionada;
  - borrar en el remoto un tag que no existe allí.

### Acciones sin confirmar o sin validar
- Borrar una cuenta de hosting no pide confirmación.
- No se sanea el nombre de rama: se aceptan espacios y caracteres no válidos, y el error llega desde Git.
- Borrar una rama que no está fusionada en HEAD solo muestra «¿Borrar?». El aviso de Git aparece después, en el Activity Log.

### Atajos y selección
- Faltan atajos: Ctrl+Mayús+Enter, Ctrl+T, Ctrl+Mayús+S y Ctrl+Mayús+U.
- No encontré cómo stagear líneas sueltas en el diff del WIP, ni un menú contextual en el diff. `docs/PLAN.md` (Fase 2) los da por hechos.

### Activity Log
- En una prueba anterior no se actualizó en vivo; en la última sí. Hay que revisarlo.
- Mezcla entradas de todos los repos abiertos sin indicar de cuál es cada una.

### Preferencias y búsqueda
- Al cambiar el idioma en caliente, el placeholder «Filtrar (Ctrl+Alt+F)» del panel izquierdo queda en el idioma anterior.
- La búsqueda del grafo (Ctrl+F):
  - Esc no la limpia cuando el foco ya no está en el campo;
  - sigue atenuando el grafo al seleccionar otros commits.

### Otros
- Al ocultar y volver a mostrar los paneles (Ctrl+J, Ctrl+Mayús+J), el izquierdo reaparece bastante más ancho que antes.
- Al renombrar una rama se conserva el upstream antiguo (`feature/producto` → `origin/feature/multiplicar`). Es lo que hace Git, pero un push posterior iría a la rama vieja: convendría avisar.
- Observación de privacidad: «Actualizar automáticamente» viene activado. No viola la regla de telemetría, pero hace peticiones de red sin que el usuario lo haya pedido.

---

## Menores

### Textos en inglés
- «15 unchanged lines» en el diff.
- Etiquetas de la herramienta de conflictos.
- «Username for 'http://…'» en el diálogo de credenciales.
- «Search…» en Preferencias.
- «Forzar (with lease)».
- «⌘+clic» en Linux: «Ctrl+clic (⌘+clic)».

### Plurales
- «1 archivos», «1 cambios», «1 filas», «1 repos».
- «Rebase interactivo de 1 commits».
- «1 coincidencias», «1 resultados».

### Textos cortados
- Estado vacío «Crea…».
- Barra del diff.
- «Guardar y marca…» en la herramienta de conflictos.
- «Rebase y fu…» en el PR.
- Placeholder de la búsqueda del grafo «(Ctrl».
- Cabecera «Grafo» como «…» en repos con un solo carril.
- «Explicar con I…».

### Pestañas e información
- Dos pestañas con el mismo nombre («demo» y «demo»). El tooltip muestra la ruta, pero haría falta distinguirlas en la propia pestaña.
- Al renombrar un stash, el campo aparece vacío en lugar de mostrar el nombre actual.
- El diálogo de descartar no dice qué archivo se descarta.

### IA y cuentas
- Se muestran los botones de IA («Generar con IA», «Explicar con IA») sin IA configurada.
- El formulario de «Añadir cuenta» no se limpia tras añadirla.
- No queda claro qué proveedor está seleccionado.

### Detalles visuales
- El desplegable de Idioma en Preferencias se abre desplazado a la derecha, no debajo del control.
- El tooltip del nombre de archivo tapa la primera opción del menú contextual.
- La etiqueta fantasma de «rama dueña» puede mostrar un tag (`v0.2.0`) en lugar de una rama.

### Documentación
- «Crear rama para la issue» frente a «issue» masculino en el resto: unificar.
- `README.md` está desactualizado: dice «Fase 0… Todavía no abre repositorios».

---

## Lo que funcionó bien (verificado en disco o en el servidor)

### Stage, commit y deshacer
- Stage y unstage por archivo, por bloque y de todo.
- Commit con Ctrl+Enter.
- Deshacer y rehacer: commit, revert, reset duro.
- Descartar cambios (a la papelera).
- Revert con error claro cuando hay cambios locales, y revert correcto con el árbol limpio.
- Reset duro, con buena confirmación: botón destructivo en rojo y foco en Cancelar.

### Grafo, historial y diff
- Detalle de commit.
- Diff unificado y dividido (en la vista normal).
- Historial de archivo y blame.
- Búsqueda y filtro por autor.

### Ramas y tags
- Checkout, crear rama con botón y desde un issue.
- Renombrar y borrar rama.
- Worktree: crear y abrir como pestaña.
- Tag anotado con push.

### Sincronización
- Fetch, pull con fast-forward y con merge, push y publicar rama.
- Push rechazado con oferta de `--force-with-lease`.
- **Fetch automático:** trajo un commit externo en unos 3 minutos en dos repos a la vez. Corrige la sospecha inicial de que no existía.

### Operaciones y conflictos
- Stash: crear, pop, aplicar, renombrar y borrar.
- Rebase interactivo (reescribir mensaje) con el árbol limpio.
- Predicción de conflictos, herramienta de conflictos y continuar el merge.

### Hosting
- PR: crear con revisor y descripción, comentar, cambiar a su rama, fusionar con merge y con squash. Con «Closes #2» el servidor cerró el issue.
- Launchpad: fijar y posponer.

### Varios proyectos a la vez
- Cuatro pestañas (original, clon, worktree y `tercero`), cada una con su WIP independiente.
- Ctrl+Tab y Ctrl+Mayús+Tab.
- Un commit y push en el original llegó al clon con fetch y pull, sin tocar el README modificado del clon.
- El vigilante de archivos detecta cambios externos en la pestaña activa y en las de fondo.

### Terminal, preferencias y ventana
- Terminal integrada: abre en la carpeta del repo y los archivos creados desde ella aparecen en el WIP.
- Preferencias:
  - búsqueda;
  - idioma en caliente;
  - tema claro y oscuro;
  - secciones de Git, herramientas y privacidad.
- Zoom (salvo A10).
- Mostrar y ocultar paneles.
- Clonar con opciones.
- Restaurar pestañas al reiniciar.
