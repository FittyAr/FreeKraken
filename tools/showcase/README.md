# Herramientas de capturas

Las capturas de `assets/screens` son capturas reales de FreeKraken sobre un repositorio de ejemplo con datos
**ficticios** (el proyecto «Aurora» y sus autores Alex Rivera, Sam Okafor, Mei Tanaka, Lucía Fernández y Jonas Berg).

| Archivo | Qué hace |
|---|---|
| `make_repo.sh` | Crea `aurora` (ramas, merges, tags, remoto, stash y cambios sin commitear) y `aurora-merge` (un merge detenido por conflictos). |
| `virtual.py` | Pantalla virtual de 1600 × 1000 (KWin sin pantalla y Xwayland) con ratón y teclado simulados. |
| `capture.py` | Recorre la app y guarda las 12 capturas en PNG. |
| `demo-shell` | Shell neutral para la terminal integrada (sin la configuración del usuario, en inglés). |
| `publish.py` | Convierte las capturas en las diapositivas WebP y sus miniaturas. |
| `social.py` | Genera `assets/social.png`. |

Requisitos: `kwin_wayland`, `Xwayland`, `ffmpeg`, Python 3 con Pillow y `python-xlib`, y una compilación de
FreeKraken.

## Pasos

```bash
OUT=/tmp/freekraken-showcase
T=tools/showcase                       # desde la raíz de esta rama

$T/make_repo.sh $OUT
cd $T && FREEKRAKEN=/ruta/a/freekraken python capture.py $OUT $OUT/shots && cd -
python $T/publish.py $OUT/shots assets
python $T/social.py . $OUT/shots/graph.png
```

Todo ocurre en una pantalla virtual: no toca el escritorio y se puede seguir trabajando. Usa la pantalla X `:89`;
para otra, definir `SHOWCASE_DISPLAY`. Las coordenadas de `capture.py` son fijas: si la interfaz cambia, revisar
cada captura.
