//! Arrastrar y soltar con el gesto entero: pulsar, mover el ratón y soltar
//! sobre los elementos dibujados, en todas las vistas que lo admiten. La
//! lógica de cada destino tiene sus propios tests; aquí se comprueba que el
//! ratón llega a ella.

#![allow(clippy::unwrap_used)]

extern crate gpui_kit as gpui;

use freekraken_graph_view::ColumnId;
use freekraken_settings::Settings;
use freekraken_test_support::TestRepo;
use freekraken_workspace::{Services, Workspace};
use gpui::base::Root;
use gpui::{
    AppContext as _, Bounds, Entity, ExternalPaths, FileDropEvent, Modifiers, MouseButton, Pixels,
    Point, TestAppContext, VisualTestContext, point, px,
};

struct Harness<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
    services: Services,
    _dir: tempfile::TempDir,
}

/// Abre `repos` en una ventana con la raíz de gpui-kit, como la app real,
/// para que los diálogos se dibujen.
fn open<'a>(cx: &'a mut TestAppContext, repos: &[&TestRepo]) -> Harness<'a> {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::for_tests(dir.path()).unwrap();
    services.git_env = repos[0]
        .isolated_env()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    let kept = services.clone();
    let mut workspace = None;
    let window = cx.add_window(|window, cx| {
        let ws = cx.new(|cx| Workspace::new(services, Settings::default(), window, cx));
        workspace = Some(ws.clone());
        Root::new(ws, window, cx)
    });
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    let paths = repos.iter().map(|r| r.path().to_path_buf()).collect();
    workspace.update_in(cx, |w, window, cx| w.open_paths(paths, window, cx));
    cx.run_until_parked();
    Harness {
        workspace,
        cx,
        services: kept,
        _dir: dir,
    }
}

impl Harness<'_> {
    /// Dónde se dibujó el elemento marcado con `selector`.
    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        self.cx.run_until_parked();
        // `debug_bounds` pide `&'static str`; en un test da igual no liberarlo.
        let key: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        self.cx
            .debug_bounds(key)
            .unwrap_or_else(|| panic!("no se dibujó «{selector}»"))
    }

    /// Pulsa en `from`, mueve el ratón en varios pasos y suelta en `to`.
    fn drag_points(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        let none = Modifiers::none();
        let left = Some(MouseButton::Left);
        self.cx.simulate_mouse_move(from, None, none);
        self.cx.simulate_mouse_down(from, MouseButton::Left, none);
        #[allow(clippy::cast_precision_loss, reason = "cuatro pasos")]
        for step in 1..=4 {
            let at = from + (to - from) * (step as f32 / 4.0);
            self.cx.simulate_mouse_move(at, left, none);
        }
        self.cx.simulate_mouse_up(to, MouseButton::Left, none);
        self.cx.run_until_parked();
    }

    fn drag(&mut self, from: &str, to: &str) {
        let (from, to) = (self.bounds(from).center(), self.bounds(to).center());
        self.drag_points(from, to);
        assert!(
            !self.cx.update(|_, cx| cx.has_active_drag()),
            "al soltar termina el arrastre"
        );
    }

    fn click(&mut self, selector: &str) {
        let at = self.bounds(selector).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Elige fusionar (lo primero que se ofrece) y confirma con Intro.
    fn merge(&mut self) {
        self.click("drop-choice-0");
        self.cx.simulate_keystrokes("enter");
        self.cx.run_until_parked();
        self.assert_ok();
    }

    /// Fila del grafo del commit `summary`.
    fn row(&mut self, summary: &str) -> usize {
        use freekraken_repo_state::GraphItem;
        let repo = self
            .workspace
            .read_with(self.cx, |w, _| w.active_repo())
            .unwrap();
        repo.read_with(self.cx, |r, _| {
            r.snapshot()
                .unwrap()
                .items
                .iter()
                .position(|i| matches!(i, GraphItem::Commit(c) if c.summary == summary))
                .unwrap_or_else(|| panic!("«{summary}» no está en el grafo"))
        })
    }

    /// La última operación terminó bien.
    fn assert_ok(&mut self) {
        let repo = self
            .workspace
            .read_with(self.cx, |w, _| w.active_repo())
            .unwrap();
        repo.read_with(self.cx, |r, _| {
            let outcome = r.last_outcome().expect("se ejecutó una operación");
            assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        });
    }

    fn column_keys(&mut self) -> Vec<String> {
        let graph = self
            .workspace
            .read_with(self.cx, |w, _| w.active_graph())
            .unwrap();
        graph.read_with(self.cx, |g, _| {
            g.columns().iter().map(|c| c.id.key()).collect()
        })
    }

    fn column_width(&mut self, key: &str) -> f32 {
        let id = ColumnId::from_key(key).unwrap();
        let graph = self
            .workspace
            .read_with(self.cx, |w, _| w.active_graph())
            .unwrap();
        graph.read_with(self.cx, |g, _| {
            let columns = g.columns();
            columns.iter().find(|c| c.id == id).unwrap().width.unwrap()
        })
    }

    /// Columnas guardadas del único repo abierto.
    fn saved_columns(&mut self) -> Option<String> {
        use freekraken_db::repo_settings;
        let repo = self
            .workspace
            .read_with(self.cx, |w, _| w.known_repos()[0].id);
        repo_settings::get(&self.services.db, repo, repo_settings::GRAPH_COLUMNS).unwrap()
    }

    /// Alto guardado de una sección del panel izquierdo.
    fn saved_height(&self, section: &str) -> Option<f64> {
        freekraken_db::app_state::get::<serde_json::Value>(&self.services.db, "left.sections")
            .unwrap()
            .and_then(|layout| layout["heights"][section].as_f64())
    }
}

