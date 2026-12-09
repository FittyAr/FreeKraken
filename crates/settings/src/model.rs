//! Tipos de las preferencias globales (`settings.toml`).
//!
//! Cada campo tiene un valor por defecto, así que un archivo vacío o parcial
//! siempre es válido.

use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Preferencias globales de la aplicación.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub general: General,
    pub appearance: Appearance,
    pub graph: GraphSettings,
    pub diff: DiffSettings,
    pub blame: BlameSettings,
    pub git: GitSettings,
    pub hosting: HostingSettings,
    pub tools: Tools,
    pub terminal: TerminalSettings,
    pub updates: Updates,
    pub ai: AiSettings,
    pub privacy: Privacy,
    pub logging: Logging,
    pub profile: ProfileSettings,
    pub plugins: PluginSettings,
}

/// Datos propios del perfil: cómo se muestra y con qué identidad de git
/// trabaja. Cada perfil tiene su `settings.toml`, así que esto es de cada
/// uno.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ProfileSettings {
    /// Avatar del perfil: un emoji o hasta dos letras. Sin valor, la
    /// inicial del nombre del perfil.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// Nombre de git de este perfil. Sustituye al global (`~/.gitconfig`)
    /// pero no al configurado en cada repo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_name: Option<String>,
    /// Email de git de este perfil.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_email: Option<String>,
}

impl ProfileSettings {
    /// Nombre y email de git del perfil, si tiene los dos.
    pub fn identity(&self) -> Option<(&str, &str)> {
        let name = self.git_name.as_deref().map(str::trim)?;
        let email = self.git_email.as_deref().map(str::trim)?;
        (!name.is_empty() && !email.is_empty()).then_some((name, email))
    }
}

/// Comportamiento general.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    /// Idioma de la interfaz (`es`, `en`). Sin valor, se usa el del sistema.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// Reabrir las pestañas de la sesión anterior al arrancar.
    pub restore_tabs: bool,
    /// Minutos entre fetch automáticos. `0` lo desactiva.
    pub auto_fetch_minutes: u32,
    /// Commits que se cargan al abrir el grafo (mínimo 500).
    pub initial_graph_commits: u32,
    /// Ya se mostró la bienvenida.
    pub onboarded: bool,
    /// Pedir confirmación antes de mover la carpeta de un repo a la
    /// papelera desde el gestor (REPO-06).
    pub confirm_trash_repo: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            locale: None,
            restore_tabs: true,
            auto_fetch_minutes: 5,
            initial_graph_commits: 2_000,
            onboarded: false,
            confirm_trash_repo: true,
        }
    }
}

/// Aspecto visual.
#[allow(
    clippy::struct_excessive_bools,
    reason = "cada campo es una casilla independiente de las preferencias"
)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    pub theme: ThemeChoice,
    pub avatars: AvatarStyle,
    pub density: Density,
    /// Mostrar fechas absolutas en lugar de relativas ("hace 2 h").
    pub absolute_dates: bool,
    /// Orden del día, el mes y el año en las fechas.
    pub date_format: DateFormat,
    /// Fuente del código (diffs, editor, SHA…). Sin valor, la del sistema.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_font_family: Option<String>,
    /// Tamaño del código en puntos (8 a 32). Sin valor, el normal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_font_size: Option<f32>,
    /// Nombres de los botones de la barra de herramientas; sin ellos, solo
    /// el icono. En una ventana estrecha nunca se muestran.
    pub toolbar_labels: bool,
    /// Quitar las animaciones de adorno.
    pub reduce_motion: bool,
    /// Zoom de la interfaz, de 0.8 a 3.0.
    pub zoom: f32,
    /// Tema por nombre (los incluidos de alto contraste o uno propio de la
    /// carpeta `themes`). Sin valor, el claro u oscuro de `theme`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_theme: Option<String>,
    /// Las pestañas de los worktrees de un repo van juntas, con un borde
    /// común, y se mueven a la vez.
    pub group_worktree_tabs: bool,
    /// Esquina de la ventana donde aparecen las notificaciones.
    pub notification_position: NotificationPosition,
}

/// Orden de las fechas escritas con números.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DateFormat {
    /// `2026-12-31`
    #[default]
    Iso,
    /// `31/12/2026`
    DayFirst,
    /// `12/31/2026`
    MonthFirst,
}

