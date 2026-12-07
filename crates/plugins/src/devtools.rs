//! Herramientas para escribir plugins: `freekraken plugin new | check |
//! pack`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::install::{
    MAX_FILE_BYTES, MAX_FILES, MAX_TOTAL_BYTES, format_sums, plugin_files, sha256_hex,
};
use crate::manifest::{MAIN_FILE, MANIFEST_FILE, Manifest, SUMS_FILE, is_safe_relative};
use crate::permission::{Permission, Policy};
use crate::runtime::{Limits, Runtime, Setup};
use crate::texts::{self, Texts};
use crate::{PluginError, Result};

/// Archivos de la plantilla (los mismos que la rama `plugin-template`).
pub const TEMPLATE: &[(&str, &str)] = &[
    ("manifest.toml", include_str!("../template/manifest.toml")),
    ("main.lua", include_str!("../template/main.lua")),
    ("lang/en.toml", include_str!("../template/lang/en.toml")),
    ("lang/es.toml", include_str!("../template/lang/es.toml")),
    ("help/en.md", include_str!("../template/help/en.md")),
    ("help/es.md", include_str!("../template/help/es.md")),
    ("LICENSE", include_str!("../template/LICENSE")),
    ("README.md", include_str!("../template/README.md")),
];

/// Crea `<parent>/<name>` con la plantilla.
pub fn new_plugin(parent: &Path, name: &str, author: &str) -> Result<PathBuf> {
    if !crate::manifest::is_identifier(name) {
        return Err(PluginError::Manifest(format!(
            "nombre «{name}»: solo [a-z0-9_-]"
        )));
    }
    let valid_author = !author.is_empty()
        && author
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid_author {
        return Err(PluginError::Manifest(format!(
            "autor «{author}»: solo [A-Za-z0-9_-]"
        )));
    }
    let dir = parent.join(name);
    if dir.exists() {
        return Err(PluginError::Manifest(format!(
            "{} ya existe",
            dir.display()
        )));
    }
    let version = crate::app_version();
    let year = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .strftime("%Y")
        .to_string();
    for (path, content) in TEMPLATE {
        let text = content
            .replace("{{name}}", name)
            .replace("{{author}}", author)
            .replace(
                "{{version}}",
                &format!("{}.{}.0", version.major, version.minor),
            )
            .replace("{{year}}", &year);
        let full = dir.join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(full, text)?;
    }
    Ok(dir)
}

/// Resultado de `plugin check`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl Report {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    fn error(&mut self, text: impl Into<String>) {
        self.errors.push(text.into());
    }

    fn warn(&mut self, text: impl Into<String>) {
        self.warnings.push(text.into());
    }
}

