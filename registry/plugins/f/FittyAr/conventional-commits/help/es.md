# conventional-commits

Ayuda a escribir mensajes con el formato `tipo(ámbito)!: descripción`
(por ejemplo `fix(api): no reintentar con un token caducado`).

- **Proponer el mensaje**: en la paleta, «Mensaje de commit: Mensaje
  convencional». Mira los archivos preparados para elegir el tipo (`docs`,
  `test`, `ci`, `build` o `feat`) y la carpeta común como ámbito. Si la caja
  ya tiene texto, lo usa como descripción.
- **Comprobar antes del commit**: según el ajuste, avisa o cancela el commit
  si el mensaje no sigue el formato. Los merges, reverts y `fixup!` pasan.
- **Columna «Tipo»** en el grafo, con `!` si el commit rompe compatibilidad.
- **Escribir un commit convencional** (paleta): formulario por partes.
- **Explicar el mensaje del commit** (menú de un commit del grafo).

## Ajustes

- **Si un mensaje no sigue el formato**: `warn` (avisar), `block` (cancelar)
  u `off`.
- **Tipos aceptados**: lista separada por comas.

Solo pide permiso para leer el repo.
