//! Tests de UI de las funciones de productividad: perfiles sin reiniciar,
//! tutorial guiado y las ayudas de IA que proponen cambios (sin red: la
//! respuesta del modelo se inyecta).

#![allow(clippy::unwrap_used)]

extern crate gpui_kit as gpui;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use freekraken_settings::{AppPaths, Settings};
use freekraken_test_support::TestRepo;
use freekraken_workspace::{
    AiTestAction, CommitPlanReview, ProfileHost, ProfileLoader, Profiles, ResolutionReview,
    Services, TutorialStep, Workspace,
};
use gpui::{Entity, TestAppContext, VisualTestContext};

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
    });
}

fn git_env(repo: &TestRepo) -> Vec<(String, String)> {
    repo.isolated_env()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect()
}

fn canonical(path: &std::path::Path) -> PathBuf {
    dunce::canonicalize(path).unwrap()
}

/// Ventana con un workspace y `repo` abierto.
fn open_repo<'a>(
    cx: &'a mut TestAppContext,
    repo: &TestRepo,
    dir: &tempfile::TempDir,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    init(cx);
    let mut services = Services::for_tests(dir.path()).unwrap();
    services.git_env = git_env(repo);
    let (ws, cx) = cx.add_window_view(move |window, cx| {
        Workspace::new(services, Settings::default(), window, cx)
    });
    let path = repo.path().to_path_buf();
    ws.update_in(cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    cx.run_until_parked();
    (ws, cx)
}

// ── IA ───────────────────────────────────────────────────────────────────

#[gpui::test]
fn a_proposed_commit_split_is_reviewed_and_applied(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.write("a.txt", "a2\n");
    repo.write("b.txt", "b\n");
    repo.write("c.txt", "c\n");
    repo.git(&["add", "a.txt", "b.txt"]);
    let dir = tempfile::tempdir().unwrap();
    let (ws, cx) = open_repo(cx, &repo, &dir);

    // Una propuesta que se deja un archivo preparado no se puede aplicar.
    let partial = r#"{"commits":[{"message":"Cambia a","files":["a.txt"]}]}"#;
    ws.update_in(cx, |w, window, cx| {
        w.ai_answer_for_tests(AiTestAction::ComposeCommits, partial, window, cx);
    });
    let review = ws.read_with(cx, |w, _| w.plan_review_for_tests()).unwrap();
    assert!(review.read_with(cx, CommitPlanReview::problem).is_some());
    assert!(!review.update(cx, |r, cx| r.apply(cx)));

    // La buena, envuelta en un bloque de código como suelen responder.
    let plan = "```json\n{\"commits\":[\
        {\"message\":\"Cambia a\",\"files\":[\"a.txt\"]},\
        {\"message\":\"Añade b\",\"files\":[\"b.txt\"]}]}\n```";
    ws.update_in(cx, |w, window, cx| {
        w.ai_answer_for_tests(AiTestAction::ComposeCommits, plan, window, cx);
    });
    let review = ws.read_with(cx, |w, _| w.plan_review_for_tests()).unwrap();
    let groups = review.read_with(cx, CommitPlanReview::groups);
    assert_eq!(groups.len(), 2);
    assert_eq!(review.read_with(cx, CommitPlanReview::problem), None);
    assert!(review.update(cx, |r, cx| r.apply(cx)));
    cx.run_until_parked();

    assert_eq!(
        repo.git(&["log", "--format=%s", "-3"]),
        "Añade b\nCambia a\nBase"
    );
    assert_eq!(
        repo.git(&["show", "--name-only", "--format=", "HEAD"]),
        "b.txt"
    );
    assert_eq!(
        repo.git(&["show", "--name-only", "--format=", "HEAD~1"]),
        "a.txt"
    );
    // Lo que no estaba preparado sigue igual.
    assert_eq!(repo.git(&["status", "--porcelain"]), "?? c.txt");
}

#[gpui::test]
fn a_proposed_conflict_resolution_is_reviewed_before_saving(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "base\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "nuestro\n", "Main");
    repo.checkout("tema");
    repo.commit("a.txt", "suyo\n", "Tema");
    repo.checkout("main");
    let dir = tempfile::tempdir().unwrap();
    let (ws, cx) = open_repo(cx, &repo, &dir);
    ws.update_in(cx, |w, window, cx| {
        w.merge_into_current(
            "tema".into(),
            freekraken_repo_state::MergeMode::Default,
            window,
            cx,
        );
    });
    cx.run_until_parked();
    let active = ws.read_with(cx, |w, _| w.active_repo()).unwrap();
    assert_eq!(
        active.read_with(cx, |r, _| r.snapshot().unwrap().status.conflicted),
        1
    );

    // Una respuesta que conserva marcadores se rechaza sin mostrarla.
    let bad = "<<<<<<< nuestro\nnuestro\n=======\nsuyo\n>>>>>>> suyo\n";
    let conflict = AiTestAction::ResolveConflict("a.txt".into());
    ws.update_in(cx, |w, window, cx| {
        w.ai_answer_for_tests(conflict.clone(), bad, window, cx);
    });
    assert!(
        ws.read_with(cx, |w, _| w.resolution_review_for_tests())
            .is_none()
    );

    ws.update_in(cx, |w, window, cx| {
        w.ai_answer_for_tests(conflict, "```\nnuestro\nsuyo\n```", window, cx);
    });
    let review = ws
        .read_with(cx, |w, _| w.resolution_review_for_tests())
        .unwrap();
    assert_eq!(
        review.read_with(cx, ResolutionReview::text),
        "nuestro\nsuyo\n"
    );
    // Nada se escribe hasta aplicarla.
    assert!(
        std::fs::read_to_string(repo.path().join("a.txt"))
            .unwrap()
            .contains("<<<<<<<")
    );
    assert!(review.update(cx, |r, cx| r.apply(cx)));
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "nuestro\nsuyo\n"
    );
    assert_eq!(
        active.read_with(cx, |r, _| r.snapshot().unwrap().status.conflicted),
        0
    );
}

