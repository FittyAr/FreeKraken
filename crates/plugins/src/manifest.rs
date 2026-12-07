//! `manifest.toml`: identidad, permisos, puntos de extensión, ajustes y
//! hashes de los archivos de un plugin.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::permission::Permission;
use crate::settings::SettingDecl;
use crate::{PluginError, Result};

/// Nombre del manifiesto dentro de la carpeta del plugin.
pub const MANIFEST_FILE: &str = "manifest.toml";
/// Script de entrada.
pub const MAIN_FILE: &str = "main.lua";
/// Lista de hashes legible (`<sha256>  <ruta>`).
pub const SUMS_FILE: &str = "sha256.sum";

/// Hook de ciclo de vida.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hook {
    /// Se abrió un repo en una pestaña.
    RepoOpened,
    /// Antes de un commit: el plugin puede cancelarlo.
    BeforeCommit,
    AfterCommit,
    /// Terminó un fetch (o un pull).
    Fetch,
    Push,
    /// Cambió la rama actual.
    BranchChanged,
}

impl Hook {
    pub const ALL: [Self; 6] = [
        Self::RepoOpened,
        Self::BeforeCommit,
        Self::AfterCommit,
        Self::Fetch,
        Self::Push,
        Self::BranchChanged,
    ];

    /// Nombre en el manifiesto y en `M.hooks`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RepoOpened => "repo_opened",
            Self::BeforeCommit => "before_commit",
            Self::AfterCommit => "after_commit",
            Self::Fetch => "fetch",
            Self::Push => "push",
            Self::BranchChanged => "branch_changed",
        }
    }
}

/// Dónde se ofrece un comando.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandContext {
    /// Paleta de comandos.
    Palette,
    /// Menú contextual de un commit.
    Commit,
    /// Menú contextual de una rama (local o remota).
    Branch,
    /// Menú contextual de un archivo.
    File,
}

impl CommandContext {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Palette => "palette",
            Self::Commit => "commit",
            Self::Branch => "branch",
            Self::File => "file",
        }
    }
}

/// Comando declarado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandDecl {
    pub id: String,
    /// Clave de traducción del plugin (o texto literal).
    pub title: String,
    #[serde(default = "default_contexts")]
    pub contexts: Vec<CommandContext>,
}

fn default_contexts() -> Vec<CommandContext> {
    vec![CommandContext::Palette]
}

/// Columna extra del grafo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnDecl {
    pub id: String,
    pub title: String,
    /// Ancho en píxeles.
    #[serde(default = "default_column_width")]
    pub width: u32,
}

fn default_column_width() -> u32 {
    90
}

/// Acción sobre el diff abierto, o panel declarativo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemDecl {
    pub id: String,
    pub title: String,
}

/// Proveedor del mensaje de commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDecl {
    pub title: String,
}

/// Manifiesto de un plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    /// Versión mínima de FreeKraken.
    #[serde(default)]
    pub min_freekraken: Option<String>,
    #[serde(default = "default_language")]
    pub default_language: String,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub screenshots: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Permisos como texto (`repo:read`, `net:api.example.com`…).
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Pide el modo de confianza (ejecutar programas externos).
    #[serde(default)]
    pub requires_trust: bool,
    /// Programas que puede ejecutar en modo de confianza.
    #[serde(default)]
    pub programs: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<Hook>,
    #[serde(default)]
    pub commands: Vec<CommandDecl>,
    #[serde(default)]
    pub commit_message: Option<ProviderDecl>,
    #[serde(default)]
    pub columns: Vec<ColumnDecl>,
    #[serde(default)]
    pub diff_actions: Vec<ItemDecl>,
    #[serde(default)]
    pub panels: Vec<ItemDecl>,
    #[serde(default)]
    pub settings: BTreeMap<String, SettingDecl>,
    /// SHA-256 de cada archivo publicado (lo escribe `plugin pack`).
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

