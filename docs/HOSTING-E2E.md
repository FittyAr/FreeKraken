# Aceptación de hosting contra cuentas reales

Las integraciones de hosting (crate `hosting`) se prueban siempre contra un
servidor HTTP simulado con las respuestas documentadas de cada proveedor
(`crates/hosting/src/e2e.rs` y `tests.rs`). Lo que el simulador no puede
validar —paginación real, permisos de los tokens, búsquedas de la cuenta,
formatos de avatar de las instancias propias— se comprueba con las pruebas
de `crates/hosting/tests/real_providers.rs`, ignoradas por defecto.

## Cómo se ejecutan

```sh
# Solo lectura (usuario, repos, PRs con detalle y revisiones, issues,
# colaboradores y elementos de la cuenta).
cargo nextest run -p freekraken-hosting --run-ignored only --no-capture real_

# También escribe: crea una issue, la comenta y la cierra; con una rama de
# prueba, abre un PR en borrador desde ella y lo comenta (queda abierto:
# cerrarlo a mano).
FREEKRAKEN_E2E_WRITE=1 cargo nextest run -p freekraken-hosting --run-ignored only --no-capture real_
```

Cada proveedor se activa con sus variables; si falta alguna, su prueba
avisa y no hace nada. `<P>` es `GITHUB`, `GITLAB`, `BITBUCKET`,
`BITBUCKET_SERVER` (Data Center), `AZURE` o `GITEA`:

| Variable | Contenido |
|---|---|
| `FREEKRAKEN_E2E_<P>_TOKEN` | Token de la cuenta de prueba (secreto). |
| `FREEKRAKEN_E2E_<P>_USER` | Usuario de la cuenta; en Azure DevOps, la organización. |
| `FREEKRAKEN_E2E_<P>_REPO` | Repo de prueba como `dueño/nombre` (en Azure DevOps, `organización/proyecto/repo`). |
| `FREEKRAKEN_E2E_<P>_HOST` | Opcional: host de una instancia propia (por defecto el público). |
| `FREEKRAKEN_E2E_<P>_API` | Opcional: URL base de la API si no es la habitual. |
| `FREEKRAKEN_E2E_<P>_PR_BRANCH` | Opcional: rama ya publicada en el repo de prueba desde la que abrir un PR. |

## En CI

El flujo `.github/workflows/hosting-e2e.yml` es opcional: se lanza a mano
(con la casilla «escribir» para las pruebas que crean issues y PRs) y cada
lunes en solo lectura. Los tokens van como **secretos** del repositorio
(`FREEKRAKEN_E2E_<P>_TOKEN`) y el resto como **variables**
(`FREEKRAKEN_E2E_<P>_USER`, `_REPO`, `_HOST`, `_PR_BRANCH`). Un proveedor
sin secreto se omite; los forks no ejecutan el flujo.

## Qué cuenta y qué token necesita cada proveedor

Usar siempre cuentas y repos **de prueba**, sin datos reales: las pruebas de
escritura crean issues y PRs en ellos. El repo de prueba debe tener al menos
un PR (para leer su detalle) y una issue; para el PR de escritura, una rama
publicada distinta de la principal.

### GitHub (y GitHub Enterprise Server)

- Cuenta de usuario con un repo de prueba propio, con issues activadas.
- Token *fine-grained* limitado a ese repo con permisos: *Metadata* (lectura),
  *Contents*, *Issues* y *Pull requests* (lectura y escritura), *Checks*
  (lectura) y *Actions* (lectura y escritura, para relanzar checks). La
  búsqueda de elementos de la cuenta (`search/issues`) funciona con él.
  Alternativa: token clásico con `repo` y `read:org`.
- Enterprise Server: `_HOST=github.empresa.com` y, si hace falta,
  `_API=https://github.empresa.com/api/v3`.

### GitLab (y self-managed)

- Usuario con un proyecto de prueba (issues y merge requests activados).
- Token de acceso personal con el alcance `api` (`read_api` basta para solo
  lectura).
- Self-managed: `_HOST=gitlab.empresa.com` (la API se deduce:
  `https://gitlab.empresa.com/api/v4`).

### Bitbucket Cloud

- Cuenta con un *workspace* y un repo de prueba con el gestor de issues
  activado (las issues de Bitbucket son opcionales por repo).
