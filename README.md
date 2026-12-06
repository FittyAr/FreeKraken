# FreeKraken — sitio web

Esta rama huérfana (`gh-pages`) guarda el código estático del sitio de **FreeKraken**, un cliente Git de
escritorio libre y gratuito escrito en Rust con GPUI.

Publicado en [freekraken.fitty.ar](https://freekraken.fitty.ar).

## Contenido

- `index.html`: portada con características, recorrido, galería e instalación.
- `changelog.html`: versiones, leídas en tiempo de ejecución de las
  [releases de GitHub](https://github.com/FittyAr/FreeKraken/releases).
- `css/`, `js/`: estilos y scripts; los textos en español e inglés están en `js/translations.js`.
- `assets/`: icono (de `packaging/icons` en `main`), imagen social y capturas (`assets/screens`).
- `tools/showcase/`: scripts que crean el repositorio de ejemplo y sacan las capturas. Ver
  [tools/showcase/README.md](tools/showcase/README.md).
- `llms.txt`, `robots.txt`, `sitemap.xml`, `CNAME`, `.nojekyll`.

## Desarrollo local

```bash
git worktree add ../FreeKraken-site gh-pages   # o: git checkout gh-pages
cd ../FreeKraken-site
python -m http.server 8000
```

Después abrir <http://localhost:8000>.

## Código de FreeKraken

La aplicación está en la [rama `main`](https://github.com/FittyAr/FreeKraken/tree/main).

## Licencia

El sitio se distribuye bajo la [licencia MIT](LICENSE). Inter y JetBrains Mono se cargan desde Google Fonts
(SIL Open Font License 1.1).
