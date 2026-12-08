use std::time::Duration;

use futures::StreamExt as _;
use pretty_assertions::assert_eq;

use super::*;
use crate::call::{Reply, Target};
use crate::install::{install_from_registry, install_local};
use crate::registry::tests::{NOW, TestRegistry};
use crate::registry::{BlockEntry, IndexEntry};

const MAIN: &str = r#"
return {
  commands = {
    hello = function() freekraken.notify(freekraken.t("greeting")) end,
    boom = function() error("roto") end,
  },
  hooks = { fetch = function() end },
  commit_message = function() return "feat: " .. freekraken.settings.scope end,
}"#;

const EXTRA: &str = r#"permissions = ["repo:read"]
hooks = ["fetch"]
languages = ["en", "es"]

[[commands]]
id = "hello"
title = "commands.hello"
contexts = ["palette", "commit"]

[[commands]]
id = "boom"
title = "Boom"

[commit_message]
title = "provider"

[[columns]]
id = "kind"
title = "columns.kind"
width = 70

[settings.scope]
type = "choice"
default = "core"
options = ["core", "ui"]
"#;

struct Fixture {
    registry: TestRegistry,
    entry: IndexEntry,
    plugins: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let registry = TestRegistry::new();
        let entry = registry.add_plugin(
            "demo",
            "1.0.0",
            EXTRA,
            &[
                ("main.lua", MAIN),
                (
                    "lang/en.toml",
                    "greeting = \"Hi\"\n[commands]\nhello = \"Say hi\"\n",
                ),
                (
                    "lang/es.toml",
                    "greeting = \"Hola\"\n[commands]\nhello = \"Saludar\"\n[plugin]\ndescription = \"Plugin de prueba\"\n",
                ),
                ("help/es.md", "# Ayuda"),
            ],
        );
        Self {
            registry,
            entry,
            plugins: tempfile::tempdir().unwrap(),
        }
    }

    fn config(&self) -> RuntimeConfig {
        RuntimeConfig {
            locale: "es".into(),
            public_key: self.registry.public.clone(),
            limits: Limits {
                call_timeout: Duration::from_millis(500),
                ..Limits::default()
            },
            ..RuntimeConfig::new(self.plugins.path().to_path_buf())
        }
    }

    fn install(&self) -> Manifest {
        install_from_registry(
            &self.registry.client(),
            &self.entry,
            &Blocklist::default(),
            self.plugins.path(),
        )
        .unwrap()
    }

    fn manager(&self) -> (PluginManager, UnboundedReceiver<PluginEvent>) {
        let (mut manager, events) = PluginManager::new(self.config());
        manager.scan();
        (manager, events)
    }
}

fn status(manager: &PluginManager) -> PluginStatus {
    manager.info("demo").unwrap().status
}

fn call(manager: &PluginManager, id: &str) -> std::result::Result<Reply, String> {
    let call = Call::Command {
        id: id.into(),
        target: Target::Palette,
    };
    let rx = manager.call("demo", call, CallContext::default()).unwrap();
    futures::executor::block_on(rx).unwrap()
}

/// El detalle del gestor muestra la descripción traducida; sin traducción,
/// la del manifiesto.
#[test]
fn the_description_follows_the_app_language() {
    let fx = Fixture::new();
    let manifest = fx.install();
    let (manager, _events) = fx.manager();
    assert_eq!(
        manager.description("demo").as_deref(),
        Some("Plugin de prueba")
    );
    let (mut english, _events) = PluginManager::new(RuntimeConfig {
        locale: "en".into(),
        ..fx.config()
    });
    english.scan();
    assert_eq!(english.description("demo"), Some(manifest.description));
    assert_eq!(manager.description("nadie"), None);
}

#[test]
fn installed_plugins_need_their_permissions_approved() {
    let fx = Fixture::new();
    fx.install();
    let (mut manager, _events) = fx.manager();
    assert_eq!(
        status(&manager),
        PluginStatus::NeedsApproval(vec!["repo:read".into()])
    );
    assert!(manager.commands(CommandContext::Palette).is_empty());
    manager.approve("demo").unwrap();
    assert_eq!(status(&manager), PluginStatus::Running);
    // Lo aceptado se recuerda.
    let (manager, _events) = fx.manager();
    assert_eq!(status(&manager), PluginStatus::Running);
}

