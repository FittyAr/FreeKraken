use std::collections::BTreeMap;
use std::fmt::Write as _;

use pretty_assertions::assert_eq;

use super::*;
use crate::install::{format_sums, install_from_registry, sha256_hex, uninstall, verify_installed};

pub(crate) const NOW: i64 = 1_800_000_000;

pub(crate) fn sign(pair: &minisign::KeyPair, data: &[u8], comment: &str) -> String {
    minisign::sign(Some(&pair.pk), &pair.sk, data, Some(comment), None)
        .unwrap()
        .into_string()
}

/// Registro firmado en una carpeta temporal, como un checkout de la rama.
pub(crate) struct TestRegistry {
    pub dir: tempfile::TempDir,
    pair: minisign::KeyPair,
    pub key: PublicKey,
    /// La clave pública como texto (`.pub`).
    pub public: String,
}

impl TestRegistry {
    pub fn new() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let public = pair.pk.to_box().unwrap().into_string();
        let key = freekraken_updater::parse_public_key(&public).unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("registry")).unwrap();
        Self {
            dir,
            pair,
            key,
            public,
        }
    }

    fn root(&self) -> std::path::PathBuf {
        self.dir.path().join("registry")
    }

    pub fn sign(&self, data: &[u8], comment: &str) -> String {
        sign(&self.pair, data, comment)
    }

    /// Publica un plugin: sus archivos, el manifiesto con `[files]` firmado
    /// y `sha256.sum`. Devuelve la entrada del índice.
    pub fn add_plugin(
        &self,
        name: &str,
        version: &str,
        extra: &str,
        files: &[(&str, &str)],
    ) -> IndexEntry {
        let entry = IndexEntry {
            name: name.into(),
            version: version.into(),
            author: "FittyAr".into(),
            description: format!("Plugin {name}"),
            descriptions: BTreeMap::new(),
            license: Some("MIT".into()),
            homepage: None,
            min_freekraken: None,
            languages: vec!["en".into()],
            tags: vec!["test".into()],
            permissions: Vec::new(),
            requires_trust: false,
        };
        let dir = self.root().join(entry.path());
        let mut hashes = BTreeMap::new();
        for (path, content) in files {
            let full = dir.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(&full, content).unwrap();
            hashes.insert((*path).to_owned(), sha256_hex(content.as_bytes()));
        }
        let mut manifest = format!(
            "name = \"{name}\"\nversion = \"{version}\"\nauthor = \"FittyAr\"\ndescription = \"Plugin {name}\"\n{extra}\n[files]\n"
        );
        for (path, hash) in &hashes {
            let _ = writeln!(manifest, "\"{path}\" = \"{hash}\"");
        }
        std::fs::write(dir.join("manifest.toml"), &manifest).unwrap();
        let comment = format!("file:{}/manifest.toml", entry.path());
        std::fs::write(
            dir.join("manifest.toml.minisig"),
            self.sign(manifest.as_bytes(), &comment),
        )
        .unwrap();
        std::fs::write(dir.join("sha256.sum"), format_sums(&hashes)).unwrap();
        entry
    }

    pub fn publish(&self, file: &str, text: &str, serial: u64, timestamp: i64) {
        std::fs::write(self.root().join(file), text).unwrap();
        let comment = format!("file:{file} serial:{serial} timestamp:{timestamp}");
        std::fs::write(
            self.root().join(format!("{file}.minisig")),
            self.sign(text.as_bytes(), &comment),
        )
        .unwrap();
    }

    pub fn publish_index(&self, entries: &[&IndexEntry], serial: u64) {
        let mut index = Index::default();
        for entry in entries {
            index.plugins.insert(entry.name.clone(), (*entry).clone());
        }
        self.publish(
            INDEX_FILE,
            &toml::to_string(&index).unwrap(),
            serial,
            NOW - 3600,
        );
    }

    pub fn client(&self) -> RegistryClient {
        RegistryClient::new(
            Box::new(DirFetcher::new(self.dir.path())),
            self.key.clone(),
            30,
        )
        .with_now(NOW)
    }
}

const MAIN: &str = "return { commands = { hello = function() end } }";

#[test]
fn fetches_a_signed_index() {
    let registry = TestRegistry::new();
    let entry = registry.add_plugin("demo", "1.0.0", "", &[("main.lua", MAIN)]);
    registry.publish_index(&[&entry], 7);
    let (index, file) = registry.client().fetch_index(0).unwrap();
    assert_eq!(index.plugins["demo"], entry);
    assert_eq!(file.signed.serial, 7);
    // El mismo serial otra vez vale (se volvió a descargar).
    assert!(registry.client().fetch_index(7).is_ok());
}

