//! Tests de UI de la ventana principal en una ventana sin pantalla.

#![allow(clippy::unwrap_used)]

extern crate gpui_kit as gpui;

use freekraken_settings::{Settings, ThemeChoice};
use freekraken_workspace::actions::{
    ToggleActivityLog, ToggleLeftPanel, ToggleRightPanel, ToggleTheme, ZoomIn, ZoomOut, ZoomReset,
};
use freekraken_workspace::{Services, Workspace};
use gpui::{Entity, TestAppContext, VisualTestContext, Window};

struct Harness<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
    services: Services,
    _dir: tempfile::TempDir,
}

fn open(cx: &mut TestAppContext) -> Harness<'_> {
    open_with_env(cx, Vec::new())
}

/// Como [`open`], con variables extra para `git` (identidad aislada).
fn open_with_env(cx: &mut TestAppContext, git_env: Vec<(String, String)>) -> Harness<'_> {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::for_tests(dir.path()).unwrap();
    services.git_env = git_env;
    let for_view = services.clone();
    let (workspace, cx) = cx.add_window_view(move |window, cx| {
        Workspace::new(for_view, Settings::default(), window, cx)
    });
    cx.run_until_parked();
    Harness {
        workspace,
        cx,
        services,
        _dir: dir,
    }
}

fn saved_settings(services: &Services) -> Settings {
    freekraken_settings::load(&services.paths.settings_file()).unwrap()
}

#[gpui::test]
fn panels_toggle_with_actions(cx: &mut TestAppContext) {
    let h = open(cx);
    let ws = h.workspace.clone();
    assert!(ws.read_with(h.cx, |w, _| w.is_left_open() && w.is_right_open()));

    h.cx.dispatch_action(ToggleLeftPanel);
    h.cx.dispatch_action(ToggleRightPanel);
    assert!(ws.read_with(h.cx, |w, _| !w.is_left_open() && !w.is_right_open()));

    h.cx.dispatch_action(ToggleActivityLog);
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| w.is_activity_open()));
}

#[gpui::test]
fn keyboard_shortcut_toggles_left_panel(cx: &mut TestAppContext) {
    let h = open(cx);
    let shortcut = if cfg!(target_os = "macos") {
        "cmd-j"
    } else {
        "ctrl-j"
    };
    h.cx.simulate_keystrokes(shortcut);
    assert!(!h.workspace.read_with(h.cx, |w, _| w.is_left_open()));
}

#[gpui::test]
fn zoom_is_clamped_and_persisted(cx: &mut TestAppContext) {
    let h = open(cx);
    for _ in 0..3 {
        h.cx.dispatch_action(ZoomIn);
    }
    h.cx.run_until_parked();
    let zoom = h
        .workspace
        .read_with(h.cx, |w, _| w.settings().appearance.zoom);
    assert!((zoom - 1.3).abs() < 1e-6, "zoom = {zoom}");
    assert!((saved_settings(&h.services).appearance.zoom - 1.3).abs() < 1e-6);

    for _ in 0..20 {
        h.cx.dispatch_action(ZoomOut);
    }
    let zoom = h
        .workspace
        .read_with(h.cx, |w, _| w.settings().appearance.zoom);
    assert!((zoom - 0.8).abs() < 1e-6, "zoom = {zoom}");

    h.cx.dispatch_action(ZoomReset);
    let zoom = h
        .workspace
        .read_with(h.cx, |w, _| w.settings().appearance.zoom);
    assert!((zoom - 1.0).abs() < 1e-6);
}

#[gpui::test]
fn the_light_theme_is_the_soft_one(cx: &mut TestAppContext) {
    let h = open(cx);
    h.cx.update(|window, cx| {
        freekraken_ui::apply_theme(ThemeChoice::Light, Some(window), cx);
    });
    h.cx.update(|_, cx| {
        let theme = gpui::component::Theme::global(cx);
        assert!(!theme.is_dark());
        assert_eq!(theme.theme_name().as_ref(), freekraken_ui::LIGHT_THEME);
    });
}

#[gpui::test]
fn theme_toggle_is_persisted(cx: &mut TestAppContext) {
    let h = open(cx);
    h.cx.dispatch_action(ToggleTheme);
    h.cx.run_until_parked();
    let saved = saved_settings(&h.services);
    let current = h
        .workspace
        .read_with(h.cx, |w, _| w.settings().appearance.theme);
    assert_eq!(saved.appearance.theme, current);
    assert_ne!(current, ThemeChoice::System);
}

// ── Repos y pestañas ─────────────────────────────────────────────────────

use freekraken_repo_state::{CompareState, DetailState, GraphItem, NodeId};
use freekraken_test_support::TestRepo;
use freekraken_workspace::actions::{CloseTab, NextTab};

fn sample_repo(name: &str) -> TestRepo {
    let repo = TestRepo::new();
    repo.commit("README.md", &format!("# {name}\n"), "Primer commit");
    repo.branch("feature/x");
    repo.checkout("feature/x");
    repo.commit("x.txt", "x\n", "Agrega x");
    repo.checkout("main");
    repo.commit("README.md", &format!("# {name}\n\nmás\n"), "Amplía README");
    repo
}

/// Un repo abierto por caminos equivalentes (subcarpeta, `..`, enlace
/// simbólico) es una sola pestaña, con la ruta real.
#[gpui::test]
fn equivalent_paths_open_one_tab(cx: &mut TestAppContext) {
    let h = open(cx);
    let ws = h.workspace.clone();
    let repo = sample_repo("rutas");
    let sub = repo.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let mut paths = vec![
        repo.path().to_path_buf(),
        sub.clone(),
        sub.join(".."),
        sub.join("..").join("sub"),
    ];
    #[cfg(unix)]
    let links = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        let link = links.path().join("enlace");
        std::os::unix::fs::symlink(repo.path(), &link).unwrap();
        paths.push(link);
    }
    for path in paths {
        ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
        h.cx.run_until_parked();
    }
    ws.read_with(h.cx, |w, cx| {
        assert_eq!(w.tab_count(), 1);
        assert_eq!(w.open_repo_paths(cx), vec![canonical(&repo)]);
    });
}

fn canonical(repo: &TestRepo) -> std::path::PathBuf {
    dunce::canonicalize(repo.path()).unwrap()
}

/// Atajo con la tecla principal del sistema (⌘ en macOS, Ctrl en el resto).
fn primary(keys: &str) -> String {
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    format!("{modifier}-{keys}")
}

#[gpui::test]
fn opening_a_repo_adds_a_tab_with_its_graph(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("uno");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    let paths = ws.read_with(h.cx, Workspace::open_repo_paths);
    assert_eq!(paths, vec![canonical(&repo)]);
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), Some(0));

    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    let summaries: Vec<String> = active.read_with(h.cx, |r, _| {
        r.snapshot()
            .unwrap()
            .items
            .iter()
            .filter_map(|i| match i {
                GraphItem::Commit(c) => Some(c.summary.clone()),
                _ => None,
            })
            .collect()
    });
    assert_eq!(
        summaries,
        vec!["Amplía README", "Agrega x", "Primer commit"]
    );

    // Abrir otra vez el mismo repo no duplica la pestaña.
    let again = repo.path().join(".");
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![again], window, cx));
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, Workspace::open_repo_paths).len(), 1);
}

