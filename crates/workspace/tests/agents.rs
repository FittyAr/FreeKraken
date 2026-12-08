//! Tests de UI de las sesiones de agentes de código en worktrees
//! (AGENT-01 a AGENT-03).

#![allow(clippy::unwrap_used)]

extern crate gpui_kit as gpui;

use std::path::{Path, PathBuf};

use freekraken_repo_state::TaskMerge;
use freekraken_settings::{AgentTool, Settings};
use freekraken_test_support::TestRepo;
use freekraken_workspace::actions::{NewAgentTask, ToggleAgents, Undo};
use freekraken_workspace::{AgentStatus, NewTask, Services, Workspace};
use gpui::{Entity, TestAppContext, VisualTestContext};

struct Harness<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
    _dir: tempfile::TempDir,
}

/// Ventana con un agente configurado y la identidad de git aislada.
fn open<'a>(cx: &'a mut TestAppContext, repo: &TestRepo) -> Harness<'a> {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::for_tests(dir.path()).unwrap();
    services.git_env = repo
        .isolated_env()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    let mut settings = Settings::default();
    settings.tools.agents = vec![AgentTool {
        name: "Eco".into(),
        command: "echo {task}".into(),
    }];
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

fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap()
}

fn active_path(h: &mut Harness<'_>) -> PathBuf {
    let repo = h.workspace.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    repo.read_with(h.cx, |r, _| canonical(r.path()))
}

#[gpui::test]
fn a_task_runs_an_agent_in_its_worktree_and_is_merged(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Inicio");
    let folders = tempfile::tempdir().unwrap();
    let path = folders.path().join("login");
    let mut h = open(cx, &repo);
    let ws = h.workspace.clone();

    // La vista arranca con la tarjeta del worktree principal.
    h.cx.dispatch_action(ToggleAgents);
    h.cx.run_until_parked();
    ws.read_with(h.cx, |w, _| {
        assert!(w.is_agents_open());
        assert_eq!(w.agent_cards().len(), 1);
        assert!(w.agent_cards()[0].is_main);
    });
    // Sin ventana con raíz de diálogos, el atajo no hace nada.
    h.cx.dispatch_action(NewAgentTask);

    // Crear la tarea con el agente: worktree, pestaña y terminal del agente.
    ws.update_in(h.cx, |w, window, cx| {
        w.create_task(
            NewTask {
                task: "Arreglar login".into(),
                path: Some(path.clone()),
                agent: Some(0),
                ..NewTask::default()
            },
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    assert!(path.join("a.txt").is_file());
    assert_eq!(active_path(&mut h), canonical(&path));
    let (titles, _) = ws.read_with(h.cx, Workspace::terminal_titles);
    assert_eq!(titles, [("Eco".to_owned(), false)]);
    assert_eq!(
        ws.read_with(h.cx, |w, cx| w.agent_status(&path, cx)),
        AgentStatus::Running
    );
    assert_eq!(
        repo.git(&["config", "branch.task/arreglar-login.freekrakenBase"]),
        "main"
    );

    // El agente commitea: la tarjeta lo ve por delante de la base.
    std::fs::write(path.join("b.txt"), "login\n").unwrap();
    repo.git(&["-C", path.to_str().unwrap(), "add", "b.txt"]);
    repo.git(&[
        "-C",
        path.to_str().unwrap(),
        "commit",
        "-qm",
        "Arregla el login",
    ]);
    // (En la app lo recarga el vigilante de archivos; aquí, a mano.)
    let active = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    h.cx.dispatch_action(ToggleAgents);
    active.update(h.cx, freekraken_repo_state::Repository::reload);
    h.cx.run_until_parked();
    let card = ws.read_with(h.cx, |w, _| {
        w.agent_cards()
            .iter()
            .find(|c| !c.is_main)
            .cloned()
            .unwrap()
    });
    assert_eq!(card.task.as_deref(), Some("Arreglar login"));
    assert_eq!(card.branch.as_deref(), Some("task/arreglar-login"));
    assert_eq!(card.ahead_behind, Some((1, 0)));
    assert_eq!(
        card.last_commit.as_ref().unwrap().summary,
        "Arregla el login"
    );
    assert!(card.is_task());

    // Revisar: la vista de comparación muestra la base común contra el
    // árbol de trabajo del worktree.
    std::fs::write(path.join("c.txt"), "sin commitear\n").unwrap();
    ws.update_in(h.cx, |w, window, cx| w.review_task(&path, window, cx));
    h.cx.run_until_parked();
    let worktree_repo = ws.read_with(h.cx, |w, _| w.active_repo()).unwrap();
    let start = repo.head();
    worktree_repo.read_with(h.cx, |r, _| {
        let (base, target) = r.comparison().pair().unwrap();
        assert_eq!(base.to_string(), start);
        assert!(target.is_zero());
    });
    assert!(!ws.read_with(h.cx, |w, _| w.is_agents_open()));

    // Fusionar en un commit: corre desde la pestaña activa (el worktree)
    // y lleva el trabajo a main.
    ws.update(h.cx, Workspace::toggle_agents);
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.merge_task(&path, TaskMerge::Squash, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s", "main"]),
        "Arreglar login (task/arreglar-login)"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join("b.txt")).unwrap(),
        "login\n"
    );

    // Las preferencias muestran el agente para editarlo.
    ws.update(h.cx, Workspace::toggle_preferences);
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| w.is_preferences_open()));
}