#[test]
fn rejects_replayed_stale_and_tampered_indexes() {
    let registry = TestRegistry::new();
    registry.publish_index(&[], 5);
    assert!(matches!(
        registry.client().fetch_index(6),
        Err(PluginError::Replayed(_))
    ));

    registry.publish(INDEX_FILE, "[plugins]\n", 8, NOW - 31 * 86_400);
    assert!(matches!(
        registry.client().fetch_index(0),
        Err(PluginError::Stale(_, 31))
    ));
    // Una fecha del futuro tampoco.
    registry.publish(INDEX_FILE, "[plugins]\n", 8, NOW + 3 * 86_400);
    assert!(matches!(
        registry.client().fetch_index(0),
        Err(PluginError::Stale(..))
    ));

    registry.publish_index(&[], 9);
    let path = registry.root().join(INDEX_FILE);
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("\n[plugins.evil]\nversion = \"1.0.0\"\nauthor = \"x\"\ndescription = \"x\"\n");
    std::fs::write(&path, text).unwrap();
    assert!(matches!(
        registry.client().fetch_index(0),
        Err(PluginError::Signature(_))
    ));

    // La firma de otro archivo (la de la lista de bloqueo) no sirve.
    registry.publish(BLOCKLIST_FILE, "[plugins]\n", 10, NOW);
    std::fs::copy(
        registry.root().join("blocklist.toml"),
        registry.root().join(INDEX_FILE),
    )
    .unwrap();
    std::fs::copy(
        registry.root().join("blocklist.toml.minisig"),
        registry.root().join("index.toml.minisig"),
    )
    .unwrap();
    assert!(matches!(
        registry.client().fetch_index(0),
        Err(PluginError::Signature(_))
    ));
}

#[test]
fn rejects_signatures_from_another_key() {
    let registry = TestRegistry::new();
    registry.publish_index(&[], 1);
    let other = TestRegistry::new();
    let client = RegistryClient::new(
        Box::new(DirFetcher::new(registry.dir.path())),
        other.key,
        30,
    )
    .with_now(NOW);
    assert!(matches!(
        client.fetch_index(0),
        Err(PluginError::Signature(_))
    ));
}

#[test]
fn signatures_need_serial_and_date() {
    let registry = TestRegistry::new();
    let sig = registry.sign(b"x", "file:index.toml");
    assert!(verify_signed(&registry.key, INDEX_FILE, b"x", &sig, 0, Some(30), NOW).is_err());
    let sig = registry.sign(b"x", "file:index.toml serial:1");
    assert!(verify_signed(&registry.key, INDEX_FILE, b"x", &sig, 0, Some(30), NOW).is_err());
    // Sin mirar la antigüedad (copia local ya aceptada).
    let sig = registry.sign(b"x", "file:index.toml serial:1 timestamp:1");
    assert!(verify_signed(&registry.key, INDEX_FILE, b"x", &sig, 0, None, NOW).is_ok());
}

#[test]
fn blocklist_matches_names_and_versions() {
    let registry = TestRegistry::new();
    registry.publish(
        BLOCKLIST_FILE,
        "[[blocked]]\nname = \"bad\"\nreason = \"malware\"\n\n[[blocked]]\nname = \"buggy\"\nversions = [\"1.0.0\"]\nreason = \"se cuelga\"\n",
        3,
        NOW,
    );
    let (list, file) = registry.client().fetch_blocklist(0).unwrap();
    assert_eq!(file.signed.serial, 3);
    assert_eq!(list.reason("bad", "9.9.9"), Some("malware"));
    assert_eq!(list.reason("buggy", "1.0.0"), Some("se cuelga"));
    assert_eq!(list.reason("buggy", "1.0.1"), None);
    assert_eq!(list.reason("good", "1.0.0"), None);
    assert!(matches!(
        registry.client().fetch_blocklist(4),
        Err(PluginError::Replayed(_))
    ));
}

#[test]
fn installs_verified_plugins() {
    let registry = TestRegistry::new();
    let entry = registry.add_plugin(
        "demo",
        "1.0.0",
        "languages = [\"en\", \"es\"]",
        &[
            ("main.lua", MAIN),
            ("lang/es.toml", "a = \"b\""),
            ("help/es.md", "# Ayuda"),
        ],
    );
    let plugins = tempfile::tempdir().unwrap();
    let manifest = install_from_registry(
        &registry.client(),
        &entry,
        &Blocklist::default(),
        plugins.path(),
    )
    .unwrap();
    let dir = plugins.path().join("demo");
    assert_eq!(manifest.files.len(), 3);
    assert!(dir.join("lang/es.toml").is_file());
    assert!(dir.join("manifest.toml.minisig").is_file());
    assert!(verify_installed(&dir, &manifest).is_ok());
    // Un cambio después de instalar se detecta.
    std::fs::write(dir.join("main.lua"), "return {}").unwrap();
    assert!(matches!(
        verify_installed(&dir, &manifest),
        Err(PluginError::Hash(_))
    ));
    // Actualizar reemplaza la carpeta entera.
    let entry = registry.add_plugin("demo", "1.1.0", "", &[("main.lua", MAIN)]);
    let manifest = install_from_registry(
        &registry.client(),
        &entry,
        &Blocklist::default(),
        plugins.path(),
    )
    .unwrap();
    assert_eq!(manifest.version, "1.1.0");
    assert!(!dir.join("lang").exists());
    uninstall(plugins.path(), "demo").unwrap();
    assert!(!dir.exists());
}