/// `main` con «Base» y «En main»; `tema` sale de «Base» con «En tema».
fn forked_repo() -> TestRepo {
    let repo = TestRepo::new();
    repo.commit("base.txt", "base\n", "Base");
    repo.branch("tema");
    repo.checkout("tema");
    repo.commit("tema.txt", "tema\n", "En tema");
    repo.checkout("main");
    repo.commit("main.txt", "main\n", "En main");
    repo
}

/// Historia lineal de cuatro commits independientes.
fn linear_repo() -> TestRepo {
    let repo = TestRepo::new();
    for name in ["Base", "Uno", "Dos", "Tres"] {
        repo.commit(&format!("{name}.txt"), name, name);
    }
    repo
}

fn log(repo: &TestRepo, rev: &str) -> Vec<String> {
    repo.git(&["log", "--format=%s", rev])
        .lines()
        .map(str::to_owned)
        .collect()
}

// ── Pestañas y ventana ───────────────────────────────────────────────────

#[gpui::test]
fn a_tab_is_dragged_over_another(cx: &mut TestAppContext) {
    let repos = [linear_repo(), linear_repo(), linear_repo()];
    let mut h = open(cx, &[&repos[0], &repos[1], &repos[2]]);
    let ws = h.workspace.clone();
    let before = ws.read_with(h.cx, Workspace::tab_titles);
    h.drag("repo-tab-2", "repo-tab-0");
    let after = ws.read_with(h.cx, Workspace::tab_titles);
    assert_eq!(
        after,
        [before[2].clone(), before[0].clone(), before[1].clone()]
    );
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), Some(0));

    // Un temblor del ratón al pulsar sigue siendo un clic.
    let at = h.bounds("repo-tab-1").center();
    h.drag_points(at, at + point(px(1.), px(0.)));
    assert_eq!(ws.read_with(h.cx, Workspace::tab_titles), after);
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), Some(1));
}

#[gpui::test]
fn a_folder_dropped_on_the_window_opens_as_a_tab(cx: &mut TestAppContext) {
    let (first, second) = (linear_repo(), linear_repo());
    let mut h = open(cx, &[&first]);
    let ws = h.workspace.clone();
    let position = h.bounds("graph-row-1").center();
    let paths = ExternalPaths(vec![second.path().to_path_buf()].into());
    h.cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: paths.clone(),
    });
    h.cx.simulate_event(FileDropEvent::Pending { position });
    // Salir de la ventana sin soltar no abre nada.
    h.cx.simulate_event(FileDropEvent::Exited);
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), 1);

    h.cx.simulate_event(FileDropEvent::Entered { position, paths });
    h.cx.simulate_event(FileDropEvent::Submit { position });
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), 2);
    assert_eq!(ws.read_with(h.cx, |w, _| w.active_index()), Some(1));
}