#[test]
fn running_plugins_contribute_and_answer() {
    let fx = Fixture::new();
    let manifest = fx.install();
    let (mut manager, mut events) = PluginManager::new(fx.config());
    manager.installed(&manifest, Source::Registry, manifest.permissions.clone());
    assert_eq!(status(&manager), PluginStatus::Running);

    let palette = manager.commands(CommandContext::Palette);
    assert_eq!(palette.len(), 2);
    assert_eq!(palette[0].title, "Saludar");
    assert_eq!(palette[1].title, "Boom");
    assert_eq!(manager.commands(CommandContext::Commit).len(), 1);
    assert!(manager.commands(CommandContext::File).is_empty());
    assert_eq!(manager.columns()[0].width, 70);
    assert_eq!(manager.commit_message_providers()[0].id, "demo");
    assert_eq!(manager.subscribers(Hook::Fetch), vec!["demo".to_owned()]);
    assert!(manager.subscribers(Hook::Push).is_empty());
    assert_eq!(manager.help("demo").as_deref(), Some("# Ayuda"));

    assert_eq!(call(&manager, "hello"), Ok(Reply::Done));
    let event = futures::executor::block_on(events.next()).unwrap();
    assert!(matches!(event, PluginEvent::Notify { message, .. } if message == "Hola"));

    let rx = manager
        .call(
            "demo",
            Call::CommitMessage {
                data: serde_json::json!({}),
            },
            CallContext::default(),
        )
        .unwrap();
    assert_eq!(
        futures::executor::block_on(rx).unwrap(),
        Ok(Reply::Message(Some("feat: core".into())))
    );
    let replies = manager.broadcast(Hook::Fetch, &serde_json::json!({}), &CallContext::default());
    assert_eq!(replies.len(), 1);
}

#[test]
fn settings_are_validated_and_applied() {
    let fx = Fixture::new();
    let manifest = fx.install();
    let (mut manager, _events) = PluginManager::new(fx.config());
    manager.installed(&manifest, Source::Registry, manifest.permissions.clone());
    assert!(
        manager
            .set_setting("demo", "scope", toml::Value::String("otro".into()))
            .is_err()
    );
    assert!(
        manager
            .set_setting("demo", "nope", toml::Value::Boolean(true))
            .is_err()
    );
    manager
        .set_setting("demo", "scope", toml::Value::String("ui".into()))
        .unwrap();
    assert_eq!(
        manager.settings("demo")["scope"],
        toml::Value::String("ui".into())
    );
    let rx = manager
        .call(
            "demo",
            Call::CommitMessage {
                data: serde_json::json!({}),
            },
            CallContext::default(),
        )
        .unwrap();
    assert_eq!(
        futures::executor::block_on(rx).unwrap(),
        Ok(Reply::Message(Some("feat: ui".into())))
    );
}

#[test]
fn failing_plugins_stay_disabled_until_reenabled() {
    let fx = Fixture::new();
    let manifest = fx.install();
    let (mut manager, mut events) = PluginManager::new(fx.config());
    manager.installed(&manifest, Source::Registry, manifest.permissions.clone());
    assert!(call(&manager, "boom").unwrap_err().contains("roto"));
    let event = futures::executor::block_on(events.next()).unwrap();
    manager.handle_event(&event);
    assert!(matches!(status(&manager), PluginStatus::Failed(reason) if reason.contains("roto")));
    assert!(manager.commands(CommandContext::Palette).is_empty());

    let (mut manager, _events) = fx.manager();
    assert!(matches!(status(&manager), PluginStatus::Failed(_)));
    manager.set_enabled("demo", true).unwrap();
    assert_eq!(status(&manager), PluginStatus::Running);
    manager.set_enabled("demo", false).unwrap();
    assert_eq!(status(&manager), PluginStatus::Disabled);
}

