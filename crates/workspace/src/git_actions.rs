//! Acciones Git de la barra de herramientas y la paleta: deshacer, rehacer,
//! fetch, pull, push, ramas y stash (Fase 2).

use std::fmt::Write as _;
use std::rc::Rc;

use freekraken_git::RefsSnapshot;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, PullMode, PushOptions, RepoSnapshot};
use freekraken_settings::PullStrategy;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
};

use crate::Workspace;
use crate::actions::{Fetch, NewBranch, PopStash, Pull, Push, Redo, StashChanges, Undo};

/// Credenciales de git (HTTPS y passphrases de ssh) durante la sesión.
#[derive(Default)]
pub(crate) struct GitCredentials {
    /// Respuestas que el usuario pidió recordar, por pregunta.
    remembered: std::collections::HashMap<String, String>,
    /// Preguntas respondidas desde la última operación de red.
    answered: Vec<String>,
    /// Preguntas cuya respuesta automática no sirvió: se hacen al usuario.
    rejected: std::collections::HashSet<String>,
    /// Respuestas que el usuario pidió guardar en el llavero: se guardan
    /// cuando la operación sale bien, para no guardar una contraseña mala.
    to_save: Vec<(String, String)>,
    /// Preguntas respondidas desde el llavero en esta operación.
    from_keyring: Vec<String>,
    /// Servidores cuyo certificado concreto se acepta en esta sesión, con
    /// su clave pública fijada (`sha256//…`).
    pub(crate) trusted_servers: Vec<(String, String)>,
    /// Configuración de red que muestran las preferencias.
    pub(crate) connection: crate::connection::ConnectionInfo,
}

impl GitCredentials {
    /// Al terminar una operación de red: si salió bien, guarda en el
    /// llavero lo que el usuario pidió. Si falló por autenticación, lo
    /// recordado deja de usarse (y se borra del llavero) y el token de la
    /// cuenta deja de ofrecerse para esas preguntas, así el usuario puede
    /// corregirlo.
    /// Git avisó (por el credential helper) de que el servidor rechazó la
    /// respuesta a `key`: deja de usarse y se borra del llavero.
    pub(crate) fn reject(&mut self, key: &str, saved: &freekraken_askpass::SavedCredentials) {
        if self.remembered.remove(key).is_none() {
            self.rejected.insert(key.to_owned());
        }
        self.answered.retain(|k| k != key);
        self.from_keyring.retain(|k| k != key);
        self.to_save.retain(|(k, _)| k != key);
        if let Err(err) = saved.forget(key) {
            tracing::warn!(%err, "no se pudo actualizar el llavero");
        }
    }

    pub(crate) fn operation_finished(
        &mut self,
        auth_failed: bool,
        saved: &freekraken_askpass::SavedCredentials,
    ) {
        for key in std::mem::take(&mut self.answered) {
            if auth_failed && self.remembered.remove(&key).is_none() {
                self.rejected.insert(key);
            }
        }
        let to_save = std::mem::take(&mut self.to_save);
        let from_keyring = std::mem::take(&mut self.from_keyring);
        let result = if auth_failed {
            from_keyring.iter().try_for_each(|key| saved.forget(key))
        } else {
            to_save
                .iter()
                .try_for_each(|(key, answer)| saved.save(key, answer))
        };
        if let Err(err) = result {
            tracing::warn!(%err, "no se pudo actualizar el llavero");
        }
    }
}

/// El error de git parece de autenticación (en cualquier idioma de git).
pub(crate) fn is_auth_error(error: &str) -> bool {
    let lower = error.to_lowercase();
    ["auth", "401", "403", "credential", "password", "publickey"]
        .iter()
        .any(|word| lower.contains(word))
}

/// Lo que se hace con el texto de un diálogo de una línea.
pub(crate) type Submit = Rc<dyn Fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>)>;

/// Lo que se hace con los textos de un diálogo de varios campos.
pub(crate) type SubmitMany =
    Rc<dyn Fn(&mut Workspace, Vec<String>, &mut Window, &mut Context<Workspace>)>;

/// Opciones de push de la rama actual.
pub(crate) fn push_options(refs: &RefsSnapshot) -> Result<PushOptions, String> {
    let Some(branch) = refs.head.branch_name() else {
        return Err(t("ops.push_detached"));
    };
    push_branch_options(refs, branch)
}