#[gpui::test]
fn selecting_a_commit_loads_its_detail(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("dos");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    let head: freekraken_git::Oid = repo.head().parse().unwrap();
    active.update(h.cx, |r, cx| r.select(NodeId::Commit(head), cx));
    h.cx.run_until_parked();

    let files = active.read_with(h.cx, |r, _| match r.detail() {
        DetailState::Ready(detail) => detail
            .files
            .iter()
            .map(|f| f.path.display().to_string())
            .collect::<Vec<_>>(),
        other => panic!("detalle no cargado: {other:?}"),
    });
    assert_eq!(files, vec!["README.md"]);

    // Flecha abajo con el grafo enfocado mueve la selección.
    h.cx.simulate_keystrokes("down");
    h.cx.run_until_parked();
    let selected = active.read_with(h.cx, |r, _| r.selected());
    assert_ne!(selected, Some(NodeId::Commit(head)));
}

#[gpui::test]
fn commit_files_open_a_diff_that_esc_closes(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("dos");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    let head: freekraken_git::Oid = repo.head().parse().unwrap();
    active.update(h.cx, |r, cx| r.select(NodeId::Commit(head), cx));
    h.cx.run_until_parked();

    ws.update_in(h.cx, |w, window, cx| {
        w.open_file_diff("README.md".into(), window, cx);
    });
    h.cx.run_until_parked();
    let diff = ws.read_with(h.cx, |w, _| w.active_diff()).unwrap();
    diff.read_with(h.cx, |d, _| {
        assert!(d.is_open());
        let file = d.file_diff().expect("diff cargado");
        assert_eq!(file.path, std::path::Path::new("README.md"));
        assert_eq!((file.additions(), file.deletions()), (2, 0));
    });

    // Cambiar la disposición se guarda en las preferencias.
    diff.update(h.cx, |d, cx| {
        d.change_settings(|s| s.layout = freekraken_settings::DiffLayout::Split, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(
        saved_settings(&h.services).diff.layout,
        freekraken_settings::DiffLayout::Split
    );

    // Esc vuelve al grafo.
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(diff.read_with(h.cx, |d, _| !d.is_open()));

    // Seleccionar otro commit cierra el diff abierto.
    ws.update_in(h.cx, |w, window, cx| {
        w.open_file_diff("README.md".into(), window, cx);
    });
    h.cx.run_until_parked();
    active.update(h.cx, |r, cx| r.select_relative(1, cx));
    h.cx.run_until_parked();
    assert!(diff.read_with(h.cx, |d, _| !d.is_open()));
}

#[gpui::test]
fn two_commits_can_be_compared(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("comparar");
    let base: freekraken_git::Oid = repo.head().parse().unwrap();
    repo.commit("nuevo.txt", "a\n", "Añade nuevo");
    repo.commit("README.md", "# comparar\nmás\n", "Cambia README");
    let head: freekraken_git::Oid = repo.head().parse().unwrap();
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    // Se selecciona el más antiguo y se compara con el más nuevo: el orden
    // se decide por la posición en el grafo.
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.update(h.cx, |r, cx| {
        r.select(NodeId::Commit(base), cx);
        r.compare_with(head, cx);
    });
    h.cx.run_until_parked();
    active.read_with(h.cx, |r, _| {
        let CompareState::Ready(c) = r.comparison() else {
            panic!("comparación sin cargar");
        };
        assert_eq!((c.base, c.target), (base, head));
        let paths: Vec<_> = c
            .files
            .iter()
            .map(|f| f.path.display().to_string())
            .collect();
        assert_eq!(paths, ["README.md", "nuevo.txt"]);
    });

    ws.update_in(h.cx, |w, window, cx| {
        w.open_file_diff("README.md".into(), window, cx);
    });
    h.cx.run_until_parked();
    let diff = ws.read_with(h.cx, |w, _| w.active_diff()).unwrap();
    diff.read_with(h.cx, |d, _| {
        let target = d.target().unwrap();
        assert_eq!((target.base, target.commit), (Some(base), head));
        assert!(d.file_diff().is_some());
    });

    // Cerrar la comparación cierra también su diff.
    active.update(h.cx, freekraken_repo_state::Repository::clear_compare);
    h.cx.run_until_parked();
    assert!(diff.read_with(h.cx, |d, _| !d.is_open()));
}

#[gpui::test]
fn a_commit_can_be_compared_with_the_working_tree(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let repo = sample_repo("disco");
    let base: freekraken_git::Oid = repo.head().parse().unwrap();
    repo.commit("nuevo.txt", "a\n", "Añade nuevo");
    repo.write("README.md", "# disco\ncambiado en disco\n");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    // «Comparar con el árbol de trabajo» del menú del commit.
    ws.update(h.cx, |w, cx| w.compare_with_workdir(base, cx));
    h.cx.run_until_parked();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    let paths = |h: &mut Harness<'_>| {
        active.read_with(h.cx, |r, _| {
            let CompareState::Ready(c) = r.comparison() else {
                panic!("comparación sin cargar");
            };
            assert!(c.to_workdir());
            c.files
                .iter()
                .map(|f| f.path.display().to_string())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(paths(&mut h), ["README.md", "nuevo.txt"]);

    ws.update_in(h.cx, |w, window, cx| {
        w.open_file_diff("README.md".into(), window, cx);
    });
    h.cx.run_until_parked();
    let diff = ws.read_with(h.cx, |w, _| w.active_diff()).unwrap();
    let added = |h: &mut Harness<'_>| {
        diff.read_with(h.cx, |d, _| {
            let target = d.target().unwrap();
            assert!(target.is_workdir());
            assert_eq!(target.base, Some(base));
            d.file_diff().unwrap().additions()
        })
    };
    assert_eq!(added(&mut h), 1);

    // Un cambio en disco actualiza la lista y el diff abierto.
    repo.write("README.md", "# disco\ncambiado en disco\notra línea\n");
    active.update(h.cx, freekraken_repo_state::Repository::refresh_status);
    h.cx.run_until_parked();
    assert_eq!(added(&mut h), 2);
}

#[gpui::test]
fn history_and_blame_stack_over_the_graph(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("historia");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    let head: freekraken_git::Oid = repo.head().parse().unwrap();

    ws.update_in(h.cx, |w, window, cx| {
        w.open_file_history(head, "README.md".into(), window, cx);
    });
    h.cx.run_until_parked();
    let history = ws.read_with(h.cx, |w, _| w.active_history()).unwrap();
    let count = history.read_with(h.cx, |v, _| v.revisions().map(<[_]>::len));
    assert_eq!(count, Some(2));

    ws.update_in(h.cx, |w, window, cx| {
        w.open_blame(head, "README.md".into(), window, cx);
    });
    h.cx.run_until_parked();
    let blame = ws.read_with(h.cx, |w, _| w.active_blame()).unwrap();
    assert_eq!(
        blame.read_with(h.cx, |v, _| v.blame().map(|b| b.lines.len())),
        Some(3)
    );

    // El color por autor y la anotación por línea se guardan (HIST-02).
    blame.update(h.cx, |v, cx| v.choose_color_by_author(true, cx));
    h.cx.run_until_parked();
    blame.update(h.cx, |v, cx| v.choose_every_line(true, cx));
    h.cx.run_until_parked();
    let saved = saved_settings(&h.services).blame;
    assert!(saved.color_by_author && saved.every_line, "{saved:?}");

    // Esc cierra el blame y deja el historial; otro Esc vuelve al grafo.
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(blame.read_with(h.cx, |v, _| !v.is_open()));
    assert!(history.read_with(h.cx, |v, _| v.is_open()));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(history.read_with(h.cx, |v, _| !v.is_open()));
}

#[gpui::test]
fn graph_search_filters_and_columns(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("grafo");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    let graph = ws.read_with(h.cx, |w, _| w.active_graph()).unwrap();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();

    // Buscar selecciona la primera coincidencia.
    graph.update_in(h.cx, |g, window, cx| g.set_query("agrega", window, cx));
    h.cx.run_until_parked();
    assert_eq!(graph.read_with(h.cx, |g, _| g.matches().len()), 1);
    let selected = active.read_with(h.cx, |r, _| r.selected());
    let x_commit = repo.git(&["rev-parse", "feature/x"]);
    assert_eq!(
        selected,
        Some(NodeId::Commit(x_commit.trim().parse().unwrap()))
    );

    // Esc con el foco en la lista también limpia la búsqueda.
    graph.update_in(h.cx, |g, window, cx| {
        window.focus(&gpui::Focusable::focus_handle(g, cx), cx);
    });
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(graph.read_with(h.cx, |g, _| g.matches().is_empty()));

    // Ocultar la rama la saca del grafo.
    active.update(h.cx, |r, cx| {
        r.update_filter(
            |f| f.toggle_hidden(freekraken_repo_state::RefKey::Local("feature/x".into())),
            cx,
        );
    });
    h.cx.run_until_parked();
    let rows = active.read_with(h.cx, |r, _| r.snapshot().unwrap().items.len());
    assert_eq!(rows, 2);

    // Ocultar una columna se guarda en las preferencias.
    graph.update(h.cx, |g, cx| g.change_settings(|s| s.show_sha = false, cx));
    h.cx.run_until_parked();
    assert!(!saved_settings(&h.services).graph.show_sha);
}

#[gpui::test]
fn home_page_manages_known_repos(cx: &mut TestAppContext) {
    let h = open(cx);
    let ws = h.workspace.clone();
    assert!(ws.read_with(h.cx, |w, _| w.is_home_open()));

    let repo = sample_repo("gestor");
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| !w.is_home_open()));

    // «+» vuelve a la página de inicio sin cerrar la pestaña.
    ws.update_in(h.cx, Workspace::show_home);
    h.cx.run_until_parked();
    let id = ws.read_with(h.cx, |w, _| {
        assert!(w.is_home_open());
        assert_eq!(w.tab_count(), 1);
        w.known_repos()[0].id
    });

    // Alias, favorito y grupo se guardan y el alias llega a la pestaña.
    let db = h.services.db.clone();
    freekraken_db::repositories::set_alias(&db, id, Some("Mi gestor")).unwrap();
    freekraken_db::repositories::add_to_group(&db, id, "Trabajo").unwrap();
    freekraken_db::repositories::add_to_group(&db, id, "Cliente").unwrap();
    ws.update(h.cx, Workspace::reload_known_repos);
    h.cx.run_until_parked();
    ws.read_with(h.cx, |w, cx| {
        let known = &w.known_repos()[0];
        assert_eq!(known.display_name(), "Mi gestor");
        // Un repo puede estar en varios espacios de trabajo a la vez.
        assert_eq!(known.groups, ["Cliente", "Trabajo"]);
        assert_eq!(w.tab_titles(cx), ["Mi gestor"]);
    });

    // Activar la pestaña cierra la página de inicio.
    ws.update_in(h.cx, |w, window, cx| w.activate_tab_at(0, window, cx));
    assert!(ws.read_with(h.cx, |w, _| !w.is_home_open()));
}

/// Dos repos con la misma carpeta final se distinguen por la carpeta que
/// los contiene.
#[gpui::test]
fn tabs_with_the_same_name_show_their_parent_folder(cx: &mut TestAppContext) {
    let h = open(cx);
    let origin = sample_repo("demo");
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<_> = ["uno", "dos"]
        .iter()
        .map(|parent| {
            let target = dir.path().join(parent).join("demo");
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            let status = std::process::Command::new("git")
                .args(["clone", "-q"])
                .arg(origin.path())
                .arg(&target)
                .status()
                .unwrap();
            assert!(status.success());
            target
        })
        .collect();
    let ws = h.workspace.clone();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(paths, window, cx));
    h.cx.run_until_parked();
    assert_eq!(
        ws.read_with(h.cx, Workspace::tab_titles),
        ["demo · uno", "demo · dos"]
    );
}

#[gpui::test]
fn tabs_reorder_and_close_from_the_menu(cx: &mut TestAppContext) {
    let h = open(cx);
    let repos = [sample_repo("uno"), sample_repo("dos"), sample_repo("tres")];
    let ws = h.workspace.clone();
    let paths = repos.iter().map(|r| r.path().to_path_buf()).collect();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(paths, window, cx));
    h.cx.run_until_parked();
    let titles = |h: &mut Harness<'_>| ws.read_with(h.cx, Workspace::tab_titles);
    let mut h = h;
    let names = titles(&mut h);
    assert_eq!(names.len(), 3);
    // La activa (la última abierta) sigue activa después de moverla.
    ws.update_in(h.cx, |w, window, cx| w.move_tab(2, 0, window, cx));
    assert_eq!(
        titles(&mut h),
        [names[2].clone(), names[0].clone(), names[1].clone()]
    );
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), Some(0));

    ws.update_in(h.cx, |w, window, cx| w.close_tabs_to_right(1, window, cx));
    assert_eq!(titles(&mut h), [names[2].clone(), names[0].clone()]);
    ws.update_in(h.cx, |w, window, cx| w.close_other_tabs(1, window, cx));
    assert_eq!(titles(&mut h), [names[0].clone()]);
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), Some(0));
}

