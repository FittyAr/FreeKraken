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
    open_rooted_with(cx, repo, None)
}

fn open_rooted_with<'a>(
    cx: &'a mut TestAppContext,
    repo: &TestRepo,
    askpass: Option<AskpassRequests>,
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
        let ws = cx.new(|cx| Workspace::new(services, Settings::default(), window, cx));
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
/// `Workspace` que emite el evento (antes era un panic).
#[gpui::test]
fn enter_in_a_prompt_accepts_it(cx: &mut TestAppContext) {
    let repo = TestRepo::new();
    repo.commit("README.md", "# demo\n", "Primer commit");
    let h = open_rooted(cx, &repo);
    let ws = h.workspace.clone();
    let path = repo.path().to_path_buf();
    ws.update_in(h.cx, |w, window, cx| w.open_paths(vec![path], window, cx));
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
    let h = open_rooted_with(cx, &repo, Some(AskpassRequests::new(rx)));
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
    let h = open_rooted_with(cx, &repo, Some(AskpassRequests::new(rx)));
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