/// Opciones de push de `branch`: a su upstream o, si no tiene, al remoto
/// `origin` (o el primero) creando el upstream.
pub(crate) fn push_branch_options(
    refs: &RefsSnapshot,
    branch: &str,
) -> Result<PushOptions, String> {
    let upstream = refs
        .branches
        .iter()
        .find(|b| b.name == branch)
        .and_then(|b| b.upstream.as_deref());
    if let Some(upstream) = upstream
        && let Some(remote) = refs
            .remotes
            .iter()
            .map(|r| r.name.as_str())
            .filter(|r| {
                upstream
                    .strip_prefix(r)
                    .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|r| r.len())
    {
        return Ok(PushOptions {
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            remote_branch: Some(upstream[remote.len() + 1..].to_owned()),
            set_upstream: false,
            force_with_lease: false,
            follow_tags: false,
        });
    }
    let remote = refs
        .remotes
        .iter()
        .find(|r| r.name == "origin")
        .or_else(|| refs.remotes.first())
        .ok_or_else(|| t("ops.no_remote"))?;
    Ok(PushOptions {
        remote: remote.name.clone(),
        branch: branch.to_owned(),
        remote_branch: None,
        set_upstream: true,
        force_with_lease: false,
        follow_tags: false,
    })
}

pub(crate) fn pull_mode(strategy: PullStrategy) -> PullMode {
    match strategy {
        PullStrategy::FastForwardOrMerge => PullMode::Merge,
        PullStrategy::FastForwardOnly => PullMode::FastForwardOnly,
        PullStrategy::Rebase => PullMode::Rebase,
    }
}

impl Workspace {
    pub(crate) fn active_snapshot(&self, cx: &App) -> Option<std::sync::Arc<RepoSnapshot>> {
        self.active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
    }

    pub(crate) fn on_undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.jj_undo(window, cx) {
            return;
        }
        if let Some(tab) = self.active_tab() {
            tab.repo.update(cx, freekraken_repo_state::Repository::undo);
        }
    }

    pub(crate) fn on_redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.jj_redo(window, cx) {
            return;
        }
        if let Some(tab) = self.active_tab() {
            tab.repo.update(cx, freekraken_repo_state::Repository::redo);
        }
    }

    pub(crate) fn on_fetch(&mut self, _: &Fetch, _: &mut Window, cx: &mut Context<Self>) {
        self.run_operation(Operation::Fetch { remote: None }, cx);
    }

    pub(crate) fn on_pull(&mut self, _: &Pull, _: &mut Window, cx: &mut Context<Self>) {
        let mode = pull_mode(self.settings.git.pull);
        self.run_operation(Operation::Pull(mode), cx);
    }

    pub(crate) fn on_push(&mut self, _: &Push, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.active_snapshot(cx) else {
            return;
        };
        match push_options(&snapshot.refs) {
            Ok(mut options) => {
                options.follow_tags = self.settings.git.follow_tags;
                self.run_operation(Operation::Push(options), cx);
            }
            Err(err) => crate::view::notify_error(window, err, cx),
        }
    }

    pub(crate) fn on_stash(&mut self, _: &StashChanges, _: &mut Window, cx: &mut Context<Self>) {
        self.stash_changes(cx);
    }

    /// Stash de todos los cambios. Si la caja de commit tiene un resumen
    /// escrito, el stash se llama así (STASH-01).
    pub fn stash_changes(&mut self, cx: &mut Context<Self>) {
        let message = self
            .active_tab()
            .and_then(|tab| tab.commit.written_summary(cx));
        self.run_operation(
            Operation::StashPush {
                message,
                include_untracked: true,
                paths: Vec::new(),
            },
            cx,
        );
    }

    /// Stash solo de lo preparado: los archivos, bloques o líneas que se
    /// stagearon (STASH-02). Usa el resumen de la caja como nombre.
    pub fn stash_staged(&mut self, cx: &mut Context<Self>) {
        let message = self
            .active_tab()
            .and_then(|tab| tab.commit.written_summary(cx));
        self.run_operation(Operation::StashStaged { message }, cx);
    }

    pub(crate) fn on_pop_stash(&mut self, _: &PopStash, _: &mut Window, cx: &mut Context<Self>) {
        let has_stash = self
            .active_snapshot(cx)
            .is_some_and(|s| !s.refs.stashes.is_empty());
        if has_stash {
            self.run_operation(Operation::StashPop(0), cx);
        }
    }

    pub(crate) fn on_new_branch(
        &mut self,
        _: &NewBranch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self.branch_start(cx);
        self.prompt_new_branch(start, "", window, cx);
    }

    /// Commit desde el que nace una rama nueva: el seleccionado o HEAD.
    pub(crate) fn branch_start(&self, cx: &App) -> String {
        self.active_tab()
            .and_then(|tab| match tab.repo.read(cx).selected() {
                Some(freekraken_repo_state::NodeId::Commit(oid)) => Some(oid.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "HEAD".to_owned())
    }

    /// Crea la rama `name` en `start` y cambia a ella.
    pub fn create_branch(&mut self, name: &str, start: &str, cx: &mut Context<Self>) {
        let name = freekraken_git::sanitize_branch_name(name);
        if name.is_empty() {
            return;
        }
        self.run_operation(
            Operation::CreateBranch {
                name,
                start: start.to_owned(),
                checkout: true,
            },
            cx,
        );
    }

    /// Diálogo con un campo de texto. En ventanas sin la raíz de gpui-kit
    /// (tests) no hace nada.
    pub(crate) fn prompt_text(
        &mut self,
        title: String,
        placeholder: String,
        initial: String,
        submit: Submit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_fields(
            title,
            vec![(placeholder, initial)],
            Rc::new(move |this, mut values, window, cx| {
                let value = values.pop().unwrap_or_default();
                submit(this, value, window, cx);
            }),
            window,
            cx,
        );
    }

    /// Diálogo con varios campos de texto (marcador y valor inicial de
    /// cada uno). Intro en cualquiera de ellos acepta.
    pub(crate) fn prompt_fields(
        &mut self,
        title: String,
        fields: Vec<(String, String)>,
        submit: SubmitMany,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        // Con varios campos ya rellenos, el texto de ayuda no se ve: cada
        // campo lleva entonces su nombre encima.
        let labels: Vec<gpui::SharedString> =
            if fields.len() > 1 && fields.iter().any(|(_, initial)| !initial.is_empty()) {
                fields
                    .iter()
                    .map(|(placeholder, _)| placeholder.clone().into())
                    .collect()
            } else {
                Vec::new()
            };
        let inputs: Vec<Entity<InputState>> = fields
            .into_iter()
            .map(|(placeholder, initial)| {
                cx.new(|cx| {
                    let mut state = InputState::new(window, cx).placeholder(placeholder);
                    state.set_value(initial, window, cx);
                    state
                })
            })
            .collect();
        let this = cx.entity().downgrade();
        // Acepta sin cerrar el diálogo. Intro llega como la acción
        // `Confirm` del diálogo (`on_ok`), fuera de cualquier actualización
        // del `Workspace`; el botón «Aceptar» cierra a mano.
        let run = {
            let inputs = inputs.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let values = inputs
                    .iter()
                    .map(|input| input.read(cx).value().to_string())
                    .collect();
                let submit = submit.clone();
                let _ = this.update(cx, |this, cx| submit(this, values, window, cx));
            })
        };
        self.prompt_subscriptions = Vec::new();
        let focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus.replace(false)
                && let Some(first) = inputs.first()
            {
                let handle = gpui::Focusable::focus_handle(first.read(cx), cx);
                window.focus(&handle, cx);
            }
            let on_ok = {
                let run = run.clone();
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                    run(window, cx);
                    true
                }
            };
            let run = run.clone();
            dialog
                .title(title.clone())
                .w(gpui::px(420.))
                .on_ok(on_ok)
                .child(
                    gpui::component::v_flex()
                        .gap_2()
                        .children(inputs.iter().enumerate().map(|(ix, input)| {
                            gpui::component::v_flex()
                                .gap_1()
                                .children(labels.get(ix).map(|label| {
                                    gpui::div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(label.clone())
                                }))
                                .child(Input::new(input))
                        })),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("prompt-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("prompt-ok")
                                .primary()
                                .label(t("wip.confirm"))
                                .on_click(move |_, window, cx| {
                                    run(window, cx);
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    /// Muestra en la ventana las preguntas de credenciales de git y ssh.
    #[allow(
        clippy::unused_self,
        reason = "método de la vista por coherencia con el resto"
    )]
    pub(crate) fn listen_askpass(
        &mut self,
        mut requests: futures::channel::mpsc::UnboundedReceiver<freekraken_askpass::Request>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(request) = requests.next().await {
                let shown = this.update_in(cx, |this, window, cx| {
                    this.show_askpass(request, window, cx);
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Hay operaciones en marcha y todas son de fondo: una pregunta de
    /// credenciales ahora viene de una de ellas.
    pub(crate) fn only_background_running(&self, cx: &App) -> bool {
        let mut running = self
            .tabs
            .iter()
            .filter(|tab| tab.repo.read(cx).running().is_some())
            .peekable();
        running.peek().is_some()
            && running.all(|tab| self.background_ops.contains(&tab.repo.entity_id()))
    }

    /// Respuesta sin preguntar: lo recordado en la sesión, lo guardado en
    /// el llavero o el token de la cuenta del proveedor de ese servidor.
    fn automatic_answer(&mut self, prompt: &str) -> Option<String> {
        let credentials = &mut self.credentials;
        if credentials.rejected.contains(prompt) {
            return None;
        }
        if let Some(answer) = credentials.remembered.get(prompt) {
            return Some(answer.clone());
        }
        if let Some(answer) = self.services.git_credentials.get(prompt) {
            credentials.from_keyring.push(prompt.to_owned());
            return Some(answer);
        }
        let parsed = freekraken_hosting::GitPrompt::parse(prompt)?;
        let host = freekraken_hosting::hostname(parsed.host());
        self.hosting
            .accounts
            .iter()
            .filter(|(_, account)| account.serves_host(host))
            .find_map(|(_, account)| {
                let token = self.services.tokens.get(account).ok()?;
                account.answer_git_prompt(&parsed, &token)
            })
    }

    #[allow(clippy::too_many_lines, reason = "diálogo declarativo")]
    pub(crate) fn show_askpass(
        &mut self,
        request: freekraken_askpass::Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use freekraken_askpass::PromptKind;

        let key = request.prompt.trim().to_owned();
        // Consultas del credential helper propio (AUTH-01): nunca abren un
        // diálogo.
        match request.purpose {
            freekraken_askpass::Purpose::Lookup => {
                let answer = self.automatic_answer(&key);
                if answer.is_some() {
                    self.credentials.answered.push(key);
                }
                request.answer(answer);
                return;
            }
            freekraken_askpass::Purpose::Reject => {
                self.credentials
                    .reject(&key, &self.services.git_credentials);
                request.answer(None);
                return;
            }
            freekraken_askpass::Purpose::Ask => {}
        }
        if let Some(answer) = self.automatic_answer(&key) {
            self.credentials.answered.push(key);
            request.answer(Some(answer));
            return;
        }
        // Las operaciones de fondo (fetch automático) nunca preguntan: sin
        // respuesta guardada, fallan en silencio y quedan en el log.
        if window.root::<gpui::base::Root>().flatten().is_none() || self.only_background_running(cx)
        {
            tracing::debug!("pregunta de credenciales sin diálogo (operación de fondo)");
            request.answer(None);
            return;
        }
        let kind = request.kind;
        // Las preguntas de HTTPS y las passphrases se pueden recordar
        // durante la sesión; las de HTTPS se muestran traducidas en vez del
        // texto en inglés de git.
        let parsed = freekraken_hosting::GitPrompt::parse(&key);
        let saved_kind = freekraken_askpass::SavedKind::of(&key);
        let can_remember = kind != PromptKind::Confirm && saved_kind.is_some();
        // Guardarlas en el llavero se ofrece si git no tiene ya un credential
        // helper que lo haga (las passphrases, siempre).
        let can_save = can_remember
            && saved_kind.as_ref().is_some_and(|saved| {
                // Sin contar el helper propio, que solo reenvía a la app.
                saved.https_url().is_none_or(|url| {
                    !self.settings.git.credential_manager
                        && self
                            .git_for_config(cx)
                            .without_env("GIT_CONFIG_COUNT")
                            .credential_helper(&url)
                            .is_none_or(|helper| freekraken_askpass::helper::is_own_helper(&helper))
                })
            });
        let save = Rc::new(std::cell::Cell::new(false));
        let prompt = match &parsed {
            Some(freekraken_hosting::GitPrompt::Password { host, user }) => {
                t_with("askpass.password", &[("host", host), ("user", user)])
            }
            // Una contraseña pedida sin usuario en la URL.
            Some(other) if kind == PromptKind::Secret => {
                t_with("askpass.password_host", &[("host", other.host())])
            }
            Some(other) => t_with("askpass.username", &[("host", other.host())]),
            None => key.clone(),
        };
        let remember = Rc::new(std::cell::Cell::new(true));
        let workspace = cx.entity().downgrade();
        let pending = Rc::new(std::cell::RefCell::new(Some(request)));
        let input = cx.new(|cx| InputState::new(window, cx).masked(kind == PromptKind::Secret));
        let respond = {
            let pending = pending.clone();
            let remember = remember.clone();
            let save = save.clone();
            let key = key.clone();
            Rc::new(move |answer: Option<String>, cx: &mut App| {
                let Some(request) = pending.borrow_mut().take() else {
                    return;
                };
                if can_remember && let Some(answer) = &answer {
                    let _ = workspace.update(cx, |this, _| {
                        if remember.get() {
                            this.credentials
                                .remembered
                                .insert(key.clone(), answer.clone());
                        }
                        if can_save && save.get() {
                            this.credentials.to_save.push((key.clone(), answer.clone()));
                        }
                        this.credentials.answered.push(key.clone());
                        this.credentials.rejected.remove(&key);
                    });
                }
                request.answer(answer);
            })
        };
        // Intro dispara la acción `Confirm` del diálogo, que lo cierra y
        // llama a `on_close` antes de que llegue el evento del campo: la
        // respuesta se da en `on_ok`, que corre primero.
        self.prompt_subscriptions = Vec::new();
        let answer = {
            let input = input.clone();
            move |cx: &App| {
                if kind == PromptKind::Confirm {
                    "yes".to_owned()
                } else {
                    input.read(cx).value().to_string()
                }
            }
        };
        let focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus.replace(false) && kind != PromptKind::Confirm {
                let handle = gpui::Focusable::focus_handle(input.read(cx), cx);
                window.focus(&handle, cx);
            }
            let ok = {
                let respond = respond.clone();
                let answer = answer.clone();
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                    let answer = answer(cx);
                    respond(Some(answer), cx);
                    window.close_dialog(cx);
                }
            };
            let on_ok = {
                let respond = respond.clone();
                let answer = answer.clone();
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                    let answer = answer(cx);
                    respond(Some(answer), cx);
                    true
                }
            };
            let cancel = {
                let respond = respond.clone();
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                    respond(
                        if kind == PromptKind::Confirm {
                            Some("no".to_owned())
                        } else {
                            None
                        },
                        cx,
                    );
                    window.close_dialog(cx);
                }
            };
            let on_close = {
                let respond = respond.clone();
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| respond(None, cx)
            };
            dialog
                .title(t("askpass.title"))
                .w(gpui::px(460.))
                .on_ok(on_ok)
                .on_close(on_close)
                .child(
                    gpui::component::v_flex()
                        .gap_2()
                        .child(div().text_sm().child(prompt.clone()))
                        .when(kind != PromptKind::Confirm, |this| {
                            this.child(Input::new(&input))
                        })
                        .when(can_remember, |this| {
                            let remember = remember.clone();
                            this.child(
                                gpui::component::checkbox::Checkbox::new("askpass-remember")
                                    .label(t("askpass.remember"))
                                    .checked(remember.get())
                                    .on_click(move |checked: &bool, window, _| {
                                        remember.set(*checked);
                                        window.refresh();
                                    }),
                            )
                        })
                        .when(can_save, |this| {
                            let save = save.clone();
                            this.child(
                                div().debug_selector(|| "askpass-save".into()).child(
                                    gpui::component::checkbox::Checkbox::new("askpass-save")
                                        .label(t("askpass.save"))
                                        .checked(save.get())
                                        .on_click(move |checked: &bool, window, _| {
                                            save.set(*checked);
                                            window.refresh();
                                        }),
                                ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t("askpass.save_hint")),
                            )
                        }),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("askpass-cancel")
                                .label(if kind == PromptKind::Confirm {
                                    t("askpass.no")
                                } else {
                                    t("wip.cancel")
                                })
                                .on_click(cancel),
                        )
                        .child(
                            Button::new("askpass-ok")
                                .primary()
                                .label(if kind == PromptKind::Confirm {
                                    t("askpass.yes")
                                } else {
                                    t("wip.confirm")
                                })
                                .on_click(ok),
                        ),
                )
        });
    }

    /// Fetch automático: cada minuto mira qué repos llevan más de
    /// `auto_fetch_minutes` sin fetch y lo lanza en segundo plano.
    pub(crate) fn start_auto_fetch(&mut self, cx: &mut Context<Self>) {
        self.auto_fetch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(60))
                    .await;
                let tick = this.update(cx, |this, cx| {
                    this.auto_fetch_tick(cx);
                    this.hosting_tick(cx);
                });
                if tick.is_err() {
                    break;
                }
            }
        }));
    }

    fn auto_fetch_tick(&mut self, cx: &mut Context<Self>) {
        let minutes = self.settings.general.auto_fetch_minutes;
        if minutes == 0 {
            return;
        }
        let every = std::time::Duration::from_secs(u64::from(minutes) * 60);
        let now = std::time::Instant::now();
        for tab in &self.tabs {
            let id = tab.repo.entity_id();
            let repo = tab.repo.read(cx);
            let has_remotes = repo.snapshot().is_some_and(|s| !s.refs.remotes.is_empty());
            let due = self
                .last_fetch
                .get(&id)
                .is_none_or(|at| now.duration_since(*at) >= every);
            if !has_remotes || !due || repo.running().is_some() || repo.queued() > 0 {
                continue;
            }
            self.last_fetch.insert(id, now);
            self.background_ops.insert(id);
            tab.repo.update(cx, |repo, cx| {
                repo.run(Operation::Fetch { remote: None }, cx);
            });
        }
    }

    /// Operación en curso en la barra de estado, con su progreso y un botón
    /// para cancelarla si usa la red.
    pub(crate) fn render_running_op(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.active_tab()?;
        let repo = tab.repo.read(cx);
        let running = repo.running()?;
        let mut text = t_with("ops.running", &[("name", &running.label)]);
        if let Some(progress) = &running.progress {
            text.push_str(" · ");
            text.push_str(&progress.stage);
            if let Some(percent) = progress.percent {
                let _ = write!(text, " {percent} %");
            }
        }
        // Última línea de los hooks o del remoto, en vivo (HOOK-02).
        let last_line = running
            .output
            .last()
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty());
        let has_output = !running.output.is_empty();
        let queued = repo.queued();
        // Cancelable: las de red y el commit con hooks (SYNC-05, HOOK-02).
        let cancelable = running.cancelable;
        // Avance ponderado de todas las etapas (SYNC-05).
        let overall = running.overall;
        let repo = tab.repo.clone();
        Some(
            h_flex()
                .gap_2()
                .child(Icon::new(IconName::LoaderCircle).xsmall())
                .child(div().flex_shrink_0().child(text))
                .when_some(last_line, |this, line| {
                    this.child(
                        div()
                            .min_w_0()
                            .max_w(gpui::px(360.))
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(line),
                    )
                })
                .when(has_output, |this| {
                    let repo = repo.clone();
                    this.child(
                        Button::new("op-output")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::FileText))
                            .hint(t("ops.output"))
                            .on_click(move |_, window, cx| show_live_output(&repo, window, cx)),
                    )
                })
                .when_some(overall, |this, overall| {
                    this.child(
                        gpui::component::progress::Progress::new("op-progress")
                            .w(gpui::px(120.))
                            .value(f32::from(overall)),
                    )
                })
                .when(queued > 0, |this| {
                    this.child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(t_with("ops.queued", &[("count", &queued.to_string())])),
                    )
                })
                .when(cancelable, |this| {
                    this.child(
                        Button::new("cancel-op")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .hint(t("ops.cancel"))
                            .on_click(move |_, _, cx| repo.read(cx).cancel_operation()),
                    )
                })
                .into_any_element(),
        )
    }
}