/// Si un título parece una clave de traducción (`commands.hello`).
fn looks_like_key(text: &str) -> bool {
    text.contains('.')
        && !text.contains(' ')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Comprueba un plugin antes de publicarlo: manifiesto, permisos,
/// traducciones, archivos y que `main.lua` cargue y defina lo que declara.
pub fn check(dir: &Path) -> Report {
    let mut report = Report::default();
    let manifest = match Manifest::load(dir) {
        Ok(m) => m,
        Err(err) => {
            report.error(err.to_string());
            return report;
        }
    };
    check_files(dir, &manifest, &mut report);
    let texts = check_translations(dir, &manifest, &mut report);
    check_code(dir, &manifest, texts, &mut report);
    if manifest.license.is_none() {
        report.warn("el manifiesto no declara license");
    }
    if !dir.join("LICENSE").is_file() {
        report.warn("falta el archivo LICENSE");
    }
    if manifest.requires_trust {
        report.warn("requires_trust: la revisión del registro será más estricta");
    }
    for permission in manifest.parsed_permissions().unwrap_or_default() {
        match permission {
            Permission::Net(host) if host.starts_with("*.") => {
                report.warn(format!("net:{host} cubre todos los subdominios"));
            }
            Permission::Fs(path) if path == "." => {
                report.warn("fs:. da acceso a todo el repo");
            }
            _ => {}
        }
    }
    report
}

fn check_files(dir: &Path, manifest: &Manifest, report: &mut Report) {
    if !dir.join(MAIN_FILE).is_file() {
        report.error(format!("falta {MAIN_FILE}"));
    }
    let files = match plugin_files(dir) {
        Ok(files) => files,
        Err(err) => {
            report.error(err.to_string());
            return;
        }
    };
    if files.len() > MAX_FILES {
        report.error(format!("más de {MAX_FILES} archivos"));
    }
    let mut total = 0;
    let mut lower = BTreeSet::new();
    for file in &files {
        if !is_safe_relative(file) {
            report.error(format!("nombre de archivo no válido: {file}"));
        }
        if !lower.insert(file.to_lowercase()) {
            report.error(format!("{file} solo se distingue de otro por mayúsculas"));
        }
        let size = std::fs::metadata(dir.join(file)).map_or(0, |m| m.len());
        if size > MAX_FILE_BYTES {
            report.error(format!(
                "{file} supera {} MiB",
                MAX_FILE_BYTES / 1024 / 1024
            ));
        }
        total += size;
    }
    if total > MAX_TOTAL_BYTES {
        report.error(format!(
            "el plugin supera {} MiB",
            MAX_TOTAL_BYTES / 1024 / 1024
        ));
    }
    for image in manifest.icon.iter().chain(&manifest.screenshots) {
        if !files.contains(image) {
            report.error(format!("no existe {image}"));
        }
    }
}

fn check_translations(dir: &Path, manifest: &Manifest, report: &mut Report) -> Texts {
    let mut tables = BTreeMap::new();
    for lang in manifest.all_languages() {
        let path = dir.join("lang").join(format!("{lang}.toml"));
        match std::fs::read_to_string(&path) {
            Ok(text) => match texts::parse(&text) {
                Ok(table) => {
                    tables.insert(lang.clone(), table);
                }
                Err(err) => report.error(format!("lang/{lang}.toml: {err}")),
            },
            Err(_) => report.error(format!("falta lang/{lang}.toml")),
        }
        if !dir.join("help").join(format!("{lang}.md")).is_file() {
            report.warn(format!("falta help/{lang}.md"));
        }
    }
    // Todas las traducciones tienen las mismas claves.
    let all: BTreeSet<&String> = tables.values().flat_map(BTreeMap::keys).collect();
    for (lang, table) in &tables {
        for key in &all {
            if !table.contains_key(*key) {
                report.error(format!("lang/{lang}.toml: falta {key}"));
            }
        }
    }
    // Los títulos con forma de clave tienen traducción.
    let mut titles: Vec<&str> = Vec::new();
    titles.extend(manifest.commands.iter().map(|c| c.title.as_str()));
    titles.extend(manifest.columns.iter().map(|c| c.title.as_str()));
    titles.extend(manifest.diff_actions.iter().map(|c| c.title.as_str()));
    titles.extend(manifest.panels.iter().map(|c| c.title.as_str()));
    titles.extend(manifest.commit_message.iter().map(|c| c.title.as_str()));
    for decl in manifest.settings.values() {
        titles.extend(decl.label.as_deref());
        titles.extend(decl.description.as_deref());
    }
    for title in titles {
        if looks_like_key(title) && !all.iter().any(|k| *k == title) {
            report.error(format!("el título {title} no está en lang/"));
        }
    }
    Texts::from_tables(&manifest.default_language, tables)
}

fn check_code(dir: &Path, manifest: &Manifest, texts: Texts, report: &mut Report) {
    if !dir.join(MAIN_FILE).is_file() {
        return;
    }
    // Se carga sin repo ni permisos: solo se ejecuta el cuerpo de main.lua
    // y `setup`.
    let setup = Setup {
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        dir: dir.to_path_buf(),
        policy: Policy::default(),
        texts,
        locale: manifest.default_language.clone(),
        settings: crate::settings::resolve(&manifest.settings, &BTreeMap::new()),
        panels: manifest.panels.iter().map(|p| p.id.clone()).collect(),
        limits: Limits::default(),
        events: None,
    };
    let runtime = match Runtime::load(setup) {
        Ok(runtime) => runtime,
        Err(err) => {
            report.error(format!("{MAIN_FILE}: {err}"));
            return;
        }
    };
    let exported: BTreeSet<String> = runtime.exported().into_iter().collect();
    let mut need = |name: String| {
        if !exported.contains(&name) {
            report.errors.push(format!("{MAIN_FILE} no define {name}"));
        }
    };
    for c in &manifest.commands {
        need(format!("commands.{}", c.id));
    }
    for c in &manifest.columns {
        need(format!("columns.{}", c.id));
    }
    for c in &manifest.diff_actions {
        need(format!("diff_actions.{}", c.id));
    }
    for c in &manifest.panels {
        need(format!("panels.{}.render", c.id));
    }
    if manifest.commit_message.is_some() {
        need("commit_message".to_owned());
    }
    for hook in &manifest.hooks {
        let name = format!("hooks.{}", hook.as_str());
        if !exported.contains(&name) {
            report.warn(format!("{MAIN_FILE} no define {name}"));
        }
    }
    for name in &exported {
        if let Some(hook) = name.strip_prefix("hooks.")
            && !manifest.hooks.iter().any(|h| h.as_str() == hook)
        {
            report.warn(format!("{name} no está en hooks: no se llamará"));
        }
    }
}

/// Prepara el plugin para el registro: lo comprueba, lo copia a
/// `<out>/registry/plugins/<inicial>/<autor>/<nombre>/` con la tabla
/// `[files]` y `sha256.sum`, y actualiza `<out>/registry/index.toml`. La
/// firma la añade el flujo de CI de la rama `plugin-registry`.
pub fn pack(dir: &Path, out: &Path) -> Result<PathBuf> {
    let report = check(dir);
    if !report.is_ok() {
        return Err(PluginError::Manifest(report.errors.join("; ")));
    }
    let manifest = Manifest::load(dir)?;
    let target = out.join("registry").join(manifest.registry_path());
    if target.exists() {
        std::fs::remove_dir_all(&target)?;
    }
    let mut hashes = BTreeMap::new();
    for file in plugin_files(dir)? {
        let bytes = std::fs::read(dir.join(&file))?;
        hashes.insert(file.clone(), sha256_hex(&bytes));
        let full = target.join(&file);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(full, bytes)?;
    }
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILE))?;
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| PluginError::Manifest(e.to_string()))?;
    let mut files = toml_edit::Table::new();
    for (path, hash) in &hashes {
        files.insert(path, toml_edit::value(hash.as_str()));
    }
    doc.insert("files", toml_edit::Item::Table(files));
    std::fs::write(target.join(MANIFEST_FILE), doc.to_string())?;
    std::fs::write(target.join(SUMS_FILE), format_sums(&hashes))?;
    update_index(
        &out.join("registry").join(crate::registry::INDEX_FILE),
        dir,
        &manifest,
    )?;
    Ok(target)
}

