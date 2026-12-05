//! Asistente de IA con clave propia: mensaje de commit, explicación de un
//! commit y descripción de PR.
//!
//! Nada se envía hasta que el usuario lanza una acción y acepta el aviso de
//! privacidad. Solo viaja lo que la acción necesita (diff y mensajes), nunca
//! rutas del disco ni datos de la cuenta.

use freekraken_ai::{AiError, Config, Provider, Request, prompts};
use freekraken_git::Oid;
use freekraken_git_cli::GitCli;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use freekraken_settings::AiProvider;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::text::TextView;
use gpui::component::{WindowExt as _, h_flex, v_flex};
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};

use crate::Workspace;
use crate::pulls::PullForm;
use freekraken_telemetry::ACTIVITY_TARGET;

/// Acción de IA pendiente (se repite tras aceptar el aviso o guardar la
/// clave).
#[derive(Clone)]
pub(crate) enum AiAction {
    /// Mensaje de commit para los cambios preparados de la pestaña activa.
    CommitMessage,
    /// Explicación del commit indicado.
    ExplainCommit(Oid),
    /// Título y descripción para el formulario de PR.
    PullDescription {
        form: WeakEntity<PullForm>,
        branch: String,
        target: String,
        remote: String,
    },
}

/// Por qué no se pudo completar una acción.
enum AiFailure {
    NeedsKey,
    Git(String),
    Ai(AiError),
}

fn provider(setting: AiProvider) -> Provider {
    match setting {
        AiProvider::Anthropic => Provider::Anthropic,
        AiProvider::OpenAiCompatible => Provider::OpenAiCompatible,
    }
}

/// Texto visible de un error del asistente.
fn error_text(err: &AiError) -> String {
    match err {
        AiError::MissingKey => t("ai.missing_key"),
        AiError::MissingModel => t("ai.missing_model"),
        AiError::MissingBaseUrl => t("ai.missing_base_url"),
        AiError::TooLarge { bytes, max } => t_with(
            "ai.too_large",
            &[
                ("size", &(bytes / 1024).to_string()),
                ("max", &(max / 1024).to_string()),
            ],
        ),
        AiError::NothingToSend => t("ai.nothing_staged"),
        AiError::Unauthorized => t("ai.unauthorized"),
        AiError::RateLimited => t("ai.rate_limited"),
        AiError::Refused(_) => t("ai.refused"),
        other => t_with("ai.failed", &[("error", &other.to_string())]),
    }
}

/// Ejecuta `git` y devuelve la salida estándar.
fn git_text(git: &GitCli, args: &[&str]) -> Result<String, String> {
    git.run(args, None)
        .map(|out| out.stdout)
        .map_err(|err| err.to_string())
}

/// Diff de los cambios preparados.
pub(crate) fn staged_diff(git: &GitCli) -> Result<String, String> {
    git_text(
        git,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--cached",
            "--no-color",
            "--no-ext-diff",
        ],
    )
}

/// Arma la petición de `action` leyendo lo necesario del repo.
fn build_request(action: &AiAction, git: &GitCli, language: &str) -> Result<Request, String> {
    match action {
        AiAction::CommitMessage => {
            let diff = staged_diff(git)?;
            if diff.trim().is_empty() {
                return Err(t("ai.nothing_staged"));
            }
            Ok(prompts::commit_message(&diff, language))
        }
        AiAction::ExplainCommit(oid) => {
            let oid = oid.to_string();
            let message = git_text(git, &["log", "-1", "--format=%B", &oid])?;
            let diff = git_text(
                git,
                &[
                    "-c",
                    "core.quotepath=false",
                    "show",
                    "--format=",
                    "--no-color",
                    "--no-ext-diff",
                    "--diff-merges=first-parent",
                    &oid,
                ],
            )?;
            Ok(prompts::explain_commit(message.trim(), &diff, language))
        }
        AiAction::PullDescription {
            branch,
            target,
            remote,
            ..
        } => {
            let remote_target = format!("{remote}/{target}");
            let base = if git.resolve(&remote_target).is_some() {
                remote_target
            } else {
                target.clone()
            };
            let log = git_text(
                git,
                &[
                    "log",
                    "--no-color",
                    "--format=- %s%n%b",
                    &format!("{base}..{branch}"),
                ],
            )?;
            if log.trim().is_empty() {
                return Err(t("ai.no_commits"));
            }
            let diff = git_text(
                git,
                &[
                    "-c",
                    "core.quotepath=false",
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    &format!("{base}...{branch}"),
                ],
            )?;
            Ok(prompts::pull_description(branch, &log, &diff, language))
        }
    }
}

