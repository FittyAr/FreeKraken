//! Asistente de IA con clave propia: mensaje de commit, explicación de un
//! commit o de un rango, descripción de PR, mensaje de stash, componer
//! commits y ayuda con conflictos.
//!
//! Lo que cambia el repo (componer commits, resolver un conflicto) se
//! muestra antes para que el usuario lo revise y lo acepte: las propuestas
//! para un conflicto aparecen en cada bloque de la herramienta de
//! conflictos, con su explicación y su confianza.
//!
//! Nada se envía hasta que el usuario lanza una acción y acepta el aviso de
//! privacidad. Solo viaja lo que la acción necesita (diff y mensajes), nunca
//! rutas del disco ni datos de la cuenta. Antes de enviar se tapan los
//! secretos reconocibles y, si se pidió, se muestra lo que se va a enviar
//! para confirmarlo; cada petición se anota en el registro de uso local
//! (sin el contenido).

use std::path::PathBuf;

use freekraken_ai::{AiError, Config, Provider, Redacted, Request, prompts};
use freekraken_git::Oid;
use freekraken_git_cli::{GitCli, StagedFile};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use freekraken_settings::{AiProvider, AiSettings};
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
use freekraken_repo_state::Operation;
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
    /// Explicación de los commits entre dos (los de la comparación). `to`
    /// es [`Oid::ZERO`] cuando el otro lado es el árbol de trabajo.
    ExplainRange { from: Oid, to: Oid },
    /// Explicación de los cambios sin commitear.
    ExplainWorkingChanges,
    /// Explicación de lo que la rama actual añade a la principal.
    ExplainBranch,
    /// Guardar los cambios en un stash con un mensaje generado.
    StashMessage,
    /// Propuesta para repartir lo preparado en varios commits.
    ComposeCommits,
    /// Propuesta de resolución de un archivo en conflicto (relativo a la
    /// raíz).
    ResolveConflict(PathBuf),
}

impl AiAction {
    /// Función del asistente: decide el modelo (`ai.models`) y se anota en
    /// el registro de uso.
    pub(crate) fn feature(&self) -> &'static str {
        match self {
            Self::CommitMessage | Self::StashMessage => "commit_message",
            Self::ExplainCommit(_)
            | Self::ExplainRange { .. }
            | Self::ExplainWorkingChanges
            | Self::ExplainBranch => "explain",
            Self::PullDescription { .. } => "pull_request",
            Self::ComposeCommits => "compose",
            Self::ResolveConflict(_) => "conflicts",
        }
    }
}

/// Modelo para `feature`: el propio de la función o el general.
pub(crate) fn model_for<'a>(ai: &'a AiSettings, feature: &str) -> Option<&'a str> {
    let models = &ai.models;
    let specific = match feature {
        "commit_message" => &models.commit_message,
        "explain" => &models.explain,
        "pull_request" => &models.pull_request,
        "compose" => &models.compose,
        "conflicts" => &models.conflicts,
        _ => &None,
    };
    specific
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .or(ai.model.as_deref())
}

/// Petición lista y lo que hace falta para usar la respuesta.
pub(crate) struct Prepared {
    pub(crate) request: Request,
    /// Archivos preparados con sus bloques (componer commits).
    staged: Vec<StagedFile>,
    /// Bloques del archivo en conflicto.
    conflict_blocks: usize,
    /// Secretos tapados en el contenido (`None`: no se redactó).
    redacted: Option<Redacted>,
}

impl Prepared {
    fn new(request: Request) -> Self {
        Self {
            request,
            staged: Vec::new(),
            conflict_blocks: 0,
            redacted: None,
        }
    }

    /// Añade las instrucciones propias y tapa los secretos del contenido.
    fn finish(mut self, ai: &AiSettings) -> Self {
        self.request = self.request.with_instructions(ai.instructions.as_deref());
        // El contenido de `.env`, claves y certificados no sale nunca.
        self.request.user = freekraken_ai::omit_sensitive_files(&self.request.user);
        if ai.redact_secrets {
            let redacted = freekraken_ai::redact_secrets(&self.request.user);
            self.request.user.clone_from(&redacted.text);
            self.redacted = Some(redacted);
        }
        self
    }

    /// Secretos tapados.
    pub(crate) fn redacted_count(&self) -> usize {
        self.redacted.as_ref().map_or(0, |r| r.count)
    }
}