#[test]
fn modified_files_are_not_loaded() {
    let fx = Fixture::new();
    let manifest = fx.install();
    {
        let (mut manager, _events) = PluginManager::new(fx.config());
        manager.installed(&manifest, Source::Registry, manifest.permissions.clone());
    }
    std::fs::write(fx.plugins.path().join("demo/main.lua"), "return {}").unwrap();
    let (manager, _events) = fx.manager();
    assert!(
        matches!(status(&manager), PluginStatus::Invalid(reason) if reason.contains("main.lua"))
    );
    // Ni un manifiesto cambiado.
    std::fs::write(fx.plugins.path().join("demo/main.lua"), MAIN).unwrap();
    let path = fx.plugins.path().join("demo/manifest.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("repo:read", "repo:write")).unwrap();
    let (manager, _events) = fx.manager();
    assert!(matches!(status(&manager), PluginStatus::Invalid(_)));
}

#[test]
fn blocklist_disables_plugins_at_startup_and_live() {
    let fx = Fixture::new();
    let manifest = fx.install();
    let (mut manager, _events) = PluginManager::new(fx.config());
    manager.installed(&manifest, Source::Registry, manifest.permissions.clone());
    assert_eq!(status(&manager), PluginStatus::Running);

    fx.registry.publish(
        "blocklist.toml",
        "[[blocked]]\nname = \"demo\"\nversions = [\"1.0.0\"]\nreason = \"malware\"\n",
        2,
        NOW,
    );
    let (list, file) = fx
        .registry
        .client()
        .fetch_blocklist(manager.serials().1)
        .unwrap();
    assert_eq!(
        manager.apply_blocklist(list, Some(&file)),
        vec!["demo".to_owned()]
    );
    assert_eq!(status(&manager), PluginStatus::Blocked("malware".into()));
    assert!(manager.commands(CommandContext::Palette).is_empty());
    assert_eq!(manager.serials().1, 2);

    // Al arrancar se aplica la copia guardada, sin conexión.
    let (manager, _events) = fx.manager();
    assert_eq!(status(&manager), PluginStatus::Blocked("malware".into()));
    // Una copia guardada alterada no vale.
    let cached = fx.plugins.path().join(".registry/blocklist.toml");
    std::fs::write(&cached, "[[blocked]]\nname = \"otro\"\nreason = \"x\"\n").unwrap();
    let (mut manager, _events) = fx.manager();
    assert_eq!(status(&manager), PluginStatus::Running);
    // Quitarlo de la lista lo vuelve a arrancar.
    let empty = Blocklist {
        blocked: vec![BlockEntry {
            name: "otro".into(),
            versions: Vec::new(),
            reason: "x".into(),
        }],
    };
    assert!(manager.apply_blocklist(empty, None).is_empty());
    assert_eq!(status(&manager), PluginStatus::Running);
}

#[test]
fn local_plugins_skip_the_signature() {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(
        source.path().join("manifest.toml"),
        "name = \"local\"\nversion = \"0.1.0\"\nauthor = \"me\"\ndescription = \"x\"\n[[commands]]\nid = \"go\"\ntitle = \"Go\"\n",
    )
    .unwrap();
    std::fs::write(
        source.path().join("main.lua"),
        "return { commands = { go = function() end } }",
    )
    .unwrap();
    let plugins = tempfile::tempdir().unwrap();
    let manifest = install_local(source.path(), plugins.path()).unwrap();
    let (mut manager, _events) =
        PluginManager::new(RuntimeConfig::new(plugins.path().to_path_buf()));
    manager.installed(&manifest, Source::Local, Vec::new());
    assert_eq!(manager.info("local").unwrap().status, PluginStatus::Running);
    // El mismo plugin marcado como del registro no carga sin firma.
    manager.installed(&manifest, Source::Registry, Vec::new());
    assert!(matches!(
        manager.info("local").unwrap().status,
        PluginStatus::Invalid(_)
    ));
    manager.uninstall("local").unwrap();
    assert!(manager.plugins().is_empty());
    assert!(!plugins.path().join("local").exists());
}

#[test]
fn global_switch_and_new_permissions() {
    let fx = Fixture::new();
    let manifest = fx.install();
    let (mut manager, _events) = PluginManager::new(fx.config());
    manager.installed(&manifest, Source::Registry, Vec::new());
    assert_eq!(
        manager.new_permissions(&manifest),
        vec!["repo:read".to_owned()]
    );
    manager.approve("demo").unwrap();
    assert!(manager.new_permissions(&manifest).is_empty());
    manager.reconfigure(false, false, Limits::default(), "es");
    assert_eq!(status(&manager), PluginStatus::Disabled);
    manager.reconfigure(true, true, Limits::default(), "es");
    assert_eq!(status(&manager), PluginStatus::Running);
}

#[test]
fn rescans_are_read_elsewhere_and_applied_with_the_current_state() {
    fn send<T: Send + 'static>(_: &T) {}
    let fx = Fixture::new();
    let manifest = fx.install();
    let (mut manager, _events) = PluginManager::new(fx.config());
    manager.installed(&manifest, Source::Registry, Vec::new());
    manager.approve("demo").unwrap();
    assert_eq!(status(&manager), PluginStatus::Running);
    // Sin cambios no hay nada que recargar.
    let config = manager.config().clone();
    assert!(
        manager
            .rescan(
                config.enabled,
                config.safe_mode,
                config.limits,
                &config.locale
            )
            .is_none()
    );

    // Se lee en otro hilo; entretanto el usuario desactiva el plugin, y
    // al aplicar manda lo de ahora.
    let rescan = manager
        .rescan(true, true, Limits::default(), "es")
        .expect("cambia el modo seguro");
    send(&rescan);
    let scanned = std::thread::spawn(move || rescan.run()).join().unwrap();
    manager.set_enabled("demo", false).unwrap();
    assert!(manager.apply_rescan(scanned));
    assert!(manager.config().safe_mode);
    assert_eq!(status(&manager), PluginStatus::Disabled);

    // Una desinstalación entretanto deja la lectura sin valor.
    let rescan = manager
        .rescan(true, false, Limits::default(), "es")
        .unwrap();
    let scanned = rescan.run();
    manager.uninstall("demo").unwrap();
    assert!(!manager.apply_rescan(scanned));
    assert!(manager.config().safe_mode, "no se aplicó nada");
    assert!(manager.plugins().is_empty());
}