#[gpui::test]
fn the_stash_takes_the_suggested_message(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    repo.write("a.txt", "cambiado\n");
    let dir = tempfile::tempdir().unwrap();
    let (ws, cx) = open_repo(cx, &repo, &dir);
    ws.update_in(cx, |w, window, cx| {
        w.ai_answer_for_tests(
            AiTestAction::StashMessage,
            "\"Prueba otro texto en a\"\n",
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        repo.git(&["stash", "list", "--format=%s"]),
        "On main: Prueba otro texto en a"
    );
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

// ── Tutorial ─────────────────────────────────────────────────────────────

#[gpui::test]
fn the_tutorial_advances_when_the_step_is_done(cx: &mut TestAppContext) {
    init(cx);
    let identity = TestRepo::new();
    let dir = tempfile::tempdir().unwrap();
    let mut services = Services::for_tests(dir.path()).unwrap();
    services.git_env = git_env(&identity);
    let practice = services.paths.data_dir.join("tutorial");
    let (ws, cx) = cx.add_window_view(move |window, cx| {
        Workspace::new(services, Settings::default(), window, cx)
    });
    ws.update_in(cx, Workspace::open_tutorial);
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(cx, |w, _| w.tutorial_step()),
        Some(TutorialStep::Stage)
    );
    assert_eq!(
        ws.read_with(cx, Workspace::open_repo_paths),
        vec![canonical(&practice)]
    );

    // Preparar notas.txt desde la app pasa al paso del commit.
    ws.update_in(cx, |w, window, cx| {
        w.wip_action(
            vec!["notas.txt".into()],
            freekraken_diff_view::WipAction::Stage,
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(cx, |w, _| w.tutorial_step()),
        Some(TutorialStep::Commit)
    );

    ws.update_in(cx, |w, window, cx| {
        w.set_commit_message("Mi primer commit", "", window, cx);
        w.commit(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(cx, |w, _| w.tutorial_step()),
        Some(TutorialStep::Merge)
    );

    ws.update(cx, Workspace::close_tutorial);
    assert_eq!(ws.read_with(cx, |w, _| w.tutorial_step()), None);
}

// ── Perfiles ─────────────────────────────────────────────────────────────

#[gpui::test]
fn profiles_switch_without_restarting(cx: &mut TestAppContext) {
    init(cx);
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Base");
    let root = tempfile::tempdir().unwrap();
    let paths = AppPaths::under(root.path());

    // Servicios de cada perfil, creados la primera vez y reutilizados
    // después, como hace la app con la base de datos del perfil.
    let cache: Arc<Mutex<HashMap<Option<String>, Services>>> = Arc::default();
    let base = root.path().to_path_buf();
    let env = git_env(&repo);
    let load: ProfileLoader = Arc::new(move |name: Option<&str>| {
        let mut cache = cache.lock().unwrap();
        let services = cache
            .entry(name.map(str::to_owned))
            .or_insert_with(|| {
                let dir = base.join(name.unwrap_or("predeterminado"));
                let mut services = Services::for_tests(&dir).unwrap();
                services.git_env.clone_from(&env);
                services
            })
            .clone();
        let mut settings = Settings::default();
        if name.is_some() {
            settings.appearance.zoom = 1.2;
        }
        Ok((services, settings))
    });
    let (mut services, settings) = load(None).unwrap();
    services.profiles = Some(Profiles {
        root: paths,
        current: None,
        load,
    });
    let (host, cx) = cx.add_window_view(move |window, cx| {
        ProfileHost::new(services, settings, |_, _, _| {}, window, cx)
    });
    let workspace = |cx: &mut VisualTestContext| host.read_with(cx, |h, _| h.workspace().clone());

    let ws = workspace(cx);
    let path = repo.path().to_path_buf();
    ws.update_in(cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    cx.run_until_parked();
    assert_eq!(ws.read_with(cx, |w, _| w.tab_count()), 1);

    // Otro perfil: otro workspace, sin las pestañas ni las preferencias del
    // anterior.
    ws.update(cx, |w, cx| w.switch_profile(Some("trabajo".into()), cx));
    cx.run_until_parked();
    let other = workspace(cx);
    assert_ne!(other.entity_id(), ws.entity_id());
    other.read_with(cx, |w, _| {
        assert_eq!(w.current_profile(), Some("trabajo"));
        assert_eq!(w.tab_count(), 0);
        assert!((w.settings().appearance.zoom - 1.2).abs() < 1e-6);
    });

    // Al volver, la sesión del predeterminado se restaura.
    other.update(cx, |w, cx| w.switch_profile(None, cx));
    cx.run_until_parked();
    let back = workspace(cx);
    back.read_with(cx, |w, cx| {
        assert_eq!(w.current_profile(), None);
        assert_eq!(w.open_repo_paths(cx), vec![canonical(repo.path())]);
        assert!((w.settings().appearance.zoom - 1.0).abs() < 1e-6);
    });
}
