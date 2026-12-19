# Auditoría como beta tester — versión 0.5.0

Fecha: 19 de diciembre de 2026.

Se usó la app compilada en modo release dentro de un servidor Xwayland propio (`:7`, 1600×1000, escritorio virtual «IA»), con datos aislados (`--data-dir`) y repos de prueba: uno con ramas, merges, conflictos, tags y stash; un remoto *bare*; un clon hecho desde la app y un repo nuevo creado desde la app.

El documento tiene tres partes:

1. **Fallos encontrados y ya corregidos**, para revisar.
2. **Preguntas**: mejoras de flujo, de cómo se muestra la información y funciones nuevas. Cada una tiene una línea **Respuesta:** para que escribas ahí qué hacer (sí / no / otra idea).
3. Lo que se probó y funcionó, y las notas sobre el entorno de prueba.

---

## 1. Fallos corregidos

| # | Fallo | Arreglo | Dónde |
|---|-------|---------|-------|
| 1 | Los colores de los carriles dependían del orden de aparición: una rama cambiaba de color al crear otra o tras un merge (`docs/UI.md` dice que el color es estable por rama). | `GraphLayout::push_hinted` acepta un color sugerido por commit. Cada punta de rama usa un color derivado de su nombre (FNV-1a), igual en todos los repos. `main`, `master` y `trunk` tienen reservado el primero de la paleta; el resto de ramas se reparten entre los otros nueve. Si otro carril abierto ya usa ese color, se toma el siguiente libre, para que dos ramas vecinas no se confundan. La rama remota comparte color con la local del mismo nombre y el WIP, con la rama actual. `push` sin sugerencias se comporta como antes (los snapshots no cambian). El número de colores (`LANE_COLORS`) vive ahora en `freekraken-graph` y la paleta de la UI lo usa. | `crates/graph/src/lib.rs`, `crates/repo_state/src/snapshot.rs` |
| 2 | La ventana se abría siempre en 1280×800 centrada: no recordaba tamaño, posición ni si estaba maximizada. | Se guarda en la base local (`app_state`, clave `window.bounds`), con una pausa de 500 ms durante el arrastre. Al abrir se restaura si la barra de título cabe en alguna pantalla; si no, se centra con el tamaño guardado. | `crates/workspace/src/window_state.rs`, `crates/app/src/main.rs` |
| 3 | El orden de las ramas del panel izquierdo distinguía mayúsculas: `Feature-nueva` salía antes que `conflicto`. | Orden alfabético sin distinguir mayúsculas (también en el árbol de archivos). | `crates/workspace/src/tree.rs` |
| 4 | El clic derecho en una fila del grafo no la seleccionaba: el menú hablaba de un commit y el panel de detalle, de otro. | El clic derecho selecciona la fila, salvo que ya forme parte de la selección múltiple. | `crates/graph_view/src/lib.rs` |
| 5 | El diálogo «Crear tag aquí…» no decía en qué commit se creaba el tag. | El título dice «Nuevo tag en `a1b2c3d` «resumen»» (o el nombre de la rama). El texto de ayuda del nombre pasa de «v1.0.0» a «Nombre del tag (p. ej. v1.0.0)». | `crates/workspace/src/ref_menu.rs` |
| 6 | El botón «Dividido» del diff no tenía tooltip; «Hunk» e «Inline» sí. | Nuevo texto `diff.split_hint`. | `crates/diff_view/src/lib.rs` |
| 7 | Al soltar una rama sobre la actual, el diálogo «Integrar ramas» no ofrecía squash; el menú de la rama sí. | Nueva opción «Squash de X en Y» tras «Fusionar». | `crates/workspace/src/drop.rs` |
| 8 | En Inicio y en el gestor de repos, un repo con solo archivos nuevos (sin seguir) mostraba «0 cambios» en amarillo. Además, nunca había singular («1 cambios»). | `RepoSummary.untracked` pasa a ser un número y hay `total_changes()`. Inicio, la lista de worktrees y las filas de otros worktrees en el grafo cuentan los archivos nuevos. Texto con plural. | `crates/git_cli/src/extras.rs`, `home.rs`, `worktrees_ui.rs`, `modules_ui.rs` |
| 9 | La página de Inicio mostraba en la barra la ruta del repo anterior («demo › main») y, en el panel derecho, «Selecciona un commit…». | Con Inicio delante no hay ruta de repo, y los paneles laterales se ocultan para que la página ocupe todo el ancho (al volver al repo reaparecen igual). | `crates/workspace/src/view.rs` |
| 10 | Preferencias › Git › Diccionarios: el botón «Descargar…» se salía del panel. | El texto y el botón van en columna, alineados a la derecha. | `crates/workspace/src/dictionaries.rs` |
| 11 | Con zoom, el texto crecía pero las filas del grafo no: a 150 % el texto se salía de la fila. | El alto de fila escala con el zoom. | `crates/workspace/src/view.rs`, `tabs.rs` |
| 12 | En la lista de atajos (Ctrl+/), las filas se encogían para caber (23 px en vez de 32). | Las filas ya no se encogen: la lista se desplaza. | `crates/workspace/src/keymap.rs` |
| 13 | En un repo sin commits, «Stash» estaba activo y al pulsarlo salía «Guardar stash: falló:» sin motivo (`-q` hacía callar a Git). | El botón se desactiva hasta el primer commit, con un tooltip que lo explica. Se quitó `-q` de `stash push`, así que, si falla, se ve el motivo que da Git. | `crates/workspace/src/view.rs`, `crates/git_cli/src/ops.rs`, `daily.rs` |
| 14 | En los diálogos de varios campos ya rellenos (p. ej. «Inicializar gitflow»), los campos no tenían nombre: con valores puestos no se sabía qué era cada uno. | En esos diálogos, cada campo lleva su nombre encima. | `crates/workspace/src/git_actions.rs` (`prompt_fields`) |
| 15 | Renombrar un stash perdía la rama en la que se guardó (`On main: …` pasaba a `…`). | Se conserva el prefijo `On <rama>:`. | `crates/git_cli/src/ops.rs` |
| 16 | La predicción de conflictos decía «Al día con origin/main» mientras `main` iba ↑9 respecto a origin. | El texto ahora es «Nada nuevo en origin/main»: dice lo que de verdad calcula. | `locales/*.yml` (`predict.up_to_date`) |

