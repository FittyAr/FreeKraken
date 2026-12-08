//! Tests de la integración de los plugins con la ventana (GPUI).
//!
//! Los hilos de los plugins no pueden despertar tareas de GPUI en un test:
//! aquí corren en modo síncrono (`Services::synchronous_plugins`), donde cada
//! llamada termina antes de volver y sus avisos llegan desde el hilo de la
//! interfaz.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::{Path, PathBuf};

use freekraken_repo_state::CommitOptions;
use freekraken_settings::Settings;
use freekraken_test_support::TestRepo;
use gpui::{Entity, TestAppContext, VisualTestContext};

use crate::plugins::PluginAction;
use crate::{Services, Workspace};

struct Harness<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
    _dir: tempfile::TempDir,
}

/// Plugin de ejemplo del repo.
fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/conventional-commits")
}

/// Ventana con `conventional-commits` instalado desde su carpeta, con los
/// permisos aceptados y el modo `mode` (`warn`, `block` u `off`).
fn open<'a>(cx: &'a mut TestAppContext, repo: &TestRepo, mode: &str) -> Harness<'a> {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        crate::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::for_tests(dir.path()).unwrap();
    assert!(services.synchronous_plugins);
    services.load_plugins = true;
    services.git_env = repo
        .isolated_env()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    let plugins_dir = services.paths.plugins_dir();
    let manifest = freekraken_plugins::install::install_local(&example(), &plugins_dir).unwrap();
    std::fs::write(
        plugins_dir.join("state.toml"),
        format!(
            "[plugins.{name}]\nenabled = true\ngranted = [\"repo:read\"]\nsource = \"local\"\n\
             [plugins.{name}.settings]\nmode = \"{mode}\"\n",
            name = manifest.name
        ),
    )
    .unwrap();
    let mut settings = Settings::default();
    // Un registro local vacío: nada sale a la red.
    settings.plugins.registry = Some(dir.path().join("sin-registro").display().to_string());
    let (workspace, cx) =
        cx.add_window_view(move |window, cx| Workspace::new(services, settings, window, cx));
    let path = repo.path().to_path_buf();
    workspace.update_in(cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    cx.run_until_parked();
    Harness {
        workspace,
        cx,
        _dir: dir,
    }
}

fn head_summary(repo: &TestRepo) -> String {
    repo.git(&["log", "-1", "--format=%s"])
}

fn commit(h: &mut Harness<'_>, message: &str) {
    let options = CommitOptions {
        message: message.to_owned(),
        ..CommitOptions::default()
    };
    h.workspace.update_in(h.cx, |w, window, cx| {
        w.commit_through_plugins(options, false, window, cx);
    });
    h.cx.run_until_parked();
}

#[gpui::test]
fn plugins_load_and_add_their_entries(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "feat: inicio");
    let h = open(cx, &repo, "warn");
    let entries = h
        .workspace
        .read_with(h.cx, |w, _| w.plugin_palette_entries());
    let actions: Vec<&PluginAction> = entries.iter().map(|(_, _, action)| action).collect();
    assert!(actions.contains(&&PluginAction::OpenManager));
    assert!(actions.iter().any(|a| matches!(
        a,
        PluginAction::Panel { plugin, id } if plugin == "conventional-commits" && id == "compose"
    )));
    assert!(actions.iter().any(|a| matches!(
        a,
        PluginAction::CommitMessage { plugin } if plugin == "conventional-commits"
    )));
}

#[gpui::test]
fn the_message_provider_fills_the_commit_box(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "feat: inicio");
    std::fs::create_dir_all(repo.path().join("docs")).unwrap();
    std::fs::write(repo.path().join("docs/guia.md"), "# Guía\n").unwrap();
    repo.git(&["add", "docs/guia.md"]);
    let h = open(cx, &repo, "warn");
    // El snapshot ve el archivo preparado.
    h.workspace.update_in(h.cx, |w, window, cx| {
        w.request_commit_message("conventional-commits", window, cx);
    });
    h.cx.run_until_parked();
    let message = h
        .workspace
        .read_with(h.cx, |w, cx| w.tabs[0].commit.message(cx));
    assert!(message.starts_with("docs(docs): "), "{message}");
}

#[gpui::test]
fn before_commit_can_veto_a_commit(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "feat: inicio");
    std::fs::write(repo.path().join("a.txt"), "dos\n").unwrap();
    repo.git(&["add", "a.txt"]);
    let mut h = open(cx, &repo, "block");

    commit(&mut h, "cambios varios");
    assert_eq!(head_summary(&repo), "feat: inicio");

    commit(&mut h, "fix: cambios varios");
    assert_eq!(head_summary(&repo), "fix: cambios varios");
}

#[gpui::test]
fn a_failing_plugin_is_disabled_without_waking_from_its_thread(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "feat: inicio");
    let mut h = open(cx, &repo, "warn");
    // Un comando que no existe hace fallar la llamada: el plugin queda
    // desactivado y el aviso llega por el canal de eventos.
    h.workspace.update_in(h.cx, |w, window, cx| {
        w.run_plugin_action(
            PluginAction::Command {
                plugin: "conventional-commits".into(),
                id: "no-existe".into(),
            },
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    let running = h.workspace.read_with(h.cx, |w, _| {
        w.plugins
            .manager
            .as_ref()
            .and_then(|m| m.info("conventional-commits"))
            .map(|info| info.status)
    });
    assert!(
        matches!(
            running,
            Some(freekraken_plugins::manager::PluginStatus::Failed(_))
        ),
        "{running:?}"
    );
    // Y el commit ya no pasa por él.
    std::fs::write(repo.path().join("a.txt"), "dos\n").unwrap();
    repo.git(&["add", "a.txt"]);
    commit(&mut h, "sin formato");
    assert_eq!(head_summary(&repo), "sin formato");
}