- Token como `usuario:contraseña` (contraseña de aplicación) o
  `correo:token de API`, que se envía con autenticación básica; o un token de
  acceso del repo, que se envía como *Bearer*. Permisos: *Account* y
  *Workspace membership* (lectura, para el usuario y los colaboradores),
  *Repositories*, *Pull requests* e *Issues* (lectura y escritura).
- `_USER` es el nombre de usuario (no el correo).
- Para probar el inicio de sesión en el navegador (no lo cubren las pruebas
  automáticas): un *OAuth consumer* del workspace con la dirección de vuelta
  `http://127.0.0.1:47813/callback` y los mismos permisos; su clave y su
  secreto van en `[hosting] bitbucket_client_id` y
  `bitbucket_client_secret`. Bitbucket Cloud no tiene flujo de dispositivo
  ni PKCE: pide el secreto al cambiar el código y al renovar el token (que
  dura dos horas).

### Bitbucket Data Center (y Server)

- Servidor propio con un proyecto y un repo de prueba. `_HOST` es el host
  del servidor (obligatorio: no hay uno público) y `_REPO` es
  `CLAVE/repo` (la clave del proyecto, o `~usuario/repo` para un repo
  personal).
- Token HTTP de acceso personal con permisos de *Repositorio* (escritura,
  para los PRs y comentarios) y *Proyecto* (lectura); se envía como
  *Bearer*. También vale `usuario:contraseña` (autenticación básica).
- `_USER` es el nombre de usuario (sin él, la app lo toma de la cabecera
  `X-AUSERNAME` del servidor).
- Si el servidor no está en la raíz del host, `_API` con su URL
  (`https://servidor/bitbucket`); vale también la de la API
  (`…/rest/api/1.0`). La app usa esa ruta de contexto también para las
  direcciones web («Ver en el proveedor») y para los avatares.
- Por validar contra el servidor real: que los avatares relativos
  (`avatarUrl` con `avatarSize`) se sirvan con el token HTTP de acceso,
  que `default-branch` (o `branches/default` en los anteriores a 7.5) dé la
  rama principal de cada repo, y el modelo de ramas de `branch-utils`
  (restricciones `MODEL_BRANCH` y `MODEL_CATEGORY`).
- No tiene issues propias (se enlaza con Jira): las pruebas de issues se
  omiten.

### Azure DevOps (Services)

- Organización de prueba con un proyecto y un repo Git.
- Para probar el inicio de sesión en el navegador (no lo cubren las pruebas
  automáticas): una aplicación pública registrada en Microsoft Entra ID con
  el permiso delegado de Azure DevOps (`user_impersonation`) y los flujos
  públicos activados; su id va en `[hosting] azure_client_id`. El token es
  de vida corta y la app lo renueva con el de refresco.
- Token de acceso personal de esa organización con los alcances *Code*
  (lectura y escritura, para PRs), *Work Items* (lectura y escritura, para las
  issues, que son work items) y *Project and Team* (lectura, para los
  colaboradores).
- `_USER` es la organización y `_REPO` es `organización/proyecto/repo`.
- Azure DevOps Server: `_HOST` y `_API` con la URL de la colección
  (`https://servidor/tfs/Coleccion`).

### Gitea y Forgejo

- Cuenta con un repo de prueba en la instancia (por defecto `codeberg.org`).
- Token de acceso con `write:repository`, `write:issue`, `read:user` y
  `read:organization`.
- Instancia propia: `_HOST=git.empresa.com` (con puerto si la web lo lleva).

## Credenciales de git (push y pull por HTTPS y SSH)

La aceptación de las credenciales de git está en otra prueba ignorada,
`real_provider_from_environment` (`crates/askpass/tests/remotes.rs`), con
`FREEKRAKEN_E2E_HTTPS_URL`, `FREEKRAKEN_E2E_USER`, `FREEKRAKEN_E2E_TOKEN` y
`FREEKRAKEN_E2E_SSH_URL`:

```sh
cargo nextest run -p freekraken-askpass --run-ignored all real_provider
```

En CI es el flujo `.github/workflows/e2e.yml`, a mano o cada lunes. Necesita
los secretos `E2E_GITHUB_HTTPS_URL`, `E2E_GITHUB_USER`, `E2E_GITHUB_TOKEN`
(con `repo`), `E2E_GITHUB_SSH_URL` y `E2E_GITHUB_SSH_KEY`, y los mismos con
`GITLAB` (token con `write_repository`).