#[gpui::test]
fn command_palette_runs_actions_and_jumps_to_branches(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("paleta");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    // Ctrl+Shift+P abre la paleta; la búsqueda difusa ordena los resultados.
    h.cx.simulate_keystrokes(&primary("shift-p"));
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| w.is_palette_open()));
    let toggle_left = freekraken_i18n::t("palette.toggle_left");
    let all = ws.read_with(h.cx, |w, _| w.palette_labels());
    assert!(all.contains(&toggle_left));
    // Solo se ofrece lo que aplica: no hay nada a medias que continuar.
    assert!(all.contains(&freekraken_i18n::t("palette.new_branch")));
    assert!(!all.contains(&freekraken_i18n::t("palette.continue")));
    assert!(!all.contains(&freekraken_i18n::t("palette.abort")));
    ws.update_in(h.cx, |w, window, cx| {
        w.set_palette_query(&toggle_left, window, cx);
    });
    h.cx.run_until_parked();
    let labels = ws.read_with(h.cx, |w, _| w.palette_labels());
    assert_eq!(labels[0], toggle_left);

    // Confirmar ejecuta la acción y cierra la paleta.
    let before = ws.read_with(h.cx, |w, _| w.is_left_open());
    ws.update_in(h.cx, |w, window, cx| w.confirm_palette(0, window, cx));
    h.cx.run_until_parked();
    ws.read_with(h.cx, |w, _| {
        assert!(!w.is_palette_open());
        assert_eq!(w.is_left_open(), !before);
    });

    // Ctrl+P solo ofrece destinos: elegir una rama selecciona su commit.
    h.cx.simulate_keystrokes(&primary("p"));
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.set_palette_query("feature/x", window, cx);
    });
    h.cx.run_until_parked();
    let labels = ws.read_with(h.cx, |w, _| w.palette_labels());
    assert_eq!(labels[0], "feature/x");
    assert!(!labels.contains(&toggle_left));
    ws.update_in(h.cx, |w, window, cx| w.confirm_palette(0, window, cx));
    h.cx.run_until_parked();
    let tip: freekraken_git::Oid = repo
        .git(&["rev-parse", "feature/x"])
        .trim()
        .parse()
        .unwrap();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    assert_eq!(
        active.read_with(h.cx, |r, _| r.selected()),
        Some(NodeId::Commit(tip))
    );

    // F1 también abre la paleta, que trae comandos con parámetro:
    // «Checkout <rama>» por cada rama local que no es la actual.
    h.cx.simulate_keystrokes("f1");
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| w.is_palette_open()));
    let checkout = freekraken_i18n::t_with("palette.checkout_branch", &[("branch", "feature/x")]);
    ws.update_in(h.cx, |w, window, cx| {
        w.set_palette_query(&checkout, window, cx);
    });
    h.cx.run_until_parked();
    let labels = ws.read_with(h.cx, |w, _| w.palette_labels());
    assert_eq!(labels[0], checkout);
    ws.update_in(h.cx, |w, window, cx| w.confirm_palette(0, window, cx));
    h.cx.run_until_parked();
    assert_eq!(repo.git(&["branch", "--show-current"]), "feature/x");

    // Esc cierra sin ejecutar nada.
    h.cx.simulate_keystrokes(&primary("shift-p"));
    h.cx.run_until_parked();
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| !w.is_palette_open()));

    // Tras cerrarla, los atajos siguen llegando: F1 la vuelve a abrir.
    h.cx.simulate_keystrokes("f1");
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| w.is_palette_open()));
}