#[test]
fn refuses_tampered_or_blocked_plugins() {
    let registry = TestRegistry::new();
    let plugins = tempfile::tempdir().unwrap();
    let install = |entry: &IndexEntry, blocklist: &Blocklist| {
        install_from_registry(&registry.client(), entry, blocklist, plugins.path())
    };

    // Un archivo cambiado después de firmar.
    let entry = registry.add_plugin("one", "1.0.0", "", &[("main.lua", MAIN)]);
    std::fs::write(
        registry.root().join(entry.path()).join("main.lua"),
        "return {}",
    )
    .unwrap();
    assert!(matches!(
        install(&entry, &Blocklist::default()),
        Err(PluginError::Hash(_))
    ));

    // `sha256.sum` que no coincide con el manifiesto firmado.
    let entry = registry.add_plugin("two", "1.0.0", "", &[("main.lua", MAIN)]);
    std::fs::write(
        registry.root().join(entry.path()).join("sha256.sum"),
        format!(
            "{}  main.lua\n{}  extra.lua\n",
            sha256_hex(MAIN.as_bytes()),
            sha256_hex(b"")
        ),
    )
    .unwrap();
    assert!(matches!(
        install(&entry, &Blocklist::default()),
        Err(PluginError::Hash(_))
    ));

    // Un manifiesto alterado.
    let entry = registry.add_plugin("three", "1.0.0", "", &[("main.lua", MAIN)]);
    let path = registry.root().join(entry.path()).join("manifest.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("Plugin three", "Plugin 3")).unwrap();
    assert!(matches!(
        install(&entry, &Blocklist::default()),
        Err(PluginError::Signature(_))
    ));

    // La firma del manifiesto de otro plugin.
    let four = registry.add_plugin("four", "1.0.0", "", &[("main.lua", MAIN)]);
    let five = registry.add_plugin("five", "1.0.0", "", &[("main.lua", MAIN)]);
    std::fs::copy(
        registry
            .root()
            .join(four.path())
            .join("manifest.toml.minisig"),
        registry
            .root()
            .join(five.path())
            .join("manifest.toml.minisig"),
    )
    .unwrap();
    assert!(matches!(
        install(&five, &Blocklist::default()),
        Err(PluginError::Signature(_))
    ));

    // Un índice que anuncia otra versión que la del manifiesto.
    let mut six = registry.add_plugin("six", "1.0.0", "", &[("main.lua", MAIN)]);
    six.version = "2.0.0".into();
    assert!(matches!(
        install(&six, &Blocklist::default()),
        Err(PluginError::Registry(_))
    ));

    // Bloqueado.
    let seven = registry.add_plugin("seven", "1.0.0", "", &[("main.lua", MAIN)]);
    let blocklist = Blocklist {
        blocked: vec![BlockEntry {
            name: "seven".into(),
            versions: Vec::new(),
            reason: "malware".into(),
        }],
    };
    assert!(matches!(
        install(&seven, &blocklist),
        Err(PluginError::Blocked(..))
    ));

    // Necesita una versión de la app posterior.
    let eight = registry.add_plugin(
        "eight",
        "1.0.0",
        "min_freekraken = \"99.0.0\"",
        &[("main.lua", MAIN)],
    );
    assert!(matches!(
        install(&eight, &Blocklist::default()),
        Err(PluginError::TooNew(..))
    ));

    // Nada quedó instalado a medias.
    let left: Vec<_> = std::fs::read_dir(plugins.path())
        .unwrap()
        .flatten()
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn sums_are_strict() {
    assert!(crate::install::parse_sums("abc  main.lua").is_err());
    let hash = sha256_hex(b"x");
    assert!(crate::install::parse_sums(&format!("{hash}  ../x")).is_err());
    let sums = crate::install::parse_sums(&format!("{hash}  main.lua\n")).unwrap();
    assert_eq!(sums["main.lua"], hash);
}

#[test]
fn entries_search_and_translate() {
    let mut entry =
        TestRegistry::new().add_plugin("conventional", "1.0.0", "", &[("main.lua", MAIN)]);
    entry
        .descriptions
        .insert("es".into(), "Mensajes convencionales".into());
    assert!(entry.matches("conv"));
    assert!(entry.matches("mensajes"));
    assert!(entry.matches("TEST"));
    assert!(!entry.matches("xyz"));
    assert_eq!(entry.description_for("es-AR"), "Mensajes convencionales");
    assert_eq!(entry.description_for("en"), "Plugin conventional");
}