/// Dónde aparecen las notificaciones dentro de la ventana (NOTIF-02).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPosition {
    #[default]
    TopRight,
    TopLeft,
    TopCenter,
    BottomRight,
    BottomLeft,
    BottomCenter,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            avatars: AvatarStyle::Avatar,
            density: Density::Normal,
            absolute_dates: false,
            date_format: DateFormat::Iso,
            code_font_family: None,
            code_font_size: None,
            toolbar_labels: true,
            reduce_motion: false,
            zoom: 1.0,
            custom_theme: None,
            group_worktree_tabs: true,
            notification_position: NotificationPosition::TopRight,
        }
    }
}

impl Appearance {
    pub const MIN_ZOOM: f32 = 0.8;
    pub const MAX_ZOOM: f32 = 3.0;

    /// Zoom limitado al rango admitido.
    pub fn clamped_zoom(&self) -> f32 {
        if self.zoom.is_finite() {
            self.zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        } else {
            1.0
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AvatarStyle {
    #[default]
    Avatar,
    Initials,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    #[default]
    Normal,
    Comfortable,
}

/// Grafo de commits.
#[allow(
    clippy::struct_excessive_bools,
    reason = "cada campo es una casilla independiente de las preferencias"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GraphSettings {
    /// Columna de ramas y tags.
    pub show_refs: bool,
    pub show_author: bool,
    pub show_date: bool,
    pub show_sha: bool,
    /// Al pasar el cursor sobre una rama, atenuar los commits de las demás.
    pub highlight_on_hover: bool,
    /// Minimapa a la derecha con las coincidencias de la búsqueda, la
    /// selección y la parte visible (GRAPH-21).
    pub show_minimap: bool,
    /// No pintar las etiquetas de refs ambiguas: ramas con el nombre de un
    /// tag o de una rama remota (GRAPH-22). Si se muestran, llevan un aviso.
    pub hide_ambiguous_refs: bool,
    /// No pintar las ramas que trae `git maintenance` en segundo plano
    /// (`refs/prefetch/…`, GRAPH-22): repiten las remotas.
    pub hide_prefetch_refs: bool,
    /// No marcar en el grafo los commits que tienen una nota
    /// (`refs/notes/…`, GRAPH-22). La nota se ve igualmente en el detalle.
    pub hide_notes: bool,
    /// Verificar la firma de los commits a la vista y marcarla (GRAPH-19).
    /// Cada comprobación puede llamar a gpg o a ssh: viene desactivado.
    pub show_signatures: bool,
}

impl Default for GraphSettings {
    fn default() -> Self {
        Self {
            show_refs: true,
            show_author: true,
            show_date: true,
            show_sha: true,
            highlight_on_hover: true,
            show_minimap: true,
            hide_ambiguous_refs: false,
            hide_prefetch_refs: true,
            hide_notes: false,
            show_signatures: false,
        }
    }
}

/// Vista de blame (HIST-02): se recuerda entre sesiones cómo se dejó.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BlameSettings {
    /// Color de la barra de cada línea por autor (si no, por antigüedad).
    pub color_by_author: bool,
    /// Escribir el commit en cada línea, no solo en la primera de su tramo.
    pub every_line: bool,
}

/// Vista de diff.
#[allow(
    clippy::struct_excessive_bools,
    reason = "cada campo es una casilla independiente de las preferencias"
)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DiffSettings {
    pub layout: DiffLayout,
    /// Mostrar el archivo completo en lugar de solo los hunks.
    pub full_file: bool,
    /// Partir las líneas largas en lugar de desplazar horizontalmente.
    pub wrap: bool,
    /// Líneas de contexto alrededor de cada cambio (0 a 50).
    pub context_lines: u32,
    /// Ocultar los cambios que solo afectan a espacios en blanco (como
    /// `git diff -w`). Mientras está activo no se pueden stagear líneas.
    pub ignore_whitespace: bool,
    /// Cómo se comparan las imágenes.
    pub image_mode: ImageDiffMode,
    /// Columnas de cada tabulación (1 a 16).
    pub tab_size: u8,
    /// Minimapa del archivo a la derecha, con las líneas añadidas y quitadas.
    pub show_minimap: bool,
    /// Números de línea en el margen.
    pub line_numbers: bool,
}

impl DiffSettings {
    /// Tabulación dentro del rango admitido.
    pub fn tab_size(&self) -> usize {
        usize::from(self.tab_size.clamp(1, 16))
    }
}

impl Default for DiffSettings {
    fn default() -> Self {
        Self {
            layout: DiffLayout::Unified,
            full_file: false,
            wrap: false,
            context_lines: 3,
            ignore_whitespace: false,
            image_mode: ImageDiffMode::SideBySide,
            tab_size: 4,
            show_minimap: true,
            line_numbers: true,
        }
    }
}

/// Comparación de imágenes (DIFF-08).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageDiffMode {
    /// Antes y después, una junto a la otra.
    #[default]
    SideBySide,
    /// Una sobre otra, con un divisor que se arrastra.
    Swipe,
    /// La nueva sobre la vieja, con opacidad ajustable.
    OnionSkin,
    /// Píxeles que cambian, resaltados sobre la imagen nueva atenuada.
    Difference,
}