/// Ctrl+Mayús+H busca un archivo y abre su historial (HIST-03).
#[gpui::test]
fn file_finder_opens_the_history(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("archivos");
    repo.commit("src/modulo/lib.rs", "1\n", "Código");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    h.cx.simulate_keystrokes(&primary("shift-h"));
    h.cx.run_until_parked();
    let all = ws.read_with(h.cx, |w, _| w.palette_labels());
    assert_eq!(all.len(), 2, "{all:?}");
    ws.update_in(h.cx, |w, window, cx| {
        w.set_palette_query("modlib", window, cx);
    });
    h.cx.run_until_parked();
    let labels = ws.read_with(h.cx, |w, _| w.palette_labels());
    assert_eq!(labels.first().map(String::as_str), Some("lib.rs"));
    ws.update_in(h.cx, |w, window, cx| w.confirm_palette(0, window, cx));
    h.cx.run_until_parked();
    let history = ws.read_with(h.cx, |w, _| w.active_history()).unwrap();
    assert_eq!(
        history.read_with(h.cx, |v, _| v.path().map(std::path::Path::to_path_buf)),
        Some(std::path::PathBuf::from("src/modulo/lib.rs"))
    );
}

#[gpui::test]
fn tabs_close_cycle_and_restore(cx: &mut TestAppContext) {
    let h = open(cx);
    let a = sample_repo("a");
    let b = sample_repo("b");
    let ws = h.workspace.clone();
    let paths = vec![a.path().to_path_buf(), b.path().to_path_buf()];
    ws.update_in(h.cx, |w, window, cx| w.open_paths(paths, window, cx));
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), Some(1));

    h.cx.dispatch_action(NextTab);
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), Some(0));

    // La sesión guardada se restaura en otra ventana con la misma base.
    h.cx.run_until_parked();
    let services = h.services.clone();
    let (restored, cx2) = h.cx.add_window_view(move |window, cx| {
        let mut w = Workspace::new(services, Settings::default(), window, cx);
        w.restore_session(window, cx);
        w
    });
    cx2.run_until_parked();
    assert_eq!(
        restored.read_with(cx2, Workspace::open_repo_paths),
        vec![canonical(&a), canonical(&b)]
    );
    assert_eq!(restored.read_with(cx2, |w, _| w.active_index()), Some(0));

    h.cx.dispatch_action(CloseTab);
    h.cx.run_until_parked();
    assert_eq!(
        ws.read_with(h.cx, Workspace::open_repo_paths),
        vec![canonical(&b)]
    );
    h.cx.dispatch_action(CloseTab);
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), None);
}

#[gpui::test]
fn opening_a_plain_folder_reports_an_error(cx: &mut TestAppContext) {
    let h = open(cx);
    let dir = tempfile::tempdir().unwrap();
    let ws = h.workspace.clone();
    let path = dir.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, Workspace::open_repo_paths).is_empty());
}

fn git_env(repo: &TestRepo) -> Vec<(String, String)> {
    repo.isolated_env()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect()
}

fn staged_paths(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    let repo = ws.read_with(cx, |w, _| w.active_repo()).unwrap();
    repo.read_with(cx, |r, _| {
        r.snapshot()
            .unwrap()
            .working
            .staged
            .iter()
            .map(|f| f.path.display().to_string())
            .collect()
    })
}

