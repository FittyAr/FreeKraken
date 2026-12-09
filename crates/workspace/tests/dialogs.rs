//! Tests de los diálogos de la ventana principal. Necesitan la raíz de
//! gpui-kit (`Root`), que es la que dibuja y gestiona los diálogos.

#![allow(clippy::unwrap_used)]

extern crate gpui_kit as gpui;

use freekraken_settings::Settings;
use freekraken_test_support::TestRepo;
use freekraken_workspace::actions::NewBranch;
use freekraken_workspace::{AskpassRequests, Services, Workspace};
use gpui::base::Root;
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};

struct Harness<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
    services: Services,
    _dir: tempfile::TempDir,
}

/// Ventana con `Root` alrededor del `Workspace`, como en la app real.
fn open_rooted<'a>(cx: &'a mut TestAppContext, repo: &TestRepo) -> Harness<'a> {
    open_rooted_with(cx, repo, None, Settings::default())
}

fn open_rooted_with<'a>(
    cx: &'a mut TestAppContext,
    repo: &TestRepo,
    askpass: Option<AskpassRequests>,
    settings: Settings,
) -> Harness<'a> {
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
    services.askpass = askpass;
    let kept = services.clone();
    let mut workspace = None;
    let window = cx.add_window(|window, cx| {
        let ws = cx.new(|cx| Workspace::new(services, settings, window, cx));
        workspace = Some(ws.clone());
        Root::new(ws, window, cx)
    });
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.run_until_parked();
    Harness {
        workspace: workspace.unwrap(),
        cx,
        services: kept,
        _dir: dir,
    }
}

fn branches(repo: &TestRepo) -> Vec<String> {
    repo.git(&["branch", "--format=%(refname:short)"])
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Intro en el campo del diálogo acepta sin volver a entrar en el
/// `Workspace` que emite el evento (antes era un panic). Con un diff en el
/// centro no se ve el grafo: el nombre se pide en el diálogo.
#[gpui::test]
fn enter_in_a_prompt_accepts_it(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("README.md", "# demo\n", "Primer commit");
    repo.write("README.md", "# otra\n");
    let h = open_rooted(cx, &repo);
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();
    ws.update_in(h.cx, |w, window, cx| {
        w.open_wip_diff(
            "README.md".into(),
            freekraken_git::WipSide::Unstaged,
            window,
            cx,
        );
    });
    h.cx.run_until_parked();

    h.cx.dispatch_action(NewBranch);
    h.cx.run_until_parked();
    h.cx.simulate_input("con-enter");
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();

    assert!(branches(&repo).contains(&"con-enter".to_owned()));
    assert_eq!(repo.git(&["branch", "--show-current"]), "con-enter");
}

/// Intro en la pregunta de credenciales envía lo escrito (antes el diálogo
/// se cerraba primero y git recibía «sin respuesta»).
#[gpui::test]
fn enter_answers_a_credentials_prompt(cx: &mut TestAppContext) {
    use freekraken_askpass::{PromptKind, Request};

    let repo = TestRepo::new();
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let h = open_rooted_with(
        cx,
        &repo,
        Some(AskpassRequests::new(rx)),
        Settings::default(),
    );
    let (request, reply) = Request::detached("Username for 'http://host': ", PromptKind::Text);
    tx.unbounded_send(request).unwrap();
    h.cx.run_until_parked();

    h.cx.simulate_input("tester");
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();

    assert_eq!(reply.try_recv().unwrap(), Some("tester".to_owned()));

    // La misma pregunta se responde sola durante la sesión.
    let (request, reply) = Request::detached("Username for 'http://host': ", PromptKind::Text);
    tx.unbounded_send(request).unwrap();
    h.cx.run_until_parked();
    assert_eq!(reply.try_recv().unwrap(), Some("tester".to_owned()));
}

/// Las preguntas de HTTPS de un servidor con cuenta se responden con su
/// token, aunque el remoto use otro puerto.
#[gpui::test]
fn the_account_token_answers_https_prompts(cx: &mut TestAppContext) {
    use freekraken_askpass::{PromptKind, Request};
    use freekraken_hosting::{Account, ProviderKind};

    let repo = TestRepo::new();
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let h = open_rooted_with(
        cx,
        &repo,
        Some(AskpassRequests::new(rx)),
        Settings::default(),
    );
    freekraken_db::accounts::add(&h.services.db, "gitea", "git.casa.test:3000", "ana", None)
        .unwrap();
    let account = Account {
        kind: ProviderKind::Gitea,
        host: "git.casa.test:3000".into(),
        username: "ana".into(),
        api_base: None,
    };
    h.services.tokens.set(&account, "t0k3n").unwrap();
    h.workspace.update(h.cx, Workspace::reload_accounts);

    let ask = |prompt: &str, h: &mut Harness<'_>| {
        let (request, reply) = Request::detached(prompt, PromptKind::Secret);
        tx.unbounded_send(request).unwrap();
        h.cx.run_until_parked();
        reply.try_recv().unwrap()
    };
    let mut h = h;
    assert_eq!(
        ask("Username for 'http://git.casa.test:3300': ", &mut h),
        Some("ana".to_owned())
    );
    assert_eq!(
        ask("Password for 'http://ana@git.casa.test:3300': ", &mut h),
        Some("t0k3n".to_owned())
    );
}