#[gpui::test]
fn discarding_a_task_closes_its_tab_and_can_be_undone(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\n", "Inicio");
    let folders = tempfile::tempdir().unwrap();
    let path = folders.path().join("tarea");
    let mut h = open(cx, &repo);
    let ws = h.workspace.clone();
    ws.update_in(h.cx, |w, window, cx| {
        w.create_task(
            NewTask {
                task: "Probar".into(),
                branch: Some("probar ideas".into()),
                path: Some(path.clone()),
                ..NewTask::default()
            },
            window,
            cx,
        );
    });
    h.cx.run_until_parked();
    // Sin agente: solo la pestaña, sin terminal; la rama se arregla sola.
    assert_eq!(active_path(&mut h), canonical(&path));
    assert!(ws.read_with(h.cx, Workspace::terminal_titles).0.is_empty());
    assert_eq!(
        ws.read_with(h.cx, |w, cx| w.agent_status(&path, cx)),
        AgentStatus::None
    );
    assert!(
        repo.git(&["branch", "--list", "probar-ideas"])
            .contains("probar-ideas")
    );

    // Una tarea sin nombre o en una carpeta que existe no se crea.
    ws.update_in(h.cx, |w, window, cx| {
        w.create_task(
            NewTask {
                task: "Otra".into(),
                path: Some(path.clone()),
                ..NewTask::default()
            },
            window,
            cx,
        );
        w.create_task(NewTask::default(), window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 2);

    std::fs::write(path.join("nuevo.txt"), "a medias\n").unwrap();
    // Una salida de compilación ignorada: se pide guardarla también.
    std::fs::create_dir_all(path.join("salida")).unwrap();
    std::fs::write(path.join("salida/app.bin"), "binario\n").unwrap();
    let exclude = repo.path().join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "salida/\n").unwrap();
    h.cx.dispatch_action(ToggleAgents);
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.discard_task(&path, true, window, cx);
    });
    h.cx.run_until_parked();
    assert!(!path.exists());
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), 1);
    assert_eq!(active_path(&mut h), canonical(repo.path()));

    // Deshacer en el repo principal recupera el worktree y sus cambios.
    h.cx.dispatch_action(Undo);
    h.cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(path.join("nuevo.txt")).unwrap(),
        "a medias\n"
    );
    assert_eq!(
        std::fs::read_to_string(path.join("salida/app.bin")).unwrap(),
        "binario\n"
    );
    assert_eq!(
        repo.git(&["config", "branch.probar-ideas.freekrakenTask"]),
        "Probar"
    );

    // Deshacer también la creación: el worktree desaparece y, si estaba
    // abierto en una pestaña, esta se cierra.
    let reopened = path.clone();
    ws.update_in(h.cx, |w, window, cx| {
        w.open_worktree(&reopened, None, window, cx);
    });
    h.cx.run_until_parked();
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), 2);
    ws.update_in(h.cx, |w, window, cx| w.activate_tab_at(0, window, cx));
    h.cx.dispatch_action(Undo);
    h.cx.run_until_parked();
    assert!(!path.exists());
    assert_eq!(ws.read_with(h.cx, |w, _| w.tab_count()), 1);
}