#[gpui::test]
fn wip_changes_are_staged_committed_and_undone(cx: &mut TestAppContext) {
    use freekraken_diff_view::WipAction;
    use freekraken_git::WipSide;

    let repo = sample_repo("wip");
    let first = repo.head();
    repo.write("README.md", "# wip\n\nmás\ncambio\n");
    repo.write("nuevo.txt", "hola\n");
    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.update(h.cx, |r, cx| r.select(NodeId::Wip, cx));
    ws.update_in(h.cx, |w, window, cx| {
        w.open_wip_diff("README.md".into(), WipSide::Unstaged, window, cx);
    });
    h.cx.run_until_parked();
    let diff = ws.read_with(h.cx, |w, _| w.active_diff()).unwrap();
    diff.read_with(h.cx, |d, _| {
        assert_eq!(d.wip_side(), Some(WipSide::Unstaged));
        assert_eq!(d.file_diff().unwrap().additions(), 1);
    });

    // Stagear desde el diff: el diff sigue al archivo al lado stageado.
    diff.update(h.cx, |d, cx| d.file_action(WipAction::Stage, cx));
    h.cx.run_until_parked();
    diff.read_with(h.cx, |d, _| assert_eq!(d.wip_side(), Some(WipSide::Staged)));
    ws.update_in(h.cx, |w, window, cx| {
        w.wip_action(vec!["nuevo.txt".into()], WipAction::Stage, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(staged_paths(&ws, h.cx), ["README.md", "nuevo.txt"]);

    ws.update_in(h.cx, |w, window, cx| {
        w.set_commit_message("Mi commit", "Con detalle", window, cx);
        w.commit(window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%B"]),
        "Mi commit\n\nCon detalle"
    );
    assert_eq!(
        ws.read_with(h.cx, Workspace::commit_message),
        Some(String::new())
    );
    assert_eq!(staged_paths(&ws, h.cx), Vec::<String>::new());

    // Deshacer el commit deja los cambios stageados y devuelve el mensaje.
    h.cx.dispatch_action(freekraken_workspace::actions::Undo);
    h.cx.run_until_parked();
    assert_eq!(repo.head(), first);
    assert_eq!(staged_paths(&ws, h.cx), ["README.md", "nuevo.txt"]);
    assert_eq!(
        ws.read_with(h.cx, Workspace::commit_message),
        Some("Mi commit\n\nCon detalle".to_owned())
    );
}

#[gpui::test]
fn one_block_of_a_file_can_be_staged(cx: &mut TestAppContext) {
    use freekraken_git::WipSide;

    let repo = TestRepo::new();
    let lines: Vec<String> = (1..=20).map(|n| format!("línea {n}")).collect();
    repo.commit("a.txt", &(lines.join("\n") + "\n"), "Crea a");
    let mut changed = lines.clone();
    changed[1] = "DOS".into();
    changed[17] = "DIECIOCHO".into();
    repo.write("a.txt", &(changed.join("\n") + "\n"));

    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.open_wip_diff("a.txt".into(), WipSide::Unstaged, window, cx);
    });
    h.cx.run_until_parked();
    let diff = ws.read_with(h.cx, |w, _| w.active_diff()).unwrap();
    diff.update(h.cx, |d, cx| d.apply_block(0, cx));
    h.cx.run_until_parked();

    let index = repo.git(&["show", ":a.txt"]);
    assert!(index.contains("DOS"));
    assert!(!index.contains("DIECIOCHO"));
    // El archivo sigue sin stagear en parte: el diff no cambió de lado.
    diff.read_with(h.cx, |d, _| {
        assert_eq!(d.wip_side(), Some(WipSide::Unstaged));
        assert_eq!(d.file_diff().unwrap().additions(), 1);
    });
}

#[gpui::test]
fn branches_are_created_and_checked_out(cx: &mut TestAppContext) {
    let repo = sample_repo("ramas");
    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    ws.update(h.cx, |w, cx| w.create_branch("tema/nuevo", "HEAD", cx));
    h.cx.run_until_parked();
    assert_eq!(repo.current_branch(), "tema/nuevo");

    ws.update(h.cx, |w, cx| w.checkout_branch("feature/x", cx));
    h.cx.run_until_parked();
    assert_eq!(repo.current_branch(), "feature/x");

    // La barra de estado muestra la rama nueva tras recargar.
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.read_with(h.cx, |r, _| {
        let refs = &r.snapshot().unwrap().refs;
        assert_eq!(refs.head.branch_name(), Some("feature/x"));
        assert!(refs.branches.iter().any(|b| b.name == "tema/nuevo"));
    });
}

#[gpui::test]
fn merge_conflicts_are_resolved_in_the_conflict_tool(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "base\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "nuestro\n", "Main");
    repo.checkout("tema");
    repo.commit("a.txt", "suyo\n", "Tema");
    repo.checkout("main");
    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    // Sin raíz de diálogos, el merge se lanza sin preguntar.
    ws.update_in(h.cx, |w, window, cx| {
        w.merge_into_current(
            "tema".into(),
            freekraken_repo_state::MergeMode::Default,
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.read_with(h.cx, |r, _| {
        let snapshot = r.snapshot().unwrap();
        assert!(snapshot.in_progress.is_some());
        assert_eq!(snapshot.status.conflicted, 1);
        assert!(r.last_outcome().unwrap().stopped);
    });

    // La herramienta muestra las tres partes y guarda la resolución.
    ws.update_in(h.cx, |w, window, cx| {
        w.open_conflict("a.txt".into(), window, cx);
    });
    h.cx.run_until_parked();
    let tool = ws.read_with(h.cx, |w, _| w.active_conflict_view()).unwrap();
    tool.update(h.cx, |tool, cx| {
        assert!(tool.is_open());
        assert_eq!(tool.counts(cx), (0, 1));
        tool.resolve_all(freekraken_git::ConflictPick::Both, cx);
        assert_eq!(tool.resolved_text(cx).as_deref(), Some("nuestro\nsuyo\n"));
    });
    let content = tool
        .read_with(h.cx, freekraken_diff_view::ConflictView::resolved_text)
        .unwrap();
    ws.update_in(h.cx, |w, window, cx| {
        w.on_conflict_event_for_tests(
            &freekraken_diff_view::ConflictEvent::Save {
                path: "a.txt".into(),
                content,
            },
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    // Ya no hay conflictos: la herramienta se cierra y se puede continuar.
    assert!(!tool.read_with(h.cx, |tool, _| tool.is_open()));
    ws.update_in(h.cx, |w, window, cx| {
        w.sequence_step(freekraken_workspace::SequenceStep::Continue, window, cx);
    });
    h.cx.run_until_parked();
    active.read_with(h.cx, |r, _| {
        assert_eq!(r.snapshot().unwrap().in_progress, None);
    });
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "nuestro\nsuyo\n"
    );
    assert_eq!(repo.git(&["rev-list", "--count", "--merges", "HEAD"]), "1");
}

#[gpui::test]
fn launchpad_toggles_and_accounts_load_from_the_database(cx: &mut TestAppContext) {
    let h = open(cx);
    let ws = h.workspace.clone();
    assert!(!ws.read_with(h.cx, |w, _| w.is_launchpad_open()));
    h.cx.dispatch_action(freekraken_workspace::actions::ToggleLaunchpad);
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| w.is_launchpad_open()));
    h.cx.dispatch_action(freekraken_workspace::actions::ToggleLaunchpad);
    assert!(!ws.read_with(h.cx, |w, _| w.is_launchpad_open()));

    assert!(ws.read_with(h.cx, |w, _| w.account_names().is_empty()));
    freekraken_db::accounts::add(&h.services.db, "github", "github.com", "ana", None).unwrap();
    ws.update(h.cx, Workspace::reload_accounts);
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.account_names()),
        vec![("github".to_owned(), "ana".to_owned())]
    );
}

#[gpui::test]
fn files_open_in_the_integrated_editor(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("editor");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    ws.update_in(h.cx, |w, window, cx| {
        w.edit_file(std::path::Path::new("README.md"), window, cx);
    });
    h.cx.run_until_parked();
    let editor = ws.read_with(h.cx, |w, _| w.active_editor()).unwrap();
    assert!(editor.read_with(h.cx, |e, _| e.is_open()));
    let opened = editor.read_with(h.cx, |e, _| e.path().map(std::path::Path::to_path_buf));
    assert_eq!(opened, Some(canonical(&repo).join("README.md")));
    assert!(!editor.read_with(h.cx, freekraken_editor_view::FileEditor::is_dirty));

    h.cx.dispatch_action(freekraken_editor_view::CloseEditor);
    h.cx.run_until_parked();
    assert!(!editor.read_with(h.cx, |e, _| e.is_open()));
}

#[gpui::test]
fn ai_actions_wait_for_consent(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("ia");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    // Sin aceptar el aviso no se envía nada ni se cambian las preferencias.
    h.cx.dispatch_action(freekraken_workspace::actions::GenerateCommitMessage);
    h.cx.run_until_parked();
    assert!(!ws.read_with(h.cx, |w, _| w.is_ai_busy()));
    assert!(!saved_settings(&h.services).ai.enabled);
    assert_eq!(
        ws.read_with(h.cx, Workspace::commit_message),
        Some(String::new())
    );
}

#[gpui::test]
fn preferences_open_with_the_shortcut(cx: &mut TestAppContext) {
    let h = open(cx);
    let ws = h.workspace.clone();
    let shortcut = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    // El atajo abre la pantalla y la dibuja con todas sus páginas.
    h.cx.simulate_keystrokes(shortcut);
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| w.is_preferences_open()));

    // El Launchpad ocupa el mismo sitio: abrirlo cierra las preferencias.
    h.cx.dispatch_action(freekraken_workspace::actions::ToggleLaunchpad);
    h.cx.run_until_parked();
    assert!(!ws.read_with(h.cx, |w, _| w.is_preferences_open()));

    h.cx.dispatch_action(freekraken_workspace::actions::OpenPreferences);
    h.cx.simulate_keystrokes(shortcut);
    h.cx.run_until_parked();
    assert!(!ws.read_with(h.cx, |w, _| w.is_preferences_open()));
}

#[gpui::test]
fn each_repo_keeps_several_terminals(cx: &mut TestAppContext) {
    use freekraken_workspace::actions::{NewTerminal, ToggleTerminal};

    let h = open(cx);
    let repo = sample_repo("terminales");
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    let count = |h: &Harness<'_>| ws.read_with(h.cx, Workspace::terminal_titles);
    // Ctrl+` abre el panel con una terminal; Ctrl+Mayús+` añade otra.
    h.cx.dispatch_action(ToggleTerminal);
    h.cx.dispatch_action(NewTerminal);
    h.cx.dispatch_action(NewTerminal);
    h.cx.run_until_parked();
    let (titles, active) = count(&h);
    let names: Vec<_> = titles.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(names, ["Terminal 1", "Terminal 2", "Terminal 3"]);
    assert_eq!(active, 2);

    // Cerrar la del medio deja visible la anterior y no reutiliza números.
    ws.update_in(h.cx, |w, window, cx| {
        w.select_terminal(1, window, cx);
        w.close_terminal(1, window, cx);
    });
    h.cx.dispatch_action(NewTerminal);
    h.cx.run_until_parked();
    let (titles, active) = count(&h);
    let names: Vec<_> = titles.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(names, ["Terminal 1", "Terminal 3", "Terminal 4"]);
    assert_eq!(active, 2);

    // Ocultar el panel conserva las terminales; cerrar la última lo oculta.
    h.cx.dispatch_action(ToggleTerminal);
    h.cx.run_until_parked();
    assert!(!ws.read_with(h.cx, |w, _| w.is_terminal_open()));
    assert_eq!(count(&h).0.len(), 3);
    h.cx.dispatch_action(ToggleTerminal);
    ws.update_in(h.cx, |w, window, cx| {
        for _ in 0..3 {
            w.close_terminal(0, window, cx);
        }
    });
    h.cx.run_until_parked();
    assert!(!ws.read_with(h.cx, |w, _| w.is_terminal_open()));
    assert!(count(&h).0.is_empty());
}

#[gpui::test]
fn groups_run_bulk_actions(cx: &mut TestAppContext) {
    use freekraken_workspace::BulkAction;

    // Un repo con remoto y otro sin: el fetch en lote informa del fallo
    // sin parar el resto.
    let upstream = TestRepo::bare();
    let with_remote = sample_repo("con-remoto");
    let alone = sample_repo("sin-remoto");
    let env = git_env(&with_remote);
    let url = upstream.path().display().to_string();
    with_remote.git(&["remote", "add", "origin", &url]);
    with_remote.git(&["push", "-q", "origin", "feature/x"]);
    alone.git(&["remote", "add", "origin", "/no/existe"]);
    let h = open_with_env(cx, env);
    let ws = h.workspace.clone();
    let paths = vec![with_remote.path().to_path_buf(), alone.path().to_path_buf()];
    ws.update_in(h.cx, |w, window, cx| w.open_paths(paths, window, cx));
    h.cx.run_until_parked();
    let db = h.services.db.clone();
    for repo in ws.read_with(h.cx, |w, _| w.known_repos().to_vec()) {
        freekraken_db::repositories::add_to_group(&db, repo.id, "Trabajo").unwrap();
    }
    ws.update(h.cx, Workspace::reload_known_repos);
    h.cx.run_until_parked();

    ws.update_in(h.cx, |w, window, cx| {
        w.run_bulk("Trabajo", BulkAction::Fetch, window, cx);
        assert_eq!(w.bulk_progress("Trabajo").map(|p| p.2), Some(2));
        // Los lectores de pantalla oyen el avance.
        assert!(w.announcement(cx).contains("Trabajo"));
    });
    h.cx.run_until_parked();
    let summary = ws.read_with(h.cx, |w, _| w.last_bulk().cloned()).unwrap();
    assert_eq!(summary.action, BulkAction::Fetch);
    assert_eq!(summary.succeeded, 1);
    let failed: Vec<_> = summary
        .failed
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    let alone_name = alone
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(failed, [alone_name.as_str()]);
    assert!(ws.read_with(h.cx, |w, _| w.bulk_progress("Trabajo").is_none()));

    // «Abrir todos» no duplica las pestañas ya abiertas.
    ws.update_in(h.cx, |w, window, cx| {
        w.run_bulk("Trabajo", BulkAction::Open, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), 2);
}

#[gpui::test]
fn groups_clone_in_bulk_and_terminals_close_together(cx: &mut TestAppContext) {
    use freekraken_workspace::BulkAction;

    let upstream = sample_repo("origen");
    let h = open_with_env(cx, git_env(&upstream));
    let ws = h.workspace.clone();
    let parent = tempfile::tempdir().unwrap();
    let urls = vec![
        upstream.path().display().to_string(),
        "/no/existe/otro.git".to_owned(),
    ];
    ws.update_in(h.cx, |w, window, cx| {
        w.run_bulk_clone(
            "Nuevo".into(),
            urls,
            parent.path().to_path_buf(),
            window,
            cx,
        );
        assert_eq!(w.bulk_progress("Nuevo").map(|p| p.2), Some(2));
    });
    h.cx.run_until_parked();
    let summary = ws.read_with(h.cx, |w, _| w.last_bulk().cloned()).unwrap();
    assert_eq!(summary.action, BulkAction::Clone);
    assert_eq!(summary.succeeded, 1);
    assert_eq!(summary.failed.len(), 1);
    let cloned = parent.path().join(upstream.path().file_name().unwrap());
    assert!(cloned.join(".git").is_dir());
    // Se guarda con la ruta con la que se abre (en Windows, sin nombres
    // cortos), para que abrirlo no añada otra entrada.
    let canonical = dunce::canonicalize(&cloned).unwrap();
    let known = ws.read_with(h.cx, |w, _| w.known_repos().to_vec());
    assert!(
        known
            .iter()
            .any(|r| std::path::Path::new(&r.path) == canonical && r.in_group("Nuevo"))
    );

    // «Matar todas» cierra las terminales de la pestaña y oculta el panel.
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![cloned], window, cx));
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.new_terminal(window, cx);
        w.new_terminal(window, cx);
    });
    assert_eq!(ws.read_with(h.cx, Workspace::terminal_titles).0.len(), 2);
    ws.update_in(h.cx, Workspace::close_all_terminals);
    assert!(!ws.read_with(h.cx, |w, _| w.is_terminal_open()));
    assert!(ws.read_with(h.cx, Workspace::terminal_titles).0.is_empty());
}