/// Lo escrito en la bienvenida se guarda aunque se salga por uno de sus
/// atajos (aquí, elegir tema) en vez de por «Empezar».
#[gpui::test]
fn the_welcome_identity_is_kept_when_leaving_through_a_shortcut(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    let global = repo.path().join("global.gitconfig");
    std::fs::write(&global, "").unwrap();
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
        .filter(|(k, _)| k != "GIT_CONFIG_GLOBAL")
        .chain([("GIT_CONFIG_GLOBAL".to_owned(), global.display().to_string())])
        .collect();
    let mut workspace = None;
    let window = cx.add_window(|window, cx| {
        let ws = cx.new(|cx| Workspace::new(services, Settings::default(), window, cx));
        workspace = Some(ws.clone());
        Root::new(ws, window, cx)
    });
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    let ws = workspace.unwrap();
    ws.update_in(cx, Workspace::open_welcome);
    cx.run_until_parked();

    for (field, value) in [
        ("welcome-name", "Ana Nueva"),
        ("welcome-email", "ana@nueva.test"),
    ] {
        let bounds = cx.debug_bounds(field).unwrap();
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.simulate_input(value);
    }
    let theme = cx.debug_bounds("welcome-theme").unwrap();
    cx.simulate_click(theme.center(), gpui::Modifiers::none());
    cx.run_until_parked();

    let config = std::fs::read_to_string(&global).unwrap();
    assert!(config.contains("Ana Nueva"), "{config}");
    assert!(config.contains("ana@nueva.test"), "{config}");
}

/// Generar el mensaje con IA pregunta antes de sustituir uno escrito, y la
/// petición en curso se puede detener: su respuesta se descarta.
#[gpui::test]
fn ai_messages_ask_before_replacing_and_can_be_stopped(cx: &mut TestAppContext) {
    use freekraken_workspace::actions::GenerateCommitMessage;
    use gpui::Window;
    use gpui::component::WindowExt as _;

    let repo = TestRepo::new();
    repo.commit("README.md", "# demo\n", "Primer commit");
    std::fs::write(repo.path().join("README.md"), "# demo\nmás\n").unwrap();
    repo.git(&["add", "README.md"]);
    let mut settings = Settings::default();
    settings.ai.enabled = true;
    settings.ai.acknowledged = true;
    let h = open_rooted_with(cx, &repo, None, settings);
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
    h.cx.run_until_parked();

    // Con un mensaje escrito, primero se pregunta: no se pide nada aún.
    ws.update_in(h.cx, |w, window, cx| {
        w.set_commit_message("Mío", "", window, cx);
    });
    h.cx.dispatch_action(GenerateCommitMessage);
    h.cx.run_until_parked();
    assert!(!ws.read_with(h.cx, |w, _| w.is_ai_busy()));
    assert!(h.cx.update(Window::has_active_dialog));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.cx.update(Window::has_active_dialog));

    // Sin mensaje, se pide al momento. Detenerla descarta la respuesta (aquí,
    // que falta la clave: no se abre su diálogo). Se detiene en el mismo paso
    // en que se pide, porque `dispatch_action` espera a que todo acabe.
    ws.update_in(h.cx, |w, window, cx| {
        w.set_commit_message("", "", window, cx);
        w.generate_commit_message(window, cx);
        assert!(w.is_ai_busy());
        w.stop_ai(cx);
        assert!(!w.is_ai_busy());
    });
    h.cx.run_until_parked();
    assert!(!h.cx.update(Window::has_active_dialog));
    assert!(!ws.read_with(h.cx, |w, _| w.is_ai_busy()));
}