/// Respuesta del modelo y su contexto.
pub(crate) struct Answer {
    pub text: String,
    pub staged: Vec<StagedFile>,
    pub conflict_blocks: usize,
}

/// Por qué no se pudo completar una acción.
enum AiFailure {
    NeedsKey,
    Git(String),
    Ai(AiError),
}

pub(crate) fn provider(setting: AiProvider) -> Provider {
    match setting {
        AiProvider::Anthropic => Provider::Anthropic,
        AiProvider::OpenAi => Provider::OpenAi,
        AiProvider::Gemini => Provider::Gemini,
        AiProvider::AzureOpenAi => Provider::AzureOpenAi,
        AiProvider::OpenAiCompatible => Provider::OpenAiCompatible,
    }
}

/// Nombre del destino de los datos para los avisos: el proveedor o, con un
/// servidor propio, su URL.
pub(crate) fn destination(ai: &AiSettings) -> String {
    match ai.provider {
        AiProvider::Anthropic => "Anthropic".to_owned(),
        AiProvider::OpenAi => "OpenAI".to_owned(),
        AiProvider::Gemini => "Google Gemini".to_owned(),
        AiProvider::AzureOpenAi => ai
            .base_url
            .clone()
            .unwrap_or_else(|| "Azure OpenAI".to_owned()),
        AiProvider::OpenAiCompatible => ai
            .base_url
            .clone()
            .unwrap_or_else(|| t("ai.compatible_server")),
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

/// Diff de todos los cambios sin commitear (preparados o no) y la lista de
/// archivos nuevos, que `git diff` no muestra.
fn working_diff(git: &GitCli) -> Result<String, String> {
    let mut diff = git_text(
        git,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "HEAD",
            "--no-color",
            "--no-ext-diff",
        ],
    )?;
    let untracked = git_text(
        git,
        &[
            "-c",
            "core.quotepath=false",
            "ls-files",
            "--others",
            "--exclude-standard",
        ],
    )?;
    if !untracked.trim().is_empty() {
        diff.push_str("\nUntracked files:\n");
        diff.push_str(&untracked);
    }
    Ok(diff)
}

/// Explicación de `from..to`; sin `to`, hasta el árbol de trabajo (los
/// commits hasta `HEAD` más los cambios sin commitear).
fn explain_range(
    git: &GitCli,
    from: &str,
    to: Option<&str>,
    language: &str,
) -> Result<Prepared, String> {
    let range = format!("{from}..{}", to.unwrap_or("HEAD"));
    let log = git_text(
        git,
        &[
            "log",
            "--reverse",
            "--no-color",
            "--format=- %s%n%b",
            &range,
        ],
    )?;
    let mut args = vec![
        "-c",
        "core.quotepath=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        from,
    ];
    args.extend(to);
    let diff = git_text(git, &args)?;
    if log.trim().is_empty() && (to.is_some() || diff.trim().is_empty()) {
        return Err(t("ai.no_commits_range"));
    }
    Ok(Prepared::new(prompts::explain_range(
        &log,
        &diff,
        to.is_none(),
        language,
    )))
}

/// Base de la rama actual: dónde se separó de la principal (la de
/// `origin/HEAD` o, si no hay, `main`, `master`, `trunk` o `develop`).
/// Devuelve también el nombre de la principal.
fn branch_base(git: &GitCli) -> Result<(String, String), String> {
    let exists = |name: &str| {
        git.run(&["rev-parse", "--verify", "--quiet", name], None)
            .is_ok()
    };
    let remote_head = git
        .run(
            &[
                "symbolic-ref",
                "--quiet",
                "--short",
                "refs/remotes/origin/HEAD",
            ],
            None,
        )
        .ok()
        .map(|out| out.stdout.trim().to_owned())
        .filter(|name| !name.is_empty());
    let main = remote_head
        .or_else(|| {
            ["main", "master", "trunk", "develop"]
                .into_iter()
                .find(|name| exists(&format!("refs/heads/{name}")))
                .map(str::to_owned)
        })
        .ok_or_else(|| t("ai.no_main_branch"))?;
    let base = git_text(git, &["merge-base", "HEAD", &main])
        .map(|out| out.trim().to_owned())
        .map_err(|_| t_with("ai.branch_unrelated", &[("main", &main)]))?;
    let head = git_text(git, &["rev-parse", "HEAD"])?;
    if base == head.trim() {
        return Err(t_with("ai.branch_nothing_new", &[("main", &main)]));
    }
    Ok((base, main))
}

/// Arma la petición de `action` leyendo lo necesario del repo.
fn build_request(action: &AiAction, git: &GitCli, language: &str) -> Result<Prepared, String> {
    let ready = |request| Ok(Prepared::new(request));
    match action {
        AiAction::ExplainRange { from, to } => {
            let to = (!to.is_zero()).then(|| to.to_string());
            explain_range(git, &from.to_string(), to.as_deref(), language)
        }
        AiAction::ExplainWorkingChanges => {
            let diff = working_diff(git)?;
            if diff.trim().is_empty() {
                return Err(t("ai.no_working_changes"));
            }
            ready(prompts::explain_working_changes(&diff, language))
        }
        AiAction::ExplainBranch => {
            let (base, _) = branch_base(git)?;
            explain_range(git, &base, Some("HEAD"), language)
        }
        AiAction::StashMessage => {
            let diff = working_diff(git)?;
            if diff.trim().is_empty() {
                return Err(t("ops.nothing_to_stash"));
            }
            ready(prompts::stash_message(&diff, language))
        }
        AiAction::ComposeCommits => {
            let staged = git.staged_files().map_err(|err| err.to_string())?;
            if staged.is_empty() {
                return Err(t("ai.nothing_staged"));
            }
            let (files, diff) = compose_input(&staged);
            Ok(Prepared {
                request: prompts::compose_commits(&files, &diff, language),
                staged,
                conflict_blocks: 0,
                redacted: None,
            })
        }
        AiAction::ResolveConflict(path) => {
            let [ours, base, theirs] = crate::sequence::conflict_labels();
            let text = git
                .conflict_text(path, [&ours, &base, &theirs])
                .map_err(|err| err.to_string())?;
            let blocks =
                freekraken_git::ConflictDoc::parse(&text).map_or(0, |doc| doc.conflicts().count());
            if blocks == 0 {
                return Err(t("ai.no_conflict_blocks"));
            }
            Ok(Prepared {
                request: prompts::resolve_conflicts(
                    &path.display().to_string(),
                    &text,
                    blocks,
                    language,
                ),
                staged: Vec::new(),
                conflict_blocks: blocks,
                redacted: None,
            })
        }
        AiAction::CommitMessage | AiAction::ExplainCommit(_) | AiAction::PullDescription { .. } => {
            build_basic_request(action, git, language).map(Prepared::new)
        }
    }
}

/// Lista de archivos y diff para componer commits: los bloques de los
/// archivos que se pueden repartir llevan su identificador (`ruta#n`).
pub(crate) fn compose_input(staged: &[StagedFile]) -> (Vec<String>, String) {
    let mut files = Vec::with_capacity(staged.len());
    let mut diff = String::new();
    for file in staged {
        let name = file.path.display().to_string();
        diff.push_str(&file.header);
        if file.splittable {
            let ids: Vec<String> = (1..=file.hunks.len())
                .map(|n| format!("{name}#{n}"))
                .collect();
            files.push(format!("{name} (hunks: {})", ids.join(", ")));
            for (id, hunk) in ids.iter().zip(&file.hunks) {
                diff.push_str("### hunk ");
                diff.push_str(id);
                diff.push('\n');
                diff.push_str(hunk);
            }
        } else {
            files.push(name);
            diff.extend(file.hunks.iter().map(String::as_str));
        }
    }
    (files, diff)
}

/// Peticiones de las acciones de siempre.
fn build_basic_request(action: &AiAction, git: &GitCli, language: &str) -> Result<Request, String> {
    match action {
        AiAction::CommitMessage => {
            let diff = staged_diff(git)?;
            if diff.trim().is_empty() {
                return Err(t("ai.nothing_staged"));
            }
            // Los últimos resúmenes, para seguir el patrón del repo (sin
            // commits todavía, ninguno).
            let recent: Vec<String> =
                git_text(git, &["log", "-n", "15", "--no-merges", "--format=%s"]).map_or_default(
                    |log| {
                        log.lines()
                            .filter(|l| !l.trim().is_empty())
                            .map(str::to_owned)
                            .collect()
                    },
                );
            Ok(prompts::commit_message(&diff, &recent, language))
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
        _ => Err(t("ai.nothing_staged")),
    }
}

impl Workspace {
    /// Si hay una acción de IA en curso.
    pub fn is_ai_busy(&self) -> bool {
        self.ai_busy
    }

    /// Lanza `action`: pide el permiso o la clave si faltan, prepara la
    /// petición y, si se pidió la vista previa, la muestra antes de enviarla.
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
        let model = model_for(&ai, action.feature());
        let config = match Config::resolve(provider, model, ai.base_url.as_deref()) {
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
        let settings = ai.clone();
        let task = cx.background_spawn(async move {
            let key = keys.get(provider).map_err(AiFailure::Ai)?;
            if provider.requires_key() && key.as_deref().is_none_or(|k| k.trim().is_empty()) {
                return Err(AiFailure::NeedsKey);
            }
            let prepared = build_request(&job, &git, language)
                .map_err(AiFailure::Git)?
                .finish(&settings);
            Ok((prepared, key))
        });
        self.ai_busy = true;
        self.ai_generation += 1;
        let generation = self.ai_generation;
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.ai_generation != generation {
                    return;
                }
                this.ai_busy = false;
                match result {
                    Ok((prepared, key)) if ai.preview => {
                        this.preview_ai(action, repo, config, key, prepared, window, cx);
                    }
                    Ok((prepared, key)) => {
                        this.send_ai(action, repo, config, key, prepared, window, cx);
                    }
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

    /// Envía la petición ya preparada, anota el uso y entrega la respuesta.
    #[allow(clippy::too_many_arguments, reason = "estado de una petición")]
    pub(crate) fn send_ai(
        &mut self,
        action: AiAction,
        repo: Entity<Repository>,
        config: Config,
        key: Option<String>,
        prepared: Prepared,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ai_busy {
            return;
        }
        let db = self.services.db.clone();
        let feature = action.feature();
        let task = cx.background_spawn(async move {
            let result = freekraken_ai::complete(&config, key.as_deref(), &prepared.request);
            let received = result.as_ref().map_or(0, String::len);
            let usage = freekraken_db::ai_usage::NewAiUsage {
                at_ms: freekraken_db::now_ms(),
                feature: feature.to_owned(),
                provider: config.provider.id().to_owned(),
                model: config.model.clone(),
                sent_bytes: i64::try_from(prepared.request.size()).unwrap_or(i64::MAX),
                received_bytes: i64::try_from(received).unwrap_or(i64::MAX),
                redacted: i32::try_from(prepared.redacted_count()).unwrap_or(i32::MAX),
                ok: result.is_ok(),
            };
            if let Err(err) = freekraken_db::ai_usage::insert(&db, &usage) {
                tracing::warn!(%err, "no se pudo anotar el uso de la IA");
            }
            let text = result?;
            // Una resolución de conflicto se escribe en el archivo: recupera
            // los secretos que se taparon (nunca salieron del equipo).
            let text = match (&prepared.redacted, feature) {
                (Some(redacted), "conflicts") => redacted.restore(&text),
                _ => text,
            };
            Ok::<_, AiError>(Answer {
                text,
                staged: prepared.staged,
                conflict_blocks: prepared.conflict_blocks,
            })
        });
        self.ai_busy = true;
        self.ai_generation += 1;
        let generation = self.ai_generation;
        tracing::info!(target: ACTIVITY_TARGET, "{}", t("ai.working"));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Detenida (o sustituida por otra): la respuesta no se usa.
                if this.ai_generation != generation {
                    return;
                }
                this.ai_busy = false;
                match result {
                    Ok(answer) => this.deliver_ai(action, &repo, &answer, window, cx),
                    Err(err) => crate::view::notify_error(window, error_text(&err), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Coloca el resultado donde corresponde.
    pub(crate) fn deliver_ai(
        &mut self,
        action: AiAction,
        repo: &Entity<Repository>,
        answer: &Answer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = answer.text.as_str();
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
                let title = t_with("ai.explain_title", &[("sha", &oid.short(8))]);
                Self::show_explanation(title, text.to_owned(), window, cx);
            }
            AiAction::ExplainRange { from, to } => {
                let to = if to.is_zero() {
                    t("ai.working_tree")
                } else {
                    to.short(7)
                };
                let title = t_with(
                    "ai.explain_range_title",
                    &[("from", &from.short(7)), ("to", &to)],
                );
                Self::show_explanation(title, text.to_owned(), window, cx);
            }
            AiAction::ExplainWorkingChanges => {
                Self::show_explanation(t("ai.explain_working_title"), text.to_owned(), window, cx);
            }
            AiAction::ExplainBranch => {
                Self::show_explanation(t("ai.explain_branch_title"), text.to_owned(), window, cx);
            }
            AiAction::StashMessage => {
                let message = prompts::clean_stash_message(text);
                if message.is_empty() {
                    crate::view::notify_error(window, t("ai.empty_answer"), cx);
                    return;
                }
                tracing::info!(
                    target: ACTIVITY_TARGET,
                    "{}",
                    t_with("ai.stash_ready", &[("message", &message)])
                );
                repo.update(cx, |repo, cx| {
                    repo.run(
                        Operation::StashPush {
                            message: Some(message),
                            include_untracked: true,
                            paths: Vec::new(),
                        },
                        cx,
                    );
                });
            }
            AiAction::ComposeCommits => match prompts::parse_commit_plan(text) {
                Ok(plan) => self.review_commit_plan(repo, plan, &answer.staged, window, cx),
                Err(_) => crate::view::notify_error(window, t("ai.bad_plan"), cx),
            },
            AiAction::ResolveConflict(path) => {
                match prompts::parse_conflict_suggestions(text, answer.conflict_blocks) {
                    Ok(suggestions) => {
                        self.show_conflict_suggestions(repo, path, suggestions, window, cx);
                    }
                    Err(_) => crate::view::notify_error(window, t("ai.bad_conflict_answer"), cx),
                }
            }
            AiAction::PullDescription { form, .. } => {
                let (title, body) = prompts::split_title(text);
                let _ = form.update(cx, |form, cx| form.set_generated(&title, &body, window, cx));
            }
        }
    }

    fn show_explanation(title: String, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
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
        let provider_name = destination(&self.settings.ai);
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
    /// Si ya hay un mensaje escrito, pregunta antes de sustituirlo.
    pub fn generate_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let written = self
            .active_tab()
            .is_some_and(|tab| !tab.commit.message(cx).is_empty());
        if !written {
            self.run_ai(AiAction::CommitMessage, window, cx);
            return;
        }
        self.confirm(
            t("ai.overwrite_title"),
            t("ai.overwrite_body"),
            t("ai.overwrite_ok"),
            false,
            std::rc::Rc::new(
                |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    this.run_ai(AiAction::CommitMessage, window, cx);
                },
            ),
            window,
            cx,
        );
    }

    /// Deja de esperar la petición en curso: su respuesta, si llega, se
    /// descarta.
    pub fn stop_ai(&mut self, cx: &mut Context<Self>) {
        if self.ai_busy {
            self.ai_busy = false;
            self.ai_generation += 1;
            tracing::info!(target: ACTIVITY_TARGET, "{}", t("ai.stopped"));
            cx.notify();
        }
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
    fn explanations_reach_the_working_tree_and_branches() {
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
        git.run(&["add", "a.txt"], None).unwrap();
        git.run(&["commit", "-q", "-m", "Primero"], None).unwrap();
        let first = git.head().unwrap();
        std::fs::write(path.join("a.txt"), "uno\ndos\n").unwrap();
        git.run(&["commit", "-q", "-am", "Segundo"], None).unwrap();
        let second = git.head().unwrap();

        // Comparación con el árbol de trabajo: los commits hasta HEAD y lo
        // que no está commiteado (antes pedía `log oid..0000000` y fallaba).
        let wip = AiAction::ExplainRange {
            from: second,
            to: Oid::ZERO,
        };
        assert_eq!(
            build_request(&wip, &git, "English").err(),
            Some(t("ai.no_commits_range"))
        );
        assert_eq!(
            build_request(&AiAction::ExplainWorkingChanges, &git, "English").err(),
            Some(t("ai.no_working_changes"))
        );
        std::fs::write(path.join("a.txt"), "uno\ndos\nsin commit\n").unwrap();
        let request = build_request(&wip, &git, "English").unwrap();
        assert!(request.request.user.contains("+sin commit"));
        assert!(request.request.system.contains("working tree"));
        let from_first = AiAction::ExplainRange {
            from: first,
            to: Oid::ZERO,
        };
        let request = build_request(&from_first, &git, "English").unwrap();
        assert!(request.request.user.contains("Segundo"));
        assert!(request.request.user.contains("+sin commit"));
        let request = build_request(&AiAction::ExplainWorkingChanges, &git, "English").unwrap();
        assert!(request.request.user.contains("+sin commit"));

        // Rama: lo que añade a la principal desde que se separó.
        assert_eq!(
            build_request(&AiAction::ExplainBranch, &git, "English").err(),
            Some(t_with("ai.branch_nothing_new", &[("main", "main")]))
        );
        git.run(&["switch", "-q", "-c", "tema"], None).unwrap();
        git.run(&["commit", "-q", "-am", "Trabajo de la rama"], None)
            .unwrap();
        let request = build_request(&AiAction::ExplainBranch, &git, "English").unwrap();
        assert!(request.request.user.contains("Trabajo de la rama"));
        assert!(!request.request.user.contains("Segundo"));
    }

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
        assert!(request.request.user.contains("+uno"));
        assert!(request.request.system.contains("Spanish"));

        git.run(&["commit", "-q", "-m", "Primero\n\nCuerpo"], None)
            .unwrap();
        let oid = git.head().unwrap();
        let request = build_request(&AiAction::ExplainCommit(oid), &git, "English").unwrap();
        assert!(request.request.user.contains("Primero"));
        assert!(request.request.user.contains("+uno"));

        // Rango: los mensajes y el diff entre los dos extremos.
        std::fs::write(path.join("a.txt"), "uno\ndos\n").unwrap();
        git.run(&["commit", "-q", "-am", "Segundo"], None).unwrap();
        let to = git.head().unwrap();
        let range = AiAction::ExplainRange { from: oid, to };
        let request = build_request(&range, &git, "English").unwrap();
        assert!(request.request.user.contains("Segundo"));
        assert!(!request.request.user.contains("Primero"));
        assert!(request.request.user.contains("+dos"));
        let empty = AiAction::ExplainRange { from: to, to };
        assert_eq!(
            build_request(&empty, &git, "English").err(),
            Some(t("ai.no_commits_range"))
        );

        // Stash: los cambios de trabajo, incluidos los archivos nuevos.
        assert_eq!(
            build_request(&AiAction::StashMessage, &git, "English").err(),
            Some(t("ops.nothing_to_stash"))
        );
        std::fs::write(path.join("nuevo.txt"), "tres\n").unwrap();
        let request = build_request(&AiAction::StashMessage, &git, "English").unwrap();
        assert!(request.request.user.contains("nuevo.txt"));

        // Componer: la lista de archivos preparados viaja con la petición.
        std::fs::write(path.join("a.txt"), "uno\ndos\ncuatro\n").unwrap();
        git.run(&["add", "a.txt", "nuevo.txt"], None).unwrap();
        let request = build_request(&AiAction::ComposeCommits, &git, "English").unwrap();
        let paths: Vec<_> = request.staged.iter().map(|f| f.path.clone()).collect();
        assert_eq!(
            paths,
            vec![PathBuf::from("a.txt"), PathBuf::from("nuevo.txt")]
        );
        assert!(request.request.user.contains("+cuatro"));

        // Un archivo con varios bloques los lleva identificados.
        git.run(&["commit", "-q", "-m", "Tercero"], None).unwrap();
        let lines: Vec<String> = (1..=20).map(|n| n.to_string()).collect();
        std::fs::write(path.join("b.txt"), lines.join("\n") + "\n").unwrap();
        git.run(&["add", "b.txt"], None).unwrap();
        git.run(&["commit", "-q", "-m", "Cuarto"], None).unwrap();
        let mut changed = lines.clone();
        changed[1] = "dos".into();
        changed[18] = "diecinueve".into();
        std::fs::write(path.join("b.txt"), changed.join("\n") + "\n").unwrap();
        git.run(&["add", "b.txt"], None).unwrap();
        let request = build_request(&AiAction::ComposeCommits, &git, "English").unwrap();
        assert!(
            request
                .request
                .user
                .contains("b.txt (hunks: b.txt#1, b.txt#2)")
        );
        assert!(request.request.user.contains("### hunk b.txt#2\n@@"));
    }
}