/// Miles de archivos sin seguir no bloquean el panel del WIP: solo se
/// construyen las filas visibles.
#[gpui::test]
fn the_wip_panel_copes_with_many_untracked_files(cx: &mut TestAppContext) {
    let repo = sample_repo("muchos");
    for dir in 0..40 {
        let dir = repo.path().join(format!("d{dir}"));
        std::fs::create_dir(&dir).unwrap();
        for file in 0..500 {
            std::fs::write(dir.join(format!("f{file}.txt")), "").unwrap();
        }
    }
    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.update(h.cx, |r, cx| r.select(NodeId::Wip, cx));
    let started = std::time::Instant::now();
    for _ in 0..5 {
        h.cx.update(|window, _| window.refresh());
        h.cx.run_until_parked();
    }
    let untracked = active.read_with(h.cx, |r, _| {
        r.snapshot().map_or(0, |s| s.working.unstaged.len())
    });
    assert_eq!(untracked, 20_000);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "cinco frames tardaron {:?}",
        started.elapsed()
    );
}

/// Tras cerrar un diálogo la ventana puede quedar sin foco. Los botones de
/// la barra tienen que seguir respondiendo al primer clic.
#[gpui::test]
fn toolbar_buttons_work_when_nothing_has_focus(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Crea a");
    repo.write("a.txt", "dos\n");
    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    h.cx.update(Window::blur);
    h.cx.run_until_parked();
    let bounds = h.cx.debug_bounds("toolbar-stash").unwrap();
    h.cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    h.cx.run_until_parked();
    assert_eq!(repo.git(&["stash", "list", "--format=%gd"]), "stash@{0}");

    // Y el foco vuelve al workspace para que funcionen los atajos.
    h.cx.update(Window::blur);
    h.cx.run_until_parked();
    h.cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    h.cx.run_until_parked();
    assert!(h.cx.update(|window, cx| window.focused(cx).is_some()));
}