/// Diálogo con la salida en vivo de la operación en curso (HOOK-02). Se
/// vuelve a pintar con cada línea nueva; al terminar, queda la última.
fn show_live_output(
    repo: &Entity<freekraken_repo_state::Repository>,
    window: &mut Window,
    cx: &mut App,
) {
    if window.root::<gpui::base::Root>().flatten().is_none() {
        return;
    }
    let repo = repo.clone();
    let last = Rc::new(std::cell::RefCell::new((
        String::new(),
        Vec::<String>::new(),
    )));
    window.open_dialog(cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let mut last = last.borrow_mut();
        if let Some(running) = repo.read(cx).running() {
            *last = (running.label.clone(), running.output.clone());
        }
        let (label, lines) = &*last;
        let text = lines.join("\n");
        let copy = text.clone();
        dialog
            .title(t_with("ops.output_title", &[("name", label)]))
            .w(gpui::px(640.))
            .child(
                div()
                    .id("op-output-text")
                    .max_h(gpui::px(360.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .children(lines.iter().map(|line| div().child(line.clone()))),
            )
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("op-output-copy")
                            .label(t("errors.copy_output"))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    copy.clone(),
                                ));
                            }),
                    )
                    .child(
                        Button::new("op-output-close")
                            .primary()
                            .label(t("ops.output_close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git::{Branch, Head, Oid, Remote};
    use pretty_assertions::assert_eq;

    /// Lo pedido se guarda en el llavero solo si la operación sale bien, y
    /// lo guardado que deja de servir se borra.
    #[test]
    fn keyring_follows_the_operation_result() {
        let saved = freekraken_askpass::SavedCredentials::in_memory();
        let prompt = "Password for 'https://ana@git.test': ";
        let mut credentials = GitCredentials::default();

        credentials.to_save.push((prompt.into(), "mala".into()));
        credentials.answered.push(prompt.into());
        credentials.operation_finished(true, &saved);
        assert_eq!(saved.get(prompt), None);
        assert!(credentials.rejected.contains(prompt));

        credentials.rejected.clear();
        credentials.to_save.push((prompt.into(), "buena".into()));
        credentials.operation_finished(false, &saved);
        assert_eq!(saved.get(prompt).as_deref(), Some("buena"));

        // Responder desde el llavero y fallar por autenticación la borra.
        credentials.from_keyring.push(prompt.into());
        credentials.answered.push(prompt.into());
        credentials.operation_finished(true, &saved);
        assert_eq!(saved.get(prompt), None);
        assert!(is_auth_error("git@host: Permission denied (publickey)."));
    }

    fn snapshot(upstream: Option<&str>, remotes: &[&str]) -> RefsSnapshot {
        RefsSnapshot {
            head: Head::Branch {
                name: "feature/x".into(),
                oid: Some(Oid::ZERO),
            },
            branches: vec![Branch {
                name: "feature/x".into(),
                target: Oid::ZERO,
                upstream: upstream.map(Into::into),
                ahead_behind: None,
                is_head: true,
            }],
            remote_branches: Vec::new(),
            tags: Vec::new(),
            stashes: Vec::new(),
            remotes: remotes
                .iter()
                .map(|name| Remote {
                    default_branch: None,
                    name: (*name).into(),
                    url: None,
                })
                .collect(),
            worktrees: Vec::new(),
            submodules: Vec::new(),
            extra: freekraken_git::ExtraRefs::default(),
        }
    }

    #[test]
    fn push_goes_to_the_upstream_or_creates_it() {
        let with_upstream = push_options(&snapshot(Some("my/fork/feature/x"), &["my", "my/fork"]));
        assert_eq!(
            with_upstream,
            Ok(PushOptions {
                remote: "my/fork".into(),
                branch: "feature/x".into(),
                remote_branch: Some("feature/x".into()),
                set_upstream: false,
                force_with_lease: false,
                follow_tags: false,
            })
        );
        let new = push_options(&snapshot(None, &["upstream", "origin"])).unwrap();
        assert_eq!((new.remote.as_str(), new.set_upstream), ("origin", true));
        assert!(push_options(&snapshot(None, &[])).is_err());
    }
}