impl DiffSettings {
    pub const MAX_CONTEXT_LINES: u32 = 50;

    /// Contexto limitado al rango admitido.
    pub fn clamped_context(&self) -> u32 {
        self.context_lines.min(Self::MAX_CONTEXT_LINES)
    }
}

/// Disposición del diff (DIFF-02).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffLayout {
    /// «Hunk»: una columna, solo los fragmentos cambiados con su cabecera
    /// `@@` y signos `+`/`−`.
    #[default]
    Unified,
    /// «Inline»: el archivo entero en una columna, con los cambios marcados
    /// en su sitio por una barra de color.
    Inline,
    /// Los dos lados en paralelo.
    Split,
}

/// Operaciones de escritura.
#[allow(
    clippy::struct_excessive_bools,
    reason = "cada campo es una casilla independiente de las preferencias"
)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GitSettings {
    /// Qué hace «Pull» con la rama actual.
    pub pull: PullStrategy,
    /// Pedir confirmación antes de descartar cambios.
    pub confirm_discard: bool,
    /// Añadir `Signed-off-by` a los commits.
    pub sign_off: bool,
    /// Herramienta de merge externa (`git mergetool --tool`); sin valor,
    /// la de `merge.tool` de git.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_tool: Option<String>,
    /// Herramienta de diff externa (`git difftool --tool`); sin valor, la
    /// de `diff.tool` de git.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_tool: Option<String>,
    /// Qué hacer con los cambios sin commitear al cambiar de rama.
    pub local_changes: LocalChangesPolicy,
    /// Largo del resumen del commit a partir del cual se avisa. `0` no
    /// avisa.
    pub summary_limit: u32,
    /// Tras cada fetch, avanzar las ramas locales que siguen a su upstream
    /// cuando se puede hacer avance rápido.
    pub auto_fast_forward: bool,
    /// Pedir confirmación antes de un force push.
    pub confirm_force_push: bool,
    /// Antes de commitear, buscar tokens y claves privadas en lo que se
    /// añade, y avisar también de los archivos `.env` y de claves. No sale
    /// nada del equipo.
    pub check_secrets: bool,
    /// Ramas protegidas en este equipo (`main`, `release/*`): se avisa antes
    /// de commitear en ellas, siempre se pregunta antes de un force push o
    /// de borrarlas, y la limpieza tras un fetch no las toca.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protected_branches: Vec<String>,
    /// Ejecutable de git. Sin valor, el `git` del PATH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_path: Option<String>,
    /// Tras cada fetch, borrar las ramas locales ya fusionadas cuyo
    /// upstream desapareció del remoto (por ejemplo, al fusionar su PR).
    pub prune_gone_branches: bool,
    /// Al hacer push, publicar también los tags anotados de los commits que
    /// se suben (`--follow-tags`).
    pub follow_tags: bool,
    /// Revisar la ortografía del mensaje de commit.
    pub spell_check: bool,
    /// Idiomas del corrector (`es`, `en_US`…). Vacío: el de la interfaz y
    /// el inglés.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spell_languages: Vec<String>,
    /// Proxy de las operaciones de red de git.
    pub proxy: ProxyMode,
    /// Proxy manual (`http://host:puerto`), con `proxy = "manual"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
    /// Usar Git Credential Manager como credential helper (si está
    /// instalado), en lugar de los configurados en git.
    pub credential_manager: bool,
    /// Ejecutar git (y sus hooks) con las variables de entorno del shell de
    /// inicio de sesión del usuario (`PATH` de nvm, pyenv…). Solo en Linux
    /// y macOS.
    pub login_shell_env: bool,
}

