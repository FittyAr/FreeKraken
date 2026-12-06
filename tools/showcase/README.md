# Herramientas de capturas

Las capturas de `assets/screens` son capturas reales de FreeKraken sobre un repositorio de ejemplo con datos
**ficticios** (el proyecto «Aurora» y sus autores Alex Rivera, Sam Okafor, Mei Tanaka, Lucía Fernández y Jonas Berg).

| Archivo | Qué hace |
|---|---|
| `make_repo.sh` | Crea `aurora` (ramas, merges, tags, remoto, stash y cambios sin commitear) y `aurora-merge` (un merge detenido por conflictos). |
| `kde.py` | Automatiza la ventana en KDE Plasma (Wayland): KWin la ubica a 1600 × 1000, uinput mueve el ratón y teclea, spectacle captura. |
| `capture.py` | Recorre la app y guarda las 12 capturas en PNG. |
| `demo-shell` | Shell neutral para la terminal integrada (sin la configuración del usuario, en inglés). |
| `publish.py` | Convierte las capturas en las diapositivas WebP y sus miniaturas. |
| `social.py` | Genera `assets/social.png`. |

Requisitos: KDE Plasma 6 en Wayland, `qdbus6`, `spectacle`, Python 3 con Pillow, `python-evdev`, `dbus-python` y
PyGObject, permiso de escritura en `/dev/uinput` y una compilación de FreeKraken.

## Pasos

```bash
OUT=/tmp/freekraken-showcase
T=tools/showcase                       # desde la raíz de esta rama

$T/make_repo.sh $OUT
cd $T && FREEKRAKEN=/ruta/a/freekraken python capture.py $OUT $OUT/shots && cd -
python $T/publish.py $OUT/shots assets
python $T/social.py . $OUT/shots/graph.png
```

`kde.py` asume un escritorio de 4480 × 1080 (dos pantallas); para otro, definir `SCREEN_W` y `SCREEN_H`. Las
teclas se envían como códigos físicos: con una distribución de teclado distinta de la española, el guion puede
salir en otra tecla (`SHOWCASE_DASH_KEY=minus` para la distribución de EE. UU.).

Mientras corre no hay que tocar el ratón ni el teclado: las capturas se toman de la pantalla y cualquier
cambio de foco las arruina.