fn default_language() -> String {
    "en".to_owned()
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        let manifest: Self =
            toml::from_str(text).map_err(|err| PluginError::Manifest(err.message().to_owned()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(MANIFEST_FILE);
        let text = std::fs::read_to_string(&path)
            .map_err(|err| PluginError::Manifest(format!("{}: {err}", path.display())))?;
        Self::parse(&text)
    }

    /// Versión como semver.
    pub fn semver(&self) -> Result<semver::Version> {
        semver::Version::parse(&self.version)
            .map_err(|err| PluginError::Manifest(format!("version: {err}")))
    }

    /// Permisos interpretados.
    pub fn parsed_permissions(&self) -> Result<Vec<Permission>> {
        self.permissions.iter().map(|p| p.parse()).collect()
    }

    /// Idiomas, con el predeterminado siempre incluido.
    pub fn all_languages(&self) -> Vec<String> {
        let mut out = vec![self.default_language.clone()];
        for lang in &self.languages {
            if !out.contains(lang) {
                out.push(lang.clone());
            }
        }
        out
    }

    /// Si la versión de la app cumple `min_freekraken`.
    pub fn supports(&self, app: &semver::Version) -> bool {
        self.min_freekraken
            .as_deref()
            .and_then(|v| semver::Version::parse(v).ok())
            .is_none_or(|min| *app >= min)
    }

    /// Ruta del plugin dentro de `registry/`.
    pub fn registry_path(&self) -> String {
        registry_path(&self.author, &self.name)
    }

    /// Comprobaciones que no dependen de los archivos.
    pub fn validate(&self) -> Result<()> {
        let bad = |msg: String| Err(PluginError::Manifest(msg));
        if !is_identifier(&self.name) {
            return bad(format!("name «{}»: solo [a-z0-9_-]", self.name));
        }
        if !is_author(&self.author) {
            return bad(format!("author «{}»: solo [A-Za-z0-9_-]", self.author));
        }
        self.semver()?;
        if let Some(min) = &self.min_freekraken
            && semver::Version::parse(min).is_err()
        {
            return bad(format!("min_freekraken «{min}» no es semver"));
        }
        if self.description.trim().is_empty() {
            return bad("description vacía".to_owned());
        }
        for lang in self.all_languages() {
            if !is_language(&lang) {
                return bad(format!("idioma «{lang}» no válido"));
            }
        }
        self.parsed_permissions()?;
        if !self.programs.is_empty() && !self.requires_trust {
            return bad("programs requiere requires_trust = true".to_owned());
        }
        for program in &self.programs {
            if !is_program(program) {
                return bad(format!("programa «{program}»: solo un nombre, sin rutas"));
            }
        }
        let mut ids = std::collections::HashSet::new();
        let all_ids = self
            .commands
            .iter()
            .map(|c| ("commands", &c.id))
            .chain(self.columns.iter().map(|c| ("columns", &c.id)))
            .chain(self.diff_actions.iter().map(|c| ("diff_actions", &c.id)))
            .chain(self.panels.iter().map(|c| ("panels", &c.id)));
        for (kind, id) in all_ids {
            if !is_identifier(id) {
                return bad(format!("{kind}: id «{id}» no válido"));
            }
            if !ids.insert((kind, id.as_str())) {
                return bad(format!("{kind}: id «{id}» repetido"));
            }
        }
        if self.commands.iter().any(|c| c.contexts.is_empty()) {
            return bad("commands: contexts vacío".to_owned());
        }
        for (key, decl) in &self.settings {
            if !is_identifier(key) {
                return bad(format!("settings: clave «{key}» no válida"));
            }
            decl.validate()
                .map_err(|err| PluginError::Manifest(format!("settings.{key}: {err}")))?;
        }
        for path in self.files.keys() {
            if !is_safe_relative(path) {
                return bad(format!("files: ruta «{path}» no válida"));
            }
        }
        Ok(())
    }
}

/// `plugins/<inicial>/<autor>/<nombre>`.
pub fn registry_path(author: &str, name: &str) -> String {
    let shard = author
        .chars()
        .next()
        .filter(char::is_ascii_alphabetic)
        .map_or('_', |c| c.to_ascii_lowercase());
    format!("plugins/{shard}/{author}/{name}")
}

/// Nombre de plugin, de comando o de ajuste.
pub fn is_identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !text.starts_with('-')
}