#[gpui::test]
fn a_repo_group_is_dragged_over_another(cx: &mut TestAppContext) {
    let repos = [linear_repo(), linear_repo()];
    let mut h = open(cx, &[&repos[0], &repos[1]]);
    let ws = h.workspace.clone();
    let db = h.services.db.clone();
    let known = ws.read_with(h.cx, |w, _| w.known_repos().to_vec());
    for (repo, group) in known.iter().zip(["Alfa", "Beta"]) {
        freekraken_db::repositories::add_to_group(&db, repo.id, group).unwrap();
    }
    ws.update_in(h.cx, Workspace::show_home);
    h.cx.run_until_parked();
    let order = || -> Vec<String> {
        freekraken_db::repo_groups::layout(&db)
            .unwrap()
            .into_iter()
            .map(|g| g.name)
            .collect()
    };
    assert_eq!(order(), ["Alfa", "Beta"]);
    h.drag("home-section-1", "home-section-0");
    assert_eq!(order(), ["Beta", "Alfa"]);
}

// ── Ramas ────────────────────────────────────────────────────────────────

#[gpui::test]
fn a_branch_dropped_on_the_current_one_in_the_panel_is_merged(cx: &mut TestAppContext) {
    let repo = forked_repo();
    let mut h = open(cx, &[&repo]);
    h.drag("left-ref-tema", "left-ref-main");
    h.merge();
    assert_eq!(repo.git(&["branch", "--merged", "main"]), "* main\n  tema");
    assert_eq!(repo.git(&["rev-list", "--count", "--merges", "main"]), "1");
}

#[gpui::test]
fn a_branch_goes_from_the_panel_to_a_graph_row(cx: &mut TestAppContext) {
    let repo = forked_repo();
    let mut h = open(cx, &[&repo]);
    let target = h.row("En main");
    h.drag("left-ref-tema", &format!("graph-row-{target}"));
    h.merge();
    assert_eq!(repo.git(&["rev-list", "--count", "--merges", "main"]), "1");
}

#[gpui::test]
fn a_graph_label_is_dropped_on_another_row_and_on_the_panel(cx: &mut TestAppContext) {
    let repo = forked_repo();
    let mut h = open(cx, &[&repo]);
    let (source, target) = (h.row("En tema"), h.row("En main"));
    // La etiqueta arrastra la rama, no el commit de su fila.
    h.drag(
        &format!("ref-pill-{source}"),
        &format!("graph-row-{target}"),
    );
    h.merge();
    assert_eq!(repo.git(&["rev-list", "--count", "--merges", "main"]), "1");

    repo.git(&["reset", "--quiet", "--hard", "HEAD~1"]);
    let active = h.workspace.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    active.update(h.cx, freekraken_repo_state::Repository::reload);
    h.cx.run_until_parked();
    let source = h.row("En tema");
    h.drag(&format!("ref-pill-{source}"), "left-ref-main");
    h.merge();
    assert_eq!(repo.git(&["rev-list", "--count", "--merges", "main"]), "1");
}

#[gpui::test]
fn a_branch_dropped_outside_any_target_does_nothing(cx: &mut TestAppContext) {
    let repo = forked_repo();
    let mut h = open(cx, &[&repo]);
    let head = repo.head();
    h.drag("left-ref-tema", "repo-tab-0");
    assert!(h.cx.debug_bounds("drop-choice-0").is_none());
    assert_eq!(repo.head(), head);
    // Tampoco sobre sí misma.
    h.drag("left-ref-tema", "left-ref-tema");
    assert!(h.cx.debug_bounds("drop-choice-0").is_none());
}

#[gpui::test]
fn a_branch_is_dropped_on_a_remote_one(cx: &mut TestAppContext) {
    let upstream = TestRepo::bare();
    let repo = forked_repo();
    let url = upstream.path().display().to_string();
    repo.git(&["remote", "add", "origin", &url]);
    repo.git(&["push", "--quiet", "origin", "main"]);
    let tip = repo.commit("otro.txt", "otro\n", "Sin publicar");
    let mut h = open(cx, &[&repo]);
    h.drag("left-ref-main", "left-ref-origin/main");
    // Tras fusionar, el squash, los dos rebase y los tres reset: publicar.
    h.click("drop-choice-7");
    h.assert_ok();
    assert_eq!(upstream.git(&["rev-parse", "main"]), tip);
}

// ── Commits ──────────────────────────────────────────────────────────────