Hay tests nuevos o actualizados para 1, 3, 7, 8, 15 y para que F1 vuelva a abrir la paleta tras cerrarla con Esc.

**Respuesta (¿algún arreglo que prefieras de otra forma?):**

---

## 2. Preguntas

### Deshacer y operaciones

**P1. Deshacer no sobrevive a un reinicio.** El diario de operaciones vive en memoria: al cerrar la app se pierde. ¿Lo guardamos en la base local (con un límite, por ejemplo, las últimas 50 operaciones por repo)?

**Respuesta:**

**P2. Deshacer «Crear rama» después de publicarla deja la rama en el remoto.** ¿Avisamos de que la remota sigue existiendo y ofrecemos borrarla también, o lo dejamos así?

**Respuesta:**

**P3. El aviso «Continuar: listo» dice poco.** Al terminar un merge con conflictos resueltos, el aviso podría decir «Merge de fix/typo terminado». ¿Lo cambiamos?

**Respuesta:**

**P4. El rebase interactivo falla si el tramo tiene merges.** La opción del menú está activa; al pulsarla aparece «El rebase interactivo no admite commits de merge en el tramo». ¿Desactivamos la opción con esa explicación en el tooltip, o añadimos soporte con `--rebase-merges` (más trabajo)?

**Respuesta:**

**P5. Un repo creado desde la app queda sin commit inicial.** Se escriben README, `.gitattributes` y la configuración de LFS, pero no hay commit: la rama no existe hasta el primero y no se puede hacer stash. ¿Hacemos el commit inicial automáticamente (con una casilla «Hacer el primer commit», marcada por defecto)?

**Respuesta:**

**P6. Fetch, Pull y Push están activos en un repo sin remotos.** Push avisa de que no hay remoto; Fetch no hace nada. ¿Los desactivamos con un tooltip y ponemos un botón «Añadir remoto…» en el aviso?

**Respuesta:**