fn is_author(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_language(text: &str) -> bool {
    (2..=3).contains(&text.len()) && text.chars().all(|c| c.is_ascii_lowercase())
}

fn is_program(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && text != "."
        && text != ".."
}

/// Ruta relativa con `/`, sin `..`, sin componentes ocultos ni vacíos.
pub fn is_safe_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with(' ')
                && part
                    .chars()
                    .all(|c| !c.is_control() && !matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    pub(crate) const SAMPLE: &str = r#"
name = "demo"
version = "1.0.0"
author = "FittyAr"
description = "Demo"
languages = ["en", "es"]
permissions = ["repo:read", "net:api.example.com"]
hooks = ["repo_opened", "before_commit"]

[[commands]]
id = "hello"
title = "commands.hello"
contexts = ["palette", "branch"]

[commit_message]
title = "provider.title"

[[columns]]
id = "kind"
title = "columns.kind"

[settings.scope]
type = "choice"
default = "feat"
options = ["feat", "fix"]
"#;

    #[test]
    fn parses_a_complete_manifest() {
        let manifest = Manifest::parse(SAMPLE).unwrap();
        assert_eq!(manifest.name, "demo");
        assert_eq!(manifest.hooks, vec![Hook::RepoOpened, Hook::BeforeCommit]);
        assert_eq!(
            manifest.commands[0].contexts,
            vec![CommandContext::Palette, CommandContext::Branch]
        );
        assert_eq!(manifest.columns[0].width, 90);
        assert_eq!(manifest.all_languages(), vec!["en", "es"]);
        assert_eq!(manifest.registry_path(), "plugins/f/FittyAr/demo");
    }

    #[test]
    fn rejects_bad_fields() {
        let cases = [
            ("name = \"demo\"", "name = \"Demo Plugin\""),
            ("version = \"1.0.0\"", "version = \"uno\""),
            ("\"net:api.example.com\"", "\"net:https://x\""),
            ("\"before_commit\"", "\"on_everything\""),
            ("id = \"kind\"", "id = \"hello\"\n"),
        ];
        for (from, to) in cases {
            let text = SAMPLE.replacen(from, to, 1);
            if from.starts_with("id") {
                // Un id repetido en otra lista sí vale.
                assert!(Manifest::parse(&text).is_ok());
                continue;
            }
            assert!(Manifest::parse(&text).is_err(), "{to}");
        }
        assert!(Manifest::parse(&format!("{SAMPLE}\nunknown = 1")).is_err());
    }

    #[test]
    fn programs_need_trust() {
        let text = SAMPLE.replace("hooks =", "programs = [\"cargo\"]\nhooks =");
        assert!(Manifest::parse(&text).is_err());
        let text = text.replace("programs", "requires_trust = true\nprograms");
        assert!(Manifest::parse(&text).is_ok());
        let text = text.replace("\"cargo\"", "\"/bin/sh\"");
        assert!(Manifest::parse(&text).is_err());
    }

    #[test]
    fn checks_min_version() {
        let mut manifest = Manifest::parse(SAMPLE).unwrap();
        manifest.min_freekraken = Some("0.5.0".into());
        assert!(!manifest.supports(&semver::Version::new(0, 4, 9)));
        assert!(manifest.supports(&semver::Version::new(0, 5, 0)));
    }

    #[test]
    fn safe_paths() {
        for ok in ["main.lua", "lang/es.toml", "help/en.md"] {
            assert!(is_safe_relative(ok), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            ".hidden",
            "a//b",
            "c:\\x",
            "a\\b",
            "x?",
        ] {
            assert!(!is_safe_relative(bad), "{bad}");
        }
        assert_eq!(registry_path("_x", "n"), "plugins/_/_x/n");
    }
}