/// Ocultar el panel donde se está escribiendo no deja sin atajos.
#[gpui::test]
fn shortcuts_work_after_hiding_the_focused_panel(cx: &mut TestAppContext) {
    let repo = sample_repo("foco");
    let h = open(cx);
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    h.cx.dispatch_action(freekraken_workspace::actions::FocusFilter);
    h.cx.run_until_parked();
    let filter = h.cx.update(|window, cx| window.focused(cx));
    h.cx.dispatch_action(ToggleLeftPanel);
    h.cx.run_until_parked();
    h.cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    h.cx.run_until_parked();
    let focused = h.cx.update(|window, cx| window.focused(cx));
    assert!(focused.is_some() && focused != filter);
}

#[gpui::test]
fn interactive_rebase_stops_to_edit_and_continues_from_the_banner(cx: &mut TestAppContext) {
    use freekraken_repo_state::{Operation, RebaseAction, RebaseStep};

    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let one = repo.commit("b.txt", "b\n", "Uno");
    let two = repo.commit("c.txt", "c\n", "Dos");
    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    let steps = vec![
        RebaseStep {
            action: RebaseAction::Edit,
            commit: one.parse().unwrap(),
            message: None,
        },
        RebaseStep {
            action: RebaseAction::Pick,
            commit: two.parse().unwrap(),
            message: None,
        },
    ];
    ws.update(h.cx, |w, cx| {
        w.run_operation(
            Operation::RebaseInteractive {
                base: "HEAD~2".into(),
                steps,
            },
            cx,
        );
    });
    h.cx.run_until_parked();
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.read_with(h.cx, |r, _| {
        let state = r.snapshot().unwrap().in_progress.clone().unwrap();
        assert!(state.editing);
        assert_eq!(state.subject.as_deref(), Some("Uno"));
        assert!(r.last_outcome().unwrap().result.is_ok());
    });

    // Se cambia el árbol y «Continuar» lo junta con «Uno».
    repo.write("b.txt", "b editado\n");
    ws.update_in(h.cx, |w, window, cx| {
        w.sequence_step(freekraken_workspace::SequenceStep::Continue, window, cx);
    });
    h.cx.run_until_parked();
    active.read_with(h.cx, |r, _| {
        assert_eq!(r.snapshot().unwrap().in_progress, None);
    });
    assert_eq!(repo.git(&["log", "--format=%s", "-3"]), "Dos\nUno\nBase");
    assert_eq!(repo.git(&["show", "HEAD~1:b.txt"]), "b editado");
}