**P7. Renombrar un stash lo sube arriba de la lista y su fecha pasa a «ahora».** Es lo que hace Git (`stash drop` + `stash store`). ¿Mostramos en el grafo la fecha del commit del stash en lugar de la del reflog, para que no parezca nuevo?

**Respuesta:**

### Cómo se muestra la información

**P8. Launchpad sin cuentas.** La pestaña «Todo» solo dice que no hay cuentas. ¿Ponemos ahí un botón «Conectar una cuenta» que abra Preferencias › Cuentas?

**Respuesta:**

**P9. Diálogo de clonar.** No tiene el botón «Elegir…» para la carpeta de destino que sí tiene «Crear repositorio», y sus campos no tienen nombre. ¿Lo igualamos con el de crear?

**Respuesta:**

**P10. Diálogo de merge.** El texto tiene líneas en blanco de más antes de las listas. ¿Lo compactamos?

**Respuesta:**

**P11. Botones segmentados del diff (Hunk / Inline / Dividido).** El seleccionado se distingue poco del resto, sobre todo en el tema oscuro. ¿Le damos fondo de acento?

**Respuesta:**

**P12. Stashes en el panel izquierdo.** El nombre se corta enseguida («On main: Stash de p…»). En el grafo ya se quita el prefijo de la rama. ¿Lo quitamos también en el panel y mostramos la rama aparte, en gris?

**Respuesta:**

**P13. Historial de un archivo.** Con un commit del historial seleccionado, el panel derecho sigue diciendo «Selecciona un commit…», y la barra del diff se parte en tres filas en esa columna estrecha. ¿Mostramos en el panel derecho el detalle del commit elegido y compactamos la barra (opciones secundarias en un menú «⋯»)?

**Respuesta:**

**P14. Etiqueta fantasma de la rama dueña.** En un commit de `main` aparece en gris la etiqueta «conflicto», porque esa rama llega a él por primeros padres. Puede confundir. ¿La mostramos solo al pasar el ratón o al seleccionar, o la quitamos?

**Respuesta:**

**P15. Colores por rama.** Con el arreglo 1, cada rama tiene un color fijo derivado de su nombre. Dos ramas abiertas a la vez nunca lo comparten, pero, al haber nueve colores para ramas, sí pueden compartirlo dos ramas que no coinciden en pantalla, y una rama puede cambiar de color cuando otra con el mismo color está abierta en ese tramo. ¿Quieres poder elegir el color de una rama desde su menú (y que se recuerde)?

**Respuesta:**

**P16. «Activity Log» en inglés.** En la interfaz en español, el botón de la barra de estado y su atajo dicen «Activity Log». ¿Lo traducimos a «Registro de actividad»?

**Respuesta:**