/// Proxy para git (AUTH-06).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// El del sistema (variables de entorno o la configuración del
    /// escritorio); si no hay, sin proxy.
    #[default]
    System,
    /// Lo que diga la configuración de git (`http.proxy`), sin tocarla.
    Git,
    /// Sin proxy, aunque el sistema o git tengan uno.
    None,
    /// El de `proxy_url`.
    Manual,
}

impl Default for GitSettings {
    fn default() -> Self {
        Self {
            pull: PullStrategy::FastForwardOrMerge,
            confirm_discard: true,
            sign_off: false,
            merge_tool: None,
            diff_tool: None,
            local_changes: LocalChangesPolicy::Ask,
            summary_limit: 72,
            auto_fast_forward: true,
            confirm_force_push: true,
            check_secrets: true,
            protected_branches: Vec::new(),
            git_path: None,
            prune_gone_branches: false,
            follow_tags: false,
            spell_check: true,
            spell_languages: Vec::new(),
            proxy: ProxyMode::System,
            proxy_url: None,
            credential_manager: false,
            login_shell_env: true,
        }
    }
}

/// Qué hacer con los cambios sin commitear al cambiar de rama.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LocalChangesPolicy {
    /// Preguntar cada vez.
    #[default]
    Ask,
    /// Llevarlos a la otra rama.
    Keep,
    /// Dejarlos en un stash de la rama actual.
    Stash,
}

/// Integraciones con proveedores de hosting.
#[allow(
    clippy::struct_excessive_bools,
    reason = "interruptores independientes de las preferencias"
)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HostingSettings {
    /// Minutos entre actualizaciones de PRs e issues. `0` solo actualiza a
    /// mano.
    pub refresh_minutes: u32,
    /// Id de una aplicación OAuth de GitHub para iniciar sesión en el
    /// navegador (flujo de dispositivo). Sin valor, solo con token personal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_client_id: Option<String>,
    /// Id de una aplicación OAuth de GitLab para el flujo de dispositivo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gitlab_client_id: Option<String>,
    /// Id de una aplicación pública de Microsoft Entra ID con permiso para
    /// Azure DevOps, para entrar en el navegador (flujo de dispositivo).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub azure_client_id: Option<String>,
    /// Clave de un «consumer» OAuth de Bitbucket Cloud (con la dirección
    /// de vuelta `http://127.0.0.1:47813/callback`) para entrar en el
    /// navegador.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitbucket_client_id: Option<String>,
    /// Secreto de ese «consumer». Identifica a la app, no a la cuenta: en
    /// una app de escritorio no es un secreto de verdad (RFC 8252).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitbucket_client_secret: Option<String>,
    /// Aviso del sistema cuando fallan los checks de un PR propio.
    pub notify_checks: bool,
    /// Aviso del sistema cuando alguien revisa un PR propio.
    pub notify_reviews: bool,
    /// Aviso del sistema cuando alguien comenta en un PR propio.
    pub notify_comments: bool,
    /// Seguir revisando las cuentas (y avisando) con la ventana cerrada:
    /// cerrarla la oculta o la minimiza en lugar de salir.
    pub keep_running: bool,
}

impl HostingSettings {
    /// Hay algún aviso del sistema activado.
    pub fn notifies(&self) -> bool {
        self.notify_checks || self.notify_reviews || self.notify_comments
    }
}

impl Default for HostingSettings {
    fn default() -> Self {
        Self {
            refresh_minutes: 5,
            github_client_id: None,
            gitlab_client_id: None,
            azure_client_id: None,
            bitbucket_client_id: None,
            bitbucket_client_secret: None,
            notify_checks: false,
            notify_reviews: false,
            notify_comments: false,
            keep_running: false,
        }
    }
}

/// Apps externas.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Tools {
    /// Editor externo: el id de uno detectado (`code`, `subl`…) o una línea
    /// de comando con `{path}`. Sin valor, el primero que se encuentre.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    /// Terminal externa: id detectado (`kitty`, `wt`…) o línea de comando.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// Agentes de código que se pueden lanzar en la terminal de un worktree.
    /// El primero es el de por defecto.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AgentTool>,
}

