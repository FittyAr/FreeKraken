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
    AiTestAction, CommitPlanReview, ProfileHost, ProfileLoader, Profiles, Services, TutorialStep,
    Workspace,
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
fn a_commit_split_can_place_hunks_of_one_file_in_different_commits(cx: &mut TestAppContext) {
    use freekraken_workspace::PlanItem;

    let repo = TestRepo::new();
    let lines: Vec<String> = (1..=20).map(|n| n.to_string()).collect();
    repo.commit("a.txt", &(lines.join("\n") + "\n"), "Base");
    let mut changed = lines.clone();
    changed[1] = "dos".into();
    changed[18] = "diecinueve".into();
    repo.write("a.txt", &(changed.join("\n") + "\n"));
    repo.write("b.txt", "b\n");
    repo.git(&["add", "a.txt", "b.txt"]);
    let dir = tempfile::tempdir().unwrap();
    let (ws, cx) = open_repo(cx, &repo, &dir);

    let plan = r#"{"commits":[
        {"message":"Arriba","hunks":["a.txt#1"]},
        {"message":"Abajo y b","files":["b.txt"],"hunks":["a.txt#2"]}]}"#;
    ws.update_in(cx, |w, window, cx| {
        w.ai_answer_for_tests(AiTestAction::ComposeCommits, plan, window, cx);
    });
    let review = ws.read_with(cx, |w, _| w.plan_review_for_tests()).unwrap();
    assert_eq!(review.read_with(cx, CommitPlanReview::problem), None);
    // b.txt pasa al primer commit con las flechas.
    let items = review.read_with(cx, |r, _| r.items());
    assert_eq!(items[1][0], PlanItem::File("b.txt".into()));
    review.update(cx, |r, cx| r.move_item(1, 0, -1, cx));
    assert_eq!(
        review.read_with(cx, |r, _| r.items())[0][1],
        PlanItem::File("b.txt".into())
    );
    assert!(review.update(cx, |r, cx| r.apply(cx)));
    cx.run_until_parked();

    assert_eq!(
        repo.git(&["log", "--format=%s", "-3"]),
        "Abajo y b\nArriba\nBase"
    );
    let first = repo.git(&["show", "HEAD~1:a.txt"]);
    assert!(first.contains("dos") && !first.contains("diecinueve"));
    assert_eq!(
        repo.git(&["show", "--name-only", "--format=", "HEAD~1"]),
        "a.txt\nb.txt"
    );
    assert_eq!(repo.git(&["show", "HEAD:a.txt"]), changed.join("\n"));
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

