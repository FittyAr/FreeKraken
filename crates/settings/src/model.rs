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
    pub git: GitSettings,
    pub hosting: HostingSettings,
    pub privacy: Privacy,
    pub logging: Logging,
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
}

impl Default for General {
    fn default() -> Self {
        Self {
            locale: None,
            restore_tabs: true,
            auto_fetch_minutes: 5,
            initial_graph_commits: 2_000,
        }
    }
}

/// Aspecto visual.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    pub theme: ThemeChoice,
    pub avatars: AvatarStyle,
    pub density: Density,
    /// Mostrar fechas absolutas en lugar de relativas ("hace 2 h").
    pub absolute_dates: bool,
    /// Zoom de la interfaz, de 0.8 a 3.0.
    pub zoom: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            avatars: AvatarStyle::Avatar,
            density: Density::Normal,
            absolute_dates: false,
            zoom: 1.0,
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
}

impl Default for GraphSettings {
    fn default() -> Self {
        Self {
            show_refs: true,
            show_author: true,
            show_date: true,
            show_sha: true,
            highlight_on_hover: true,
        }
    }
}

/// Vista de diff.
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
}

impl Default for DiffSettings {
    fn default() -> Self {
        Self {
            layout: DiffLayout::Unified,
            full_file: false,
            wrap: false,
            context_lines: 3,
        }
    }
}

impl DiffSettings {
    pub const MAX_CONTEXT_LINES: u32 = 50;

    /// Contexto limitado al rango admitido.
    pub fn clamped_context(&self) -> u32 {
        self.context_lines.min(Self::MAX_CONTEXT_LINES)
    }
}

/// Disposición del diff: una columna o los dos lados en paralelo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffLayout {
    #[default]
    Unified,
    Split,
}

/// Operaciones de escritura.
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
}

impl Default for GitSettings {
    fn default() -> Self {
        Self {
            pull: PullStrategy::FastForwardOrMerge,
            confirm_discard: true,
            sign_off: false,
            merge_tool: None,
            diff_tool: None,
        }
    }
}

/// Integraciones con proveedores de hosting.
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
}

impl Default for HostingSettings {
    fn default() -> Self {
        Self {
            refresh_minutes: 5,
            github_client_id: None,
            gitlab_client_id: None,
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
    /// Endpoint OTLP/HTTP para telemetría (solo se usa con consentimiento).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub otlp_endpoint: Option<String>,
    /// DSN para reportes de errores (solo se usa con consentimiento).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crash_dsn: Option<String>,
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
            otlp_endpoint: None,
            crash_dsn: None,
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