/// Agente de código: cualquier programa de línea de comandos.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AgentTool {
    /// Nombre que se ve en los menús.
    pub name: String,
    /// Línea de comando. `{task}` se cambia por la tarea y `{path}` por la
    /// carpeta del worktree, cada uno como un único argumento.
    pub command: String,
}

/// Terminal integrada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalSettings {
    /// Shell que se lanza. Sin valor, `$SHELL` (o PowerShell en Windows).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Tamaño de letra en puntos.
    pub font_size: f32,
    /// Líneas que se guardan al desplazar hacia arriba.
    pub scrollback: u32,
    /// Alto del panel de terminales en píxeles (se ajusta arrastrando su borde).
    pub panel_height: f32,
    /// Con el lector de pantalla activo y la terminal enfocada, anunciar la
    /// salida nueva (tras una pausa breve y resumida si es larga).
    pub announce_output: bool,
    /// Familia de la fuente. Sin valor, la monoespaciada del tema.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Forma del cursor.
    pub cursor: TerminalCursor,
    /// Alto de cada línea respecto al tamaño de letra (1 a 2).
    pub line_height: f32,
}

/// Forma del cursor de la terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TerminalCursor {
    /// Bloque que invierte la celda.
    #[default]
    Block,
    /// Barra vertical a la izquierda de la celda.
    Bar,
    /// Raya bajo la celda.
    Underline,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            shell: None,
            font_size: 13.0,
            scrollback: 10_000,
            panel_height: 280.0,
            announce_output: true,
            font_family: None,
            cursor: TerminalCursor::Block,
            line_height: 1.35,
        }
    }
}

/// Actualizaciones automáticas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    /// Buscar, verificar e instalar la última versión estable al arrancar.
    /// Solo descarga: no envía datos de uso. La compilación para la tienda
    /// de Microsoft lo ignora (se actualiza por la tienda).
    pub check: bool,
    /// Repositorio de GitHub de las releases (`dueño/nombre`). Sin valor,
    /// el del proyecto.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            check: true,
            repo: None,
        }
    }
}

/// Plugins en Lua (docs/PLUGINS.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PluginSettings {
    /// Cargar los plugins instalados.
    pub enabled: bool,
    /// Modo seguro: ningún plugin usa la red ni ejecuta programas, aunque
    /// tenga el permiso o el modo de confianza.
    pub safe_mode: bool,
    /// Otro registro: una URL o un checkout local de la rama
    /// `plugin-registry`. Sin valor, el oficial.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
    /// Días como máximo desde que se firmó el índice o la lista de bloqueo;
    /// uno más viejo se rechaza (registro congelado).
    pub registry_max_age_days: u32,
    /// Tiempo de CPU de cada llamada a un plugin, en milisegundos.
    pub time_limit_ms: u32,
    /// Memoria de cada plugin, en MiB.
    pub memory_limit_mb: u32,
    /// Modo de desarrollo: permite instalar plugins desde una carpeta, sin
    /// firma.
    pub developer_mode: bool,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            safe_mode: false,
            registry: None,
            registry_max_age_days: 30,
            time_limit_ms: 2000,
            memory_limit_mb: 64,
            developer_mode: false,
        }
    }
}

/// Proveedor del asistente de IA.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    /// API de mensajes de Anthropic.
    #[default]
    Anthropic,
    /// API de chat de `OpenAI`.
    OpenAi,
    /// Gemini de Google.
    Gemini,
    /// Azure `OpenAI`: `base_url` es el recurso
    /// (`https://<recurso>.openai.azure.com`) y `model`, el despliegue.
    AzureOpenAi,
    /// Cualquier servidor con la API de chat compatible con `OpenAI`
    /// (modelos locales incluidos: Ollama, LM Studio, `OpenRouter`…).
    OpenAiCompatible,
}

/// Modelo de cada función del asistente. Sin valor, el general
/// (`ai.model`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiModels {
    /// Mensaje de commit y de stash.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_message: Option<String>,
    /// Explicar commits, rangos, ramas y cambios sin commitear.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explain: Option<String>,
    /// Título y descripción de un PR.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
    /// Componer commits a partir de lo preparado.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compose: Option<String>,
    /// Ayuda con conflictos.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflicts: Option<String>,
}