**P17. Buscador del grafo.** El texto de ayuda se corta («… (Ctrl+F» sin cerrar el paréntesis) aun a 1600 px. ¿Lo acortamos a «Buscar commits (Ctrl+F)» y dejamos la sintaxis (`author:`, `file:`, `after:`) para el botón ⓘ de al lado?

**Respuesta:**

**P18. Paleta de comandos.** Con pocos resultados, el recuadro mantiene su alto máximo y queda un hueco vacío debajo. El alto lo fija el componente de la librería. ¿Lo ajustamos al contenido envolviéndolo nosotros?

**Respuesta:**

**P19. Menú contextual de la pestaña.** Mezcla acciones de la pestaña (cerrar, copiar ruta) con mantenimiento del repo (gc, LFS, sparse checkout, añadir submódulo). Además, el tooltip con la ruta tapa la primera entrada al abrir el menú. ¿Movemos el mantenimiento a «Repositorio › Mantenimiento» y ocultamos el tooltip al abrir el menú?

**Respuesta:**

**P20. Preferencias.** Al cambiar de sección, a veces se abre desplazada a mitad de página, y pulsar el título de un grupo del índice lo pliega en lugar de ir a él. Ambas cosas vienen del componente de ajustes de la librería. ¿Lo envolvemos (o lo sustituimos por uno propio) para que cada sección empiece arriba?

**Respuesta:**

**P21. Menús de la app.** «Ajustes del repo» no lleva «…» aunque abre un diálogo, y no hay menú Ayuda (documentación, atajos, informar de un problema, Acerca de). ¿Añadimos el menú Ayuda?

**Respuesta:**

**P22. Sección Gitflow del panel izquierdo.** Sale entre «Remoto» y «Tags», en otro orden que el de `docs/UI.md`. ¿Qué orden prefieres? ¿Debe poder plegarse y moverse como las demás?

**Respuesta:**

**P23. Zoom y anchos fijos.** Con el arreglo 11, las filas del grafo crecen con el zoom, pero los paneles laterales conservan su ancho en píxeles: a 150 % los nombres de rama se cortan («con…», «…») y la barra de herramientas no cabe. ¿Escalamos también el ancho por defecto de los paneles con el zoom?

**Respuesta:**

**P24. Preferencias con los paneles del repo.** Al abrir Preferencias siguen visibles el panel izquierdo del repo y el derecho («Selecciona un commit…»). ¿Las mostramos a todo el ancho, como ahora Inicio?

**Respuesta:**

**P25. Paleta de carriles.** Los colores 1.º (`#4FB3FF`) y 8.º (`#60A5FA`) del tema oscuro son dos azules muy parecidos. ¿Cambiamos el 8.º por otro tono (por ejemplo, un verde lima o un marrón claro)?

**Respuesta:**

### Funciones nuevas

**P26. Rescatar commits perdidos.** Una vista del reflog con los commits a los que ya no llega ninguna rama (tras un reset duro o al borrar una rama), con «Crear rama aquí». ¿Interesa?

**Respuesta:**

**P27. Buscar por contenido de los cambios.** En el buscador del grafo, un prefijo `change:texto` que encuentre los commits que añadieron o quitaron ese texto (`git log -S`). ¿Interesa?

**Respuesta:**

**P28. Recordar el diseño por repo.** Hoy se recuerdan la ventana (arreglo 2) y las pestañas. ¿Recordamos también, por repo, el ancho de los paneles, las columnas visibles del grafo y la rama fijada?

**Respuesta:**

**P29. Primer commit guiado.** En un repo nuevo o vacío, en lugar de la fila WIP sola, mostrar una tarjeta con «Hacer el primer commit», «Añadir remoto» y «Publicar». ¿Interesa?

**Respuesta:**

---

## 3. Lo que funcionó bien

Abrir repos (también arrastrando carpetas), el aviso de telemetría, la fila WIP, el diff (Hunk, Inline, Dividido), preparar líneas desde el margen, el commit con Ctrl+Intro, el panel de detalle, el menú de commit, crear tags (con la siguiente versión sugerida) y ramas (con el nombre saneado), Push con upstream, Stash y Pop (con archivos nuevos), renombrar stash, Deshacer y Rehacer con su operación en el tooltip, el menú de las ramas, merge desde el menú y arrastrando, la predicción de conflictos, la herramienta de conflictos (Actual, Entrante, Ambos, Ninguno), continuar un merge, la búsqueda del grafo («1 de 3»), el menú de columnas, la página de Inicio, clonar (con el progreso en la barra de estado), crear repositorio (con LFS), todas las páginas de Preferencias, la terminal integrada, el Activity Log, el Launchpad, el panel de Agentes, el menú de la app, la paleta (F1 y Ctrl+Mayús+P), el buscador de archivos y el historial de un archivo (Ctrl+Mayús+H), la lista de atajos con búsqueda, el tema claro y oscuro, el zoom, el menú de la pestaña e «Inicializar gitflow» (con Deshacer).

## 4. Notas sobre el entorno de prueba

No son fallos de la app; se dejan anotadas por si vuelven a aparecer al probar así:

- Xwayland no aplica los modificadores que envía XTEST: los atajos con Ctrl o Mayús se enviaron bloqueando el estado XKB.
- Con la ventana en un escritorio que no se ve, el compositor no envía frames: la app solo repinta con eventos del ratón. Los diálogos y avisos se capturaron a veces a medio animar, y una vez pareció que F1 no respondía tras cerrar la paleta con Esc (no se reprodujo después ni en el test nuevo).
- La posición de la ventana no se puede leer ni fijar en Wayland nativo; allí el arreglo 2 recuerda solo el tamaño y si estaba maximizada.