#[gpui::test]
fn conflict_proposals_are_accepted_or_rejected_block_by_block(cx: &mut TestAppContext) {
    use freekraken_diff_view::{SuggestionConfidence, SuggestionState};

    let repo = TestRepo::new();
    repo.commit("a.txt", "uno\nbase\ndos\nbase2\ntres\n", "Base");
    repo.branch("tema");
    repo.commit("a.txt", "uno\nA\ndos\nA2\ntres\n", "Main");
    repo.checkout("tema");
    repo.commit("a.txt", "uno\nB\ndos\nB2\ntres\n", "Tema");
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
    let conflict = AiTestAction::ResolveConflict("a.txt".into());

    // Una respuesta con otro número de bloques no llega a la herramienta.
    let one = r#"{"conflicts": [{"resolution": "A\n", "explanation": "x", "confidence": "high"}]}"#;
    ws.update_in(cx, |w, window, cx| {
        w.ai_answer_for_tests(conflict.clone(), one, window, cx);
    });
    cx.run_until_parked();
    let tool = ws.read_with(cx, |w, _| w.active_conflict_view()).unwrap();
    assert!(tool.read_with(cx, |t, _| t.suggestions().is_empty()));

    // La propuesta abre el archivo en la herramienta con una por bloque.
    let answer = r#"```json
{"conflicts": [
  {"resolution": "A\nB\n", "explanation": "Conserva las dos líneas.", "confidence": "high"},
  {"resolution": "AB2\n", "explanation": "Mezcla dudosa.", "confidence": "low"}
]}
```"#;
    ws.update_in(cx, |w, window, cx| {
        w.ai_answer_for_tests(conflict, answer, window, cx);
    });
    cx.run_until_parked();
    tool.update(cx, |tool, cx| {
        assert_eq!(tool.path(), Some(&std::path::PathBuf::from("a.txt")));
        let suggestions = tool.suggestions();
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[0].0.explanation, "Conserva las dos líneas.");
        assert_eq!(suggestions[1].0.confidence, SuggestionConfidence::Low);
        // Nada cambia hasta aceptar.
        assert_eq!(tool.counts(cx), (0, 2));
        tool.accept_suggestion(0, cx);
        tool.reject_suggestion(1, cx);
        assert_eq!(tool.suggestions()[0].1, SuggestionState::Accepted);
        assert_eq!(tool.suggestions()[1].1, SuggestionState::Rejected);
        // El segundo bloque, rechazado, sigue con marcas.
        assert_eq!(tool.counts(cx), (1, 2));
        assert_eq!(tool.resolved_text(cx), None);
        tool.resolve_block(1, freekraken_git::ConflictPick::Theirs, cx);
        assert_eq!(
            tool.resolved_text(cx).as_deref(),
            Some("uno\nA\nB\ndos\nB2\ntres\n")
        );
        // Rechazar una aceptada deja el bloque sin decidir.
        tool.reject_suggestion(0, cx);
        assert_eq!(tool.counts(cx), (1, 2));
        tool.accept_all_suggestions(cx);
        assert_eq!(tool.counts(cx), (1, 2));
        tool.accept_suggestion(0, cx);
        assert_eq!(
            tool.resolved_text(cx).as_deref(),
            Some("uno\nA\nB\ndos\nB2\ntres\n")
        );
    });
    // Nada se escribe hasta guardar.
    assert!(
        std::fs::read_to_string(repo.path().join("a.txt"))
            .unwrap()
            .contains("<<<<<<<")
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

    // Al volver (desde la paleta: «Cambiar a perfil Predeterminado»), la
    // sesión del predeterminado se restaura.
    let command = freekraken_i18n::t_with(
        "palette.switch_to_profile",
        &[("profile", &freekraken_i18n::t("profiles.default"))],
    );
    other.update_in(cx, |w, window, cx| {
        w.toggle_palette(freekraken_workspace::PaletteMode::Commands, window, cx);
    });
    cx.run_until_parked();
    other.update_in(cx, |w, window, cx| {
        w.set_palette_query(&command, window, cx);
    });
    cx.run_until_parked();
    let labels = other.read_with(cx, |w, _| w.palette_labels());
    assert_eq!(labels[0], command);
    assert!(
        !labels
            .iter()
            .any(|l| l.ends_with("trabajo") && l != &command)
    );
    other.update_in(cx, |w, window, cx| w.confirm_palette(0, window, cx));
    cx.run_until_parked();
    let back = workspace(cx);
    back.read_with(cx, |w, cx| {
        assert_eq!(w.current_profile(), None);
        assert_eq!(w.open_repo_paths(cx), vec![canonical(repo.path())]);
        assert!((w.settings().appearance.zoom - 1.0).abs() < 1e-6);
    });
}

// ── Tags ─────────────────────────────────────────────────────────────────

/// El diálogo de tag nuevo propone el siguiente según los tags de versión.
#[gpui::test]
fn the_next_tag_is_suggested_from_the_version_tags(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("a.txt", "a\n", "Primero");
    let dir = tempfile::tempdir().unwrap();
    let (ws, cx) = open_repo(cx, &repo, &dir);
    assert_eq!(ws.read_with(cx, Workspace::next_tag_suggestion), None);

    repo.git(&["tag", "v1.0.0"]);
    repo.commit("a.txt", "b\n", "Segundo");
    repo.git(&["tag", "-a", "v1.2.0", "-m", "Versión 1.2"]);
    repo.git(&["tag", "borrador"]);
    let active = ws.read_with(cx, |w, _| w.active_repo()).unwrap();
    active.update(cx, freekraken_repo_state::Repository::reload);
    cx.run_until_parked();
    let next = ws.read_with(cx, Workspace::next_tag_suggestion).unwrap();
    assert_eq!(next.latest, "v1.2.0");
    assert_eq!(next.patch, "v1.2.1");
    assert_eq!(next.minor, "v1.3.0");
    assert_eq!(next.major, "v2.0.0");
}
