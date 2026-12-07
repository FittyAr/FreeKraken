# Plantilla de plugin de FreeKraken

Esta rama huérfana tiene la misma plantilla que usa
`freekraken plugin new`. Lo cómodo es usar ese comando, que rellena los
marcadores por ti:

```bash
freekraken plugin new mi-plugin --author mi-usuario-de-github
cd mi-plugin
freekraken plugin check
```

Si prefieres copiar la plantilla a mano, sustituye en todos los archivos:

| Marcador      | Valor                                                    |
|---------------|----------------------------------------------------------|
| `{{name}}`    | nombre del plugin: minúsculas, dígitos, `-` y `_`         |
| `{{author}}`  | tu usuario de GitHub (decide la carpeta en el registro)   |
| `{{version}}` | versión mínima de FreeKraken (la de `freekraken --version`) |
| `{{year}}`    | año, para el `LICENSE`                                    |

y borra este archivo. Después:

- `manifest.toml`: nombre, permisos, hooks, comandos, columnas, paneles y
  ajustes.
- `main.lua`: devuelve una tabla con las funciones que declara el manifiesto.
- `lang/<idioma>.toml`: textos (todas las lenguas con las mismas claves).
- `help/<idioma>.md`: ayuda que muestra el gestor de plugins.

Para probarlo: paleta de comandos → «Plugins…», activa el «Modo
desarrollador» y pulsa «Instalar desde carpeta…». Para publicarlo:
`freekraken plugin pack --out <checkout de la rama plugin-registry>` y un PR
contra esa rama.

Guía completa: `docs/PLUGINS.md` en la rama principal del repo.