impl AiModels {
    /// Si no hay ningún modelo por función.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Asistente de IA con clave propia. Está apagado hasta que se activa; la
/// clave se guarda en el llavero del sistema, nunca en este archivo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "interruptores independientes del archivo de ajustes"
)]
pub struct AiSettings {
    /// Activa las acciones de IA (mensaje de commit, explicar commit,
    /// descripción de PR).
    pub enabled: bool,
    pub provider: AiProvider,
    /// Modelo. Sin valor, el recomendado para el proveedor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// URL base de la API. Obligatoria con `open_ai_compatible`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// El usuario ya aceptó el aviso de que los cambios se envían al
    /// proveedor.
    pub acknowledged: bool,
    /// Modelo por función (sustituye a `model` en esa función).
    #[serde(skip_serializing_if = "AiModels::is_empty")]
    pub models: AiModels,
    /// Instrucciones propias que se añaden a las de cada petición (estilo,
    /// convenciones del equipo, idioma de los mensajes…).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Muestra lo que se va a enviar y pide confirmación antes de cada
    /// petición.
    pub preview: bool,
    /// Tapa los secretos reconocibles (claves privadas, tokens, contraseñas)
    /// antes de enviar.
    pub redact_secrets: bool,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: AiProvider::default(),
            model: None,
            base_url: None,
            acknowledged: false,
            models: AiModels::default(),
            instructions: None,
            preview: false,
            redact_secrets: true,
        }
    }
}

/// Cómo integrar los cambios remotos al hacer pull.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PullStrategy {
    /// Avance rápido si se puede; si no, commit de merge.
    #[default]
    FastForwardOrMerge,
    /// Solo avance rápido; falla si las ramas divergieron.
    FastForwardOnly,
    /// Rebase de los commits locales sobre los remotos.
    Rebase,
}

/// Privacidad: telemetría y reportes de errores son opt-in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Privacy {
    pub telemetry: Consent,
    pub crash_reports: Consent,
    /// Otro servidor de telemetría y reportes de errores, como DSN
    /// (`https://<clave>@<host>/<id>`). Sin valor, el del proyecto. Solo se
    /// usa con consentimiento; sirve para pruebas o un servidor propio.
    #[serde(skip_serializing_if = "Option::is_none", alias = "crash_dsn")]
    pub collector_dsn: Option<String>,
    /// Obsoleto: la telemetría usa `collector_dsn`. Se acepta para no romper
    /// archivos antiguos, pero se ignora.
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub otlp_endpoint: Option<String>,
    /// Descargar avatares de autores (Gravatar o la cuenta de GitHub). Se
    /// envía el hash SHA-256 del correo, nunca el correo en claro.
    pub remote_avatars: bool,
    /// Días que se conserva el Activity Log.
    pub activity_log_retention_days: u32,
    /// Días que se conserva el registro de auditoría.
    pub audit_log_retention_days: u32,
}

impl Default for Privacy {
    fn default() -> Self {
        Self {
            telemetry: Consent::default(),
            crash_reports: Consent::default(),
            collector_dsn: None,
            otlp_endpoint: None,
            remote_avatars: false,
            activity_log_retention_days: 30,
            audit_log_retention_days: 180,
        }
    }
}

/// Consentimiento explícito del usuario. Desactivado hasta que se acepte.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Consent {
    pub enabled: bool,
    /// Momento en que el usuario decidió (aceptó o rechazó).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub decided_at: Option<Timestamp>,
}

impl Consent {
    /// Registra la decisión del usuario.
    pub fn decide(&mut self, enabled: bool, now: Timestamp) {
        self.enabled = enabled;
        self.decided_at = Some(now);
    }

    /// `true` si el usuario todavía no respondió.
    pub fn is_pending(&self) -> bool {
        self.decided_at.is_none()
    }
}

/// Logs técnicos.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Logging {
    /// Filtro de `tracing` (`info`, `debug`, `freekraken=trace,info`, …).
    pub level: String,
    /// Escribir los archivos de log en JSON.
    pub json: bool,
    /// Días que se conservan los archivos de log.
    pub retention_days: u32,
}

impl Default for Logging {
    fn default() -> Self {
        Self {
            level: "info".into(),
            json: false,
            retention_days: 7,
        }
    }
}