#[gpui::test]
fn a_commit_dropped_on_a_branch_is_cherry_picked(cx: &mut TestAppContext) {
    let repo = forked_repo();
    let mut h = open(cx, &[&repo]);
    let source = h.row("En tema");
    h.drag(&format!("graph-row-{source}"), "left-ref-main");
    h.click("drop-choice-0");
    h.assert_ok();
    assert_eq!(log(&repo, "main"), ["En tema", "En main", "Base"]);
    assert_eq!(log(&repo, "tema"), ["En tema", "Base"]);
}

#[gpui::test]
fn a_commit_is_moved_by_dropping_it_on_another(cx: &mut TestAppContext) {
    let repo = linear_repo();
    let mut h = open(cx, &[&repo]);
    let (source, target) = (h.row("Tres"), h.row("Uno"));
    h.drag(
        &format!("graph-row-{source}"),
        &format!("graph-row-{target}"),
    );
    h.click("drop-choice-0");
    h.assert_ok();
    // Queda justo encima de aquel sobre el que se soltó.
    assert_eq!(log(&repo, "main"), ["Dos", "Tres", "Uno", "Base"]);
}

#[gpui::test]
fn the_rebase_list_is_reordered_with_the_mouse(cx: &mut TestAppContext) {
    let repo = linear_repo();
    let base = repo.git(&["rev-parse", "HEAD~3"]).parse().unwrap();
    let mut h = open(cx, &[&repo]);
    let ws = h.workspace.clone();
    ws.update_in(h.cx, |w, window, cx| {
        w.open_interactive_rebase(base, window, cx);
    });
    // Filas: 0 «Uno», 1 «Dos», 2 «Tres» (la más nueva, arriba).
    h.drag("rebase-row-2", "rebase-row-0");
    h.click("rebase-start");
    h.assert_ok();
    assert_eq!(log(&repo, "main"), ["Dos", "Uno", "Tres", "Base"]);
}

// ── Tamaños y columnas ───────────────────────────────────────────────────

#[gpui::test]
fn graph_columns_are_reordered_and_saved(cx: &mut TestAppContext) {
    let repo = linear_repo();
    let mut h = open(cx, &[&repo]);
    let before = h.column_keys();
    let at = |keys: &[String], key: &str| keys.iter().position(|k| k == key).unwrap();
    assert!(at(&before, "author") < at(&before, "date"), "{before:?}");
    h.drag("graph-col-date", "graph-col-author");
    let after = h.column_keys();
    assert!(at(&after, "date") < at(&after, "author"), "{after:?}");
    assert!(h.saved_columns().is_some());
}

#[gpui::test]
fn a_graph_column_is_resized_and_saved(cx: &mut TestAppContext) {
    let repo = linear_repo();
    let mut h = open(cx, &[&repo]);
    let width = h.column_width("author");
    let handle = h.bounds("graph-col-resize-author").center();
    h.drag_points(handle, handle + point(px(40.), px(0.)));
    let wider = h.column_width("author");
    assert!((wider - width - 40.0).abs() < 1.5, "{width} → {wider}");
    let saved = h.saved_columns();
    assert!(saved.is_some());

    // Soltar fuera del grafo (aquí, sobre las pestañas) también lo guarda,
    // y el siguiente arrastre parte del ancho nuevo.
    let handle = h.bounds("graph-col-resize-author").center();
    let outside = point(handle.x + px(30.), h.bounds("repo-tab-0").center().y);
    h.drag_points(handle, outside);
    let widest = h.column_width("author");
    assert!((widest - wider - 30.0).abs() < 1.5, "{wider} → {widest}");
    assert_ne!(h.saved_columns(), saved, "se guarda al soltar fuera");
}

#[gpui::test]
fn a_panel_section_is_resized_and_saved(cx: &mut TestAppContext) {
    let repo = forked_repo();
    let mut h = open(cx, &[&repo]);
    let handle = h.bounds("left-section-resize-local").center();
    h.drag_points(handle, handle + point(px(0.), px(60.)));
    let height = h.saved_height("local").expect("se guarda el alto");
    let moved = h.bounds("left-section-resize-local").center().y - handle.y;
    assert!((moved - px(60.)).abs() < px(8.), "se movió {moved:?}");

    // Soltar sobre el grafo también lo guarda.
    let handle = h.bounds("left-section-resize-local").center();
    let graph = h.bounds("graph-row-1").center();
    h.drag_points(handle, point(graph.x, handle.y + px(50.)));
    let taller = h.saved_height("local").unwrap();
    assert!(
        (taller - height - 50.0).abs() < 2.0,
        "{height} → {taller}: se guarda al soltar fuera"
    );
}
