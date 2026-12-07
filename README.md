# Registro de plugins de FreeKraken

Esta rama huérfana es el registro oficial de plugins. FreeKraken lee
`registry/index.toml` y `registry/blocklist.toml` desde
`https://raw.githubusercontent.com/FittyAr/FreeKraken/plugin-registry/registry`
y solo los acepta con una firma minisign válida de la clave de las releases
(`minisign.pub`), un serial que no retrocede y una fecha de menos de 30 días
(ajustable con `registry_max_age_days` en la sección `[plugins]` de las
preferencias).

## Estructura

```
registry/
  index.toml                 # un [plugins.<nombre>] por plugin
  index.toml.minisig         # firma de la CI: file:index.toml serial:N timestamp:T
  blocklist.toml             # plugins o versiones retirados
  blocklist.toml.minisig
  plugins/<inicial del autor>/<autor>/<nombre>/
    manifest.toml            # con la tabla [files]: sha256 de cada archivo
    manifest.toml.minisig    # firma de la CI: file:plugins/<ruta>/manifest.toml
    sha256.sum
    main.lua, lang/, help/, LICENSE…
scripts/sign_registry.py     # comprueba y firma (lo usa la CI)
.github/workflows/           # comprobar los PR y firmar al fusionar
minisign.pub                 # copia de packaging/minisign.pub
```

Al instalar, la app comprueba la firma del manifiesto y el hash de cada
archivo contra su tabla `[files]`; lo repite al arrancar con los plugins ya
instalados.

## Publicar un plugin

1. Crea el plugin con `freekraken plugin new <nombre> --author <usuario>` y
   compruébalo con `freekraken plugin check`.
2. Haz fork del repo, crea una rama desde `plugin-registry` y ejecuta
   `freekraken plugin pack --out <tu checkout de esta rama>`: copia los
   archivos a `registry/plugins/…`, escribe `[files]` y `sha256.sum` y añade
   la entrada a `index.toml`.
3. Abre un PR contra `plugin-registry`. El workflow «Comprobar plugins»
   valida la estructura y rechaza cambios en archivos `.minisig`.
4. Tras revisar el código y los permisos, al fusionar el workflow «Firmar el
   registro» firma el manifiesto, `index.toml` y `blocklist.toml`.

Una versión nueva es el mismo proceso: `pack` sustituye la carpeta y la
entrada del índice.

### Revisión

- El nombre del autor es el usuario de GitHub que abre el PR.
- Los permisos tienen que corresponder a lo que hace el código; `net:` con
  hosts concretos; `fs:.` y `requires_trust` se revisan con más cuidado.
- Nada de código ofuscado ni descargado en tiempo de ejecución.
- Licencia compatible con la distribución del registro (no GPL/AGPL, como el
  propio FreeKraken).

## Retirar un plugin

Añade una entrada a `registry/blocklist.toml` y fusiona: la CI la firma y la
app desactiva el plugin al arrancar (o al refrescar el registro).

```toml
[[blocked]]
name = "nombre-del-plugin"
versions = ["1.0.0"]   # vacío o ausente: todas
reason = "Motivo que verá el usuario"
```

## Firma

El workflow necesita el secreto `MINISIGN_SECRET_KEY` (la misma clave sin
contraseña de `release.yml`) y permiso de escritura en esta rama para
`github-actions`. Cada lunes vuelve a firmar el índice y la lista de bloqueo
con la fecha actual, para que no caduquen.

Para firmar a mano (por ejemplo, para un registro propio):

```bash
python3 scripts/sign_registry.py --check
python3 scripts/sign_registry.py --key ruta/a/la/clave.key --pub minisign.pub
```

Con minisign 2.x, genera la clave con `minisign -G -E` (Ed25519).