impl Workspace {
    /// Si hay una acción de IA en curso.
    pub fn is_ai_busy(&self) -> bool {
        self.ai_busy
    }

    /// Lanza `action`: pide el permiso o la clave si faltan.
    pub(crate) fn run_ai(&mut self, action: AiAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai_busy {
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let ai = self.settings.ai.clone();
        if !(ai.enabled && ai.acknowledged) {
            self.ask_ai_consent(action, window, cx);
            return;
        }
        let provider = provider(ai.provider);
        let config = match Config::resolve(provider, ai.model.as_deref(), ai.base_url.as_deref()) {
            Ok(config) => config,
            Err(err) => {
                crate::view::notify_error(window, error_text(&err), cx);
                return;
            }
        };
        let git = repo.read(cx).git().clone();
        let keys = self.services.ai_keys.clone();
        let language = freekraken_ai::language_name(&freekraken_i18n::locale());
        let job = action.clone();
        let task = cx.background_spawn(async move {
            let key = keys.get(provider).map_err(AiFailure::Ai)?;
            if provider.requires_key() && key.as_deref().is_none_or(|k| k.trim().is_empty()) {
                return Err(AiFailure::NeedsKey);
            }
            let request = build_request(&job, &git, language).map_err(AiFailure::Git)?;
            freekraken_ai::complete(&config, key.as_deref(), &request).map_err(AiFailure::Ai)
        });
        self.ai_busy = true;
        tracing::info!(target: ACTIVITY_TARGET, "{}", t("ai.working"));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.ai_busy = false;
                match result {
                    Ok(text) => this.deliver_ai(action, &repo, &text, window, cx),
                    Err(AiFailure::NeedsKey) => this.open_ai_key(Some(action), window, cx),
                    Err(AiFailure::Git(err)) => crate::view::notify_error(window, err, cx),
                    Err(AiFailure::Ai(err)) => {
                        crate::view::notify_error(window, error_text(&err), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Coloca el resultado donde corresponde.
    fn deliver_ai(
        &mut self,
        action: AiAction,
        repo: &Entity<Repository>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            AiAction::CommitMessage => {
                let message = prompts::clean_message(text);
                let (summary, body) = freekraken_git::split_message(&message);
                if let Some(tab) = self.tabs.iter().find(|tab| &tab.repo == repo) {
                    tab.commit.set_message(summary, body.trim(), window, cx);
                }
                tracing::info!(target: ACTIVITY_TARGET, "{}", t("ai.commit_ready"));
            }
            AiAction::ExplainCommit(oid) => {
                Self::show_explanation(&oid, text.to_owned(), window, cx);
            }
            AiAction::PullDescription { form, .. } => {
                let (title, body) = prompts::split_title(text);
                let _ = form.update(cx, |form, cx| form.set_generated(&title, &body, window, cx));
            }
        }
    }

    fn show_explanation(oid: &Oid, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let title = t_with("ai.explain_title", &[("sha", &oid.short(8))]);
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(title.clone())
                .w(px(640.))
                .child(
                    div()
                        .id("ai-explanation")
                        .max_h(px(480.))
                        .overflow_y_scroll()
                        .child(TextView::markdown("ai-explanation-text", text.clone())),
                )
                .footer(
                    h_flex().w_full().justify_end().child(
                        Button::new("ai-explanation-close")
                            .label(t("ai.close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }

    /// Aviso de privacidad antes del primer uso.
    fn ask_ai_consent(&mut self, action: AiAction, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let ai = &self.settings.ai;
        let provider_name = match ai.provider {
            AiProvider::Anthropic => "Anthropic".to_owned(),
            AiProvider::OpenAiCompatible => ai
                .base_url
                .clone()
                .unwrap_or_else(|| t("ai.compatible_server")),
        };
        let description = t_with("ai.consent_body", &[("provider", &provider_name)]);
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let action = action.clone();
            alert
                .title(t("ai.consent_title"))
                .description(description.clone())
                .show_cancel(true)
                .ok_text(t("ai.consent_ok"))
                .cancel_text(t("wip.cancel"))
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.update_settings(cx, |s| {
                            s.ai.enabled = true;
                            s.ai.acknowledged = true;
                        });
                        this.run_ai(action.clone(), window, cx);
                    });
                    true
                })
        });
    }

    /// Diálogo para guardar o borrar la clave de API. Con `then`, repite esa
    /// acción al guardar.
    pub(crate) fn open_ai_key(
        &mut self,
        then: Option<AiAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let provider = provider(self.settings.ai.provider);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t("ai.key_placeholder"))
        });
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let save = {
                let (this, input, then) = (this.clone(), input.clone(), then.clone());
                Button::new("ai-key-save")
                    .primary()
                    .label(t("ai.key_save"))
                    .on_click(move |_, window, cx| {
                        let key = input.read(cx).value().trim().to_owned();
                        if key.is_empty() {
                            return;
                        }
                        window.close_dialog(cx);
                        let then = then.clone();
                        let _ = this.update(cx, |this, cx| {
                            this.store_ai_key(provider, Some(key), then, window, cx);
                        });
                    })
            };
            let remove = {
                let this = this.clone();
                Button::new("ai-key-remove")
                    .label(t("ai.key_remove"))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = this.update(cx, |this, cx| {
                            this.store_ai_key(provider, None, None, window, cx);
                        });
                    })
            };
            dialog
                .title(t("ai.key_title"))
                .w(px(480.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().whitespace_normal().child(t("ai.key_hint")))
                        .child(Input::new(&input)),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(remove)
                        .child(div().flex_1())
                        .child(
                            Button::new("ai-key-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(save),
                )
        });
    }

    /// Guarda (o borra, con `None`) la clave en el llavero.
    fn store_ai_key(
        &mut self,
        provider: Provider,
        key: Option<String>,
        then: Option<AiAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = self.services.ai_keys.clone();
        let task = cx.background_spawn(async move {
            match key {
                Some(key) => keys.set(provider, &key),
                None => keys.delete(provider),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    tracing::info!(target: ACTIVITY_TARGET, "{}", t("ai.key_saved"));
                    if let Some(action) = then {
                        this.run_ai(action, window, cx);
                    }
                }
                Err(err) => crate::view::notify_error(window, error_text(&err), cx),
            });
        })
        .detach();
    }

    /// Mensaje de commit con IA para la pestaña activa.
    pub(crate) fn generate_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_ai(AiAction::CommitMessage, window, cx);
    }

    /// Explica el commit seleccionado.
    pub(crate) fn explain_selected_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let Some(freekraken_repo_state::NodeId::Commit(oid)) = tab.repo.read(cx).selected() else {
            return;
        };
        self.run_ai(AiAction::ExplainCommit(oid), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_diff_and_requests_come_from_git() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let base = GitCli::new(path)
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
            .with_env("GIT_AUTHOR_NAME", "Test")
            .with_env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .with_env("GIT_COMMITTER_NAME", "Test")
            .with_env("GIT_COMMITTER_EMAIL", "test@example.invalid");
        freekraken_git_cli::init(path, Some("main"), &base).unwrap();
        let git = base.at(path.to_path_buf());
        std::fs::write(path.join("a.txt"), "uno\n").unwrap();
        assert_eq!(
            build_request(&AiAction::CommitMessage, &git, "Spanish").err(),
            Some(t("ai.nothing_staged"))
        );
        git.run(&["add", "a.txt"], None).unwrap();
        let request = build_request(&AiAction::CommitMessage, &git, "Spanish").unwrap();
        assert!(request.user.contains("+uno"));
        assert!(request.system.contains("Spanish"));

        git.run(&["commit", "-q", "-m", "Primero\n\nCuerpo"], None)
            .unwrap();
        let oid = git.head().unwrap();
        let request = build_request(&AiAction::ExplainCommit(oid), &git, "English").unwrap();
        assert!(request.user.contains("Primero"));
        assert!(request.user.contains("+uno"));
    }
}