/// Abre `repo` en un workspace nuevo y fusiona `tema` (con conflictos).
fn open_and_merge<'a>(cx: &'a mut TestAppContext, repo: &TestRepo) -> Harness<'a> {
    let h = open_with_env(cx, git_env(repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.merge_into_current(
            "tema".into(),
            freekraken_repo_state::MergeMode::Default,
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    h
}

#[gpui::test]
fn conflicts_are_resolved_line_by_line_and_edited_by_hand(cx: &mut TestAppContext) {
    use freekraken_git::ConflictPick;

    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\nbase\ndos\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "uno\nA1\nA2\ndos\n", "Main");
    repo.checkout("tema");
    repo.commit("a.txt", "uno\nB1\nB2\ndos\n", "Tema");
    repo.checkout("main");
    let h = open_and_merge(cx, &repo);
    let ws = h.workspace.clone();
    ws.update_in(h.cx, |w, window, cx| {
        w.open_conflict("a.txt".into(), window, cx);
    });
    h.cx.run_until_parked();
    let tool = ws.read_with(h.cx, |w, _| w.active_conflict_view()).unwrap();

    tool.update(h.cx, |tool, cx| {
        assert_eq!(tool.kind(), Some(freekraken_git::ConflictKind::Text));
        assert_eq!(tool.counts(cx), (0, 1));
        // Sin decidir no se puede guardar: quedan marcas.
        assert_eq!(tool.resolved_text(cx), None);
        // Una línea de cada lado.
        tool.toggle_line(0, false, 1, cx);
        tool.toggle_line(0, true, 0, cx);
        assert_eq!(tool.counts(cx), (1, 1));
        assert_eq!(
            tool.resolved_text(cx).as_deref(),
            Some("uno\nA2\nB1\ndos\n")
        );
        // El bloque entero cambia la selección.
        tool.resolve_block(0, ConflictPick::Theirs, cx);
        assert_eq!(
            tool.resolved_text(cx).as_deref(),
            Some("uno\nB1\nB2\ndos\n")
        );
    });
    h.cx.run_until_parked();

    // Retocar el resultado a mano: se guarda lo escrito.
    tool.update_in(h.cx, |tool, window, cx| {
        tool.set_output("uno\nmezcla a mano\ndos\n".into(), window, cx);
    });
    h.cx.run_until_parked();
    let content = tool.read_with(h.cx, |tool, cx| {
        assert!(tool.is_edited(cx));
        tool.resolved_text(cx).unwrap()
    });
    assert_eq!(content, "uno\nmezcla a mano\ndos\n");
    ws.update_in(h.cx, |w, window, cx| {
        w.on_conflict_event_for_tests(
            &freekraken_diff_view::ConflictEvent::Save {
                path: "a.txt".into(),
                content,
            },
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    assert!(!tool.read_with(h.cx, |tool, _| tool.is_open()));
    ws.update_in(h.cx, |w, window, cx| {
        w.sequence_step(freekraken_workspace::SequenceStep::Continue, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(repo.git(&["show", "HEAD:a.txt"]), "uno\nmezcla a mano\ndos");
}

#[gpui::test]
fn binary_conflicts_show_both_versions_and_keep_one(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.binary_conflict("logo.png");
    let h = open_and_merge(cx, &repo);
    let ws = h.workspace.clone();
    ws.update_in(h.cx, |w, window, cx| {
        w.open_conflict("logo.png".into(), window, cx);
    });
    h.cx.run_until_parked();
    let tool = ws.read_with(h.cx, |w, _| w.active_conflict_view()).unwrap();
    tool.read_with(h.cx, |tool, cx| {
        assert_eq!(tool.kind(), Some(freekraken_git::ConflictKind::Binary));
        // No hay texto que guardar: se elige una versión entera.
        assert_eq!(tool.resolved_text(cx), None);
    });
    ws.update_in(h.cx, |w, window, cx| {
        w.on_conflict_event_for_tests(
            &freekraken_diff_view::ConflictEvent::TakeSide {
                path: "logo.png".into(),
                side: freekraken_diff_view::ConflictChoice::Ours,
            },
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    assert!(!tool.read_with(h.cx, |tool, _| tool.is_open()));
    ws.update_in(h.cx, |w, window, cx| {
        w.sequence_step(freekraken_workspace::SequenceStep::Continue, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(
        std::fs::read(repo.path().join("logo.png")).unwrap(),
        b"\x89PNG\0nuestro"
    );
    assert_eq!(repo.git(&["rev-list", "--count", "--merges", "HEAD"]), "1");
}

#[gpui::test]
fn submodule_conflicts_show_the_commits_and_keep_one(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("README.md", "hola\n", "Inicio");
    let [_, _, theirs] = repo.submodule_conflict("sub");
    let h = open_and_merge(cx, &repo);
    let ws = h.workspace.clone();
    ws.update_in(h.cx, |w, window, cx| {
        w.open_conflict("sub".into(), window, cx);
    });
    h.cx.run_until_parked();
    let tool = ws.read_with(h.cx, |w, _| w.active_conflict_view()).unwrap();
    assert_eq!(
        tool.read_with(h.cx, |tool, _| tool.kind()),
        Some(freekraken_git::ConflictKind::Submodule)
    );
    ws.update_in(h.cx, |w, window, cx| {
        w.on_conflict_event_for_tests(
            &freekraken_diff_view::ConflictEvent::TakeSide {
                path: "sub".into(),
                side: freekraken_diff_view::ConflictChoice::Theirs,
            },
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.sequence_step(freekraken_workspace::SequenceStep::Continue, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(repo.git(&["rev-parse", "HEAD:sub"]), theirs);
}

#[gpui::test]
fn the_toolbar_predicts_conflicts_with_the_target_branch(cx: &mut TestAppContext) {
    use freekraken_workspace::Prediction;

    let repo = TestRepo::new();
    repo.commit("a.txt", "base\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "nuestro\n", "Main");
    repo.checkout("tema");
    repo.commit("a.txt", "suyo\n", "Tema");
    repo.checkout("main");
    repo.git(&["branch", "vieja", "main~1"]);
    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    // Sin remoto no hay rama por defecto: no hay indicador.
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.conflict_prediction()),
        Prediction::None
    );

    ws.update(h.cx, |w, cx| {
        w.set_prediction_target(Some("tema".into()), cx);
    });
    h.cx.run_until_parked();
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.conflict_prediction()),
        Prediction::Conflicts {
            target: "tema".into(),
            files: vec!["a.txt".into()]
        }
    );

    // Una rama que ya está en la actual: al día.
    ws.update(h.cx, |w, cx| {
        w.set_prediction_target(Some("vieja".into()), cx);
    });
    h.cx.run_until_parked();
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.conflict_prediction()),
        Prediction::UpToDate {
            target: "vieja".into()
        }
    );

    // La rama elegida se recuerda al volver a abrir el repo.
    ws.update(h.cx, |w, cx| {
        w.set_prediction_target(Some("tema".into()), cx);
    });
    ws.update_in(h.cx, |w, window, cx| w.close_tab(0, window, cx));
    h.cx.run_until_parked();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.conflict_prediction()),
        Prediction::Conflicts {
            target: "tema".into(),
            files: vec!["a.txt".into()]
        }
    );
}

fn tab_names(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    ws.read_with(cx, Workspace::open_repo_paths)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

#[gpui::test]
fn worktree_tabs_open_next_to_their_repo_and_move_together(cx: &mut TestAppContext) {
    let main = sample_repo("principal");
    let other = sample_repo("otro");
    main.branch("tema");
    let wt_dir = tempfile::tempdir().unwrap();
    let wt = wt_dir.path().join("wt-tema");
    main.git(&["worktree", "add", "--quiet", wt.to_str().unwrap(), "tema"]);
    let h = open(cx);
    let ws = h.workspace.clone();
    let paths = vec![main.path().to_path_buf(), other.path().to_path_buf()];
    ws.update_in(h.cx, |w, window, cx| w.open_paths(paths, window, cx));
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.open_paths(vec![wt.clone()], window, cx);
    });
    h.cx.run_until_parked();

    let name = |path: std::path::PathBuf| path.file_name().unwrap().to_string_lossy().into_owned();
    let (main_name, other_name) = (name(canonical(&main)), name(canonical(&other)));
    let wt_name = "wt-tema".to_owned();
    // El worktree queda junto a su repo, no al final, y es su grupo.
    assert_eq!(
        tab_names(&ws, h.cx),
        [main_name.clone(), wt_name.clone(), other_name.clone()]
    );
    assert_eq!(ws.read_with(h.cx, |w, cx| w.tab_group(0, cx)), [0, 1]);
    assert_eq!(ws.read_with(h.cx, |w, cx| w.tab_group(2, cx)), [2]);

    // Al mover el grupo sobre otra pestaña, se mueve entero.
    ws.update_in(h.cx, |w, window, cx| w.move_tab(0, 2, window, cx));
    assert_eq!(
        tab_names(&ws, h.cx),
        [other_name.clone(), main_name.clone(), wt_name.clone()]
    );
    // Una pestaña suelta no parte el grupo: cae antes de él.
    ws.update_in(h.cx, |w, window, cx| w.move_tab(0, 2, window, cx));
    assert_eq!(
        tab_names(&ws, h.cx),
        [main_name.clone(), wt_name.clone(), other_name.clone()]
    );

    // Cerrar el grupo cierra el repo y su worktree.
    ws.update_in(h.cx, |w, window, cx| w.close_tab_group(1, window, cx));
    h.cx.run_until_parked();
    assert_eq!(tab_names(&ws, h.cx), [other_name]);
}

#[gpui::test]
fn sparse_checkout_and_gitflow_run_from_the_workspace(cx: &mut TestAppContext) {
    use freekraken_repo_state::{FinishOptions, FlowKind, GitflowConfig, Operation};

    let repo = TestRepo::new();
    repo.commit("raiz.txt", "r\n", "Raíz");
    repo.commit("docs/a.md", "a\n", "Docs");
    let h = open_with_env(cx, git_env(&repo));
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, cx| w.sparse_dirs(0, cx)), None);

    let run = |op: Operation, h: &mut Harness<'_>| {
        h.workspace.update(h.cx, |w, cx| w.run_operation(op, cx));
        h.cx.run_until_parked();
    };
    let mut h = h;
    run(Operation::SparseCheckout(Some(vec!["src".into()])), &mut h);
    assert!(!repo.path().join("docs/a.md").exists());
    assert_eq!(
        ws.read_with(h.cx, |w, cx| w.sparse_dirs(0, cx)),
        Some(vec!["src".to_owned()])
    );
    run(Operation::SparseCheckout(None), &mut h);
    assert!(repo.path().join("docs/a.md").exists());

    assert_eq!(ws.read_with(h.cx, |w, _| w.gitflow()), None);
    run(Operation::GitflowInit(GitflowConfig::default()), &mut h);
    assert_eq!(
        ws.read_with(h.cx, |w, _| w.gitflow()),
        Some(GitflowConfig::default())
    );
    run(
        Operation::GitflowStart {
            kind: FlowKind::Feature,
            name: "menu".into(),
        },
        &mut h,
    );
    assert_eq!(repo.current_branch(), "feature/menu");
    repo.commit("menu.txt", "m\n", "Menú");
    run(
        Operation::GitflowFinish {
            kind: FlowKind::Feature,
            name: "menu".into(),
            options: FinishOptions::default(),
        },
        &mut h,
    );
    assert_eq!(repo.current_branch(), "develop");
    assert_eq!(repo.git(&["show", "develop:menu.txt"]), "m");
    // Terminar una rama se puede deshacer como cualquier merge.
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    assert!(active.read_with(h.cx, |r, _| r.undo_label().is_some()));
}

#[gpui::test]
fn closing_a_submodule_goes_back_to_its_parent(cx: &mut TestAppContext) {
    let h = open(cx);
    let repo = sample_repo("padre");
    repo.submodule_conflict("sub");
    let ws = h.workspace.clone();
    let sub = repo.path().join("sub");
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![sub], window, cx));
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), 1);

    ws.update_in(h.cx, |w, window, cx| {
        let ix = w.active_index().unwrap();
        w.close_submodule(ix, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), 1);
    let active = ws.read_with(h.cx, |w, cx| {
        w.active_repo().map(|r| r.read(cx).path().to_path_buf())
    });
    assert_eq!(
        active.map(|p| dunce::canonicalize(p).unwrap()),
        Some(dunce::canonicalize(repo.path()).unwrap())
    );
}