/// Escribe la entrada del plugin en `index.toml`, conservando el resto.
fn update_index(path: &Path, dir: &Path, manifest: &Manifest) -> Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| PluginError::Registry(e.to_string()))?;
    if !doc.contains_table("plugins") {
        let mut plugins = toml_edit::Table::new();
        plugins.set_implicit(true);
        doc.insert("plugins", toml_edit::Item::Table(plugins));
    }
    let mut entry = toml_edit::Table::new();
    let array = |items: &[String]| {
        toml_edit::value(
            items
                .iter()
                .map(String::as_str)
                .collect::<toml_edit::Array>(),
        )
    };
    entry.insert("version", toml_edit::value(manifest.version.as_str()));
    entry.insert("author", toml_edit::value(manifest.author.as_str()));
    entry.insert(
        "description",
        toml_edit::value(manifest.description.as_str()),
    );
    let texts = Texts::load(dir, manifest);
    let mut descriptions = toml_edit::InlineTable::new();
    for lang in manifest.all_languages() {
        if lang != manifest.default_language
            && texts.has_language(&lang)
            && let Some(text) = texts.get(&lang, "plugin.description")
        {
            descriptions.insert(&lang, text.into());
        }
    }
    if !descriptions.is_empty() {
        entry.insert("descriptions", toml_edit::value(descriptions));
    }
    if let Some(license) = &manifest.license {
        entry.insert("license", toml_edit::value(license.as_str()));
    }
    if let Some(homepage) = &manifest.homepage {
        entry.insert("homepage", toml_edit::value(homepage.as_str()));
    }
    if let Some(min) = &manifest.min_freekraken {
        entry.insert("min_freekraken", toml_edit::value(min.as_str()));
    }
    entry.insert("languages", array(&manifest.all_languages()));
    entry.insert("tags", array(&manifest.tags));
    entry.insert("permissions", array(&manifest.permissions));
    if manifest.requires_trust {
        entry.insert("requires_trust", toml_edit::value(true));
    }
    doc["plugins"][manifest.name.as_str()] = toml_edit::Item::Table(entry);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, doc.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::install::verify_installed;
    use crate::registry::Index;

    #[test]
    fn the_template_passes_its_own_check() {
        let parent = tempfile::tempdir().unwrap();
        let dir = new_plugin(parent.path(), "hello", "FittyAr").unwrap();
        let report = check(&dir);
        assert_eq!(report.errors, Vec::<String>::new());
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let manifest = Manifest::load(&dir).unwrap();
        assert_eq!(manifest.author, "FittyAr");
        assert!(manifest.supports(&crate::app_version()));
        assert!(new_plugin(parent.path(), "hello", "FittyAr").is_err());
        assert!(new_plugin(parent.path(), "Bad Name", "FittyAr").is_err());
    }

    #[test]
    fn check_finds_the_usual_mistakes() {
        let parent = tempfile::tempdir().unwrap();
        let dir = new_plugin(parent.path(), "broken", "me").unwrap();
        // Una clave que falta en un idioma, un comando sin función y un
        // título sin traducción.
        std::fs::write(
            dir.join("lang/es.toml"),
            "[commands]\nhello = \"Saludar\"\n",
        )
        .unwrap();
        let manifest = std::fs::read_to_string(dir.join("manifest.toml")).unwrap();
        let manifest = manifest.replace(
            "[settings.greeting]",
            "[[commands]]\nid = \"missing\"\ntitle = \"commands.missing\"\n\n[settings.greeting]",
        );
        std::fs::write(dir.join("manifest.toml"), manifest).unwrap();
        std::fs::remove_file(dir.join("help/es.md")).unwrap();
        let report = check(&dir);
        let all = report.errors.join("\n");
        assert!(all.contains("lang/es.toml: falta messages.hello"), "{all}");
        assert!(all.contains("no define commands.missing"), "{all}");
        assert!(all.contains("commands.missing no está en lang/"), "{all}");
        assert!(report.warnings.iter().any(|w| w.contains("help/es.md")));

        std::fs::write(dir.join("main.lua"), "return {").unwrap();
        assert!(check(&dir).errors.iter().any(|e| e.starts_with("main.lua")));
        std::fs::write(dir.join("manifest.toml"), "name = 1").unwrap();
        assert!(!check(&dir).is_ok());
    }

    #[test]
    fn pack_writes_hashes_and_the_index_entry() {
        let parent = tempfile::tempdir().unwrap();
        let dir = new_plugin(parent.path(), "hello", "FittyAr").unwrap();
        std::fs::write(dir.join(".secret"), "no se publica").unwrap();
        let out = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(out.path().join("registry")).unwrap();
        std::fs::write(
            out.path().join("registry/index.toml"),
            "# Índice del registro\n[plugins.other]\nversion = \"1.0.0\"\nauthor = \"x\"\ndescription = \"x\"\n",
        )
        .unwrap();
        let target = pack(&dir, out.path()).unwrap();
        assert_eq!(target, out.path().join("registry/plugins/f/FittyAr/hello"));
        let manifest = Manifest::load(&target).unwrap();
        assert_eq!(manifest.files.len(), 7);
        assert!(!manifest.files.contains_key(".secret"));
        assert!(verify_installed(&target, &manifest).is_ok());
        let sums = crate::install::parse_sums(
            &std::fs::read_to_string(target.join("sha256.sum")).unwrap(),
        )
        .unwrap();
        assert_eq!(sums, manifest.files);
        // El comentario del manifiesto se conserva.
        let text = std::fs::read_to_string(target.join("manifest.toml")).unwrap();
        assert!(text.starts_with("# Manifiesto del plugin"));
        let index_text = std::fs::read_to_string(out.path().join("registry/index.toml")).unwrap();
        assert!(index_text.starts_with("# Índice del registro"));
        let index = Index::parse(&index_text).unwrap();
        assert_eq!(index.plugins.len(), 2);
        let entry = &index.plugins["hello"];
        assert_eq!(entry.version, "0.1.0");
        assert_eq!(entry.permissions, vec!["repo:read".to_owned()]);
        assert_eq!(entry.languages, vec!["en".to_owned(), "es".to_owned()]);
        // Volver a empaquetar reemplaza la entrada.
        pack(&dir, out.path()).unwrap();
        let index =
            Index::parse(&std::fs::read_to_string(out.path().join("registry/index.toml")).unwrap())
                .unwrap();
        assert_eq!(index.plugins.len(), 2);
    }

    #[test]
    fn pack_refuses_plugins_with_errors() {
        let parent = tempfile::tempdir().unwrap();
        let dir = new_plugin(parent.path(), "hello", "FittyAr").unwrap();
        std::fs::remove_file(dir.join("main.lua")).unwrap();
        let out = tempfile::tempdir().unwrap();
        assert!(pack(&dir, out.path()).is_err());
        assert!(!out.path().join("registry").exists());
    }
}
