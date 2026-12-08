//! Lo que se lee de cada repo aparte del snapshot: gitflow, sparse
//! checkout y la predicción de conflictos con la rama objetivo que se
//! muestra en la barra (OP-14, OP-15, REPO-18).

use std::path::PathBuf;
use std::rc::Rc;

use freekraken_git::Oid;
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::{
    FinishOptions, FlowKind, GitflowConfig, MergeMode, Operation, RepoSnapshot, Repository,
};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    Styled as _, Window,
};

use crate::Workspace;
use crate::sequence::default_branch;

/// Estado aparte de cada repo abierto.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RepoExtras {
    pub gitflow: Option<GitflowConfig>,
    /// Directorios del sparse checkout, si está activado.
    pub sparse: Option<Vec<String>>,
    /// Rama objetivo elegida a mano (si no, la rama por defecto del remoto).
    pub target: Option<String>,
    pub prediction: Prediction,
    /// Rama de gitflow cuyo final se detuvo por conflictos.
    pub gitflow_pending: Option<String>,
    /// Si el repo es un clon superficial.
    pub shallow: bool,
    /// Estado de cada submódulo (SUB-01, SUB-02).
    pub submodules: Vec<freekraken_repo_state::SubmoduleStatus>,
    /// Patrones seguidos por LFS en el `.gitattributes` de la raíz.
    pub lfs_patterns: Vec<String>,
    /// Archivos que han estado en conflicto en la operación a medias: los
    /// que ya no lo están se muestran como resueltos (CONF-01).
    pub conflicts_seen: Vec<PathBuf>,
    /// La lista de archivos en conflicto está plegada.
    pub conflicts_folded: bool,
    /// Worktrees, submódulos y LFS que se leen aparte (WT-02, SUB-02,
    /// LFS-01, LFS-02).
    pub structure: crate::modules_ui::StructureExtras,
    /// HEAD y punta del objetivo de la última predicción.
    key: Option<(Oid, Oid)>,
}

/// Lo que se sabe de los conflictos con la rama objetivo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Prediction {
    /// Sin rama objetivo (o con una operación a medias).
    #[default]
    None,
    Computing {
        target: String,
    },
    /// La rama actual ya contiene la objetivo.
    UpToDate {
        target: String,
    },
    Clean {
        target: String,
    },
    Conflicts {
        target: String,
        files: Vec<PathBuf>,
    },
}

impl Prediction {
    pub fn target(&self) -> Option<&str> {
        match self {
            Prediction::None => None,
            Prediction::Computing { target }
            | Prediction::UpToDate { target }
            | Prediction::Clean { target }
            | Prediction::Conflicts { target, .. } => Some(target),
        }
    }
}

/// Nombre y punta de la rama objetivo: la elegida o la rama por defecto del
/// remoto. Nunca la propia rama actual.
pub(crate) fn prediction_target(
    snapshot: &RepoSnapshot,
    chosen: Option<&str>,
) -> Option<(String, Oid)> {
    let name = chosen
        .map(str::to_owned)
        .or_else(|| default_branch(snapshot))?;
    if snapshot.refs.head.branch_name() == Some(name.as_str()) {
        return None;
    }
    let refs = &snapshot.refs;
    let tip = refs
        .branches
        .iter()
        .find(|b| b.name == name)
        .map(|b| b.target)
        .or_else(|| {
            refs.remote_branches
                .iter()
                .find(|b| b.short_name() == name)
                .map(|b| b.target)
        })?;
    Some((name, tip))
}

/// Lo que se lee aparte del snapshot en segundo plano.
type Extras = (
    Option<GitflowConfig>,
    Option<Vec<String>>,
    Option<String>,
    bool,
    Vec<freekraken_repo_state::SubmoduleStatus>,
    Vec<String>,
);

/// Gitflow, sparse checkout, gitflow a medias, clon superficial, estado
/// de los submódulos y patrones de LFS (bloqueante). `submodules` evita llamar a git si el
/// repo no tiene ninguno.
fn read_extras(git: &freekraken_git_cli::GitCli, submodules: bool) -> Extras {
    let gitflow = git.gitflow_config().ok().flatten();
    let pending = gitflow.as_ref().and_then(|config| {
        let pending = git.gitflow_pending()?;
        Some(format!("{}{}", pending.kind.prefix(config), pending.name))
    });
    let shallow = git.is_shallow().unwrap_or(false);
    let submodules = if submodules {
        git.submodule_status().unwrap_or_default()
    } else {
        Vec::new()
    };
    (
        gitflow,
        git.sparse_checkout().ok().flatten(),
        pending,
        shallow,
        submodules,
        git.lfs_tracked_patterns(),
    )
}

/// Ramas que se ofrecen como objetivo: primero la por defecto, después las
/// locales y las remotas (sin la actual).
fn target_candidates(snapshot: &RepoSnapshot) -> Vec<String> {
    let refs = &snapshot.refs;
    let current = refs.head.branch_name();
    let mut names: Vec<String> = default_branch(snapshot).into_iter().collect();
    names.extend(
        refs.branches
            .iter()
            .map(|b| b.name.clone())
            .filter(|n| Some(n.as_str()) != current),
    );
    names.extend(
        refs.remote_branches
            .iter()
            .map(freekraken_git::RemoteBranch::short_name),
    );
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert(n.clone()));
    names.truncate(20);
    names
}

impl Workspace {
    fn extras_of(&self, repo: &Entity<Repository>) -> Option<&RepoExtras> {
        self.extras.get(&repo.entity_id())
    }

    /// Predicción de conflictos del repo activo con su rama objetivo.
    pub fn conflict_prediction(&self) -> Prediction {
        self.active_tab()
            .and_then(|tab| self.extras_of(&tab.repo))
            .map_or_default(|e| e.prediction.clone())
    }

    /// Configuración de gitflow del repo activo, si está inicializado.
    pub fn gitflow(&self) -> Option<GitflowConfig> {
        self.active_tab()
            .and_then(|tab| self.extras_of(&tab.repo))
            .and_then(|e| e.gitflow.clone())
    }

    /// Rama de gitflow que se terminará al continuar la operación a medias
    /// del repo activo.
    pub(crate) fn gitflow_pending_branch(&self) -> Option<String> {
        self.active_tab()
            .and_then(|tab| self.extras_of(&tab.repo))
            .and_then(|e| e.gitflow_pending.clone())
    }

    /// Directorios del sparse checkout del repo de la pestaña `ix`.
    pub fn sparse_dirs(&self, ix: usize, _: &App) -> Option<Vec<String>> {
        let tab = self.tabs.get(ix)?;
        self.extras_of(&tab.repo).and_then(|e| e.sparse.clone())
    }

    /// Si el repo de la pestaña `ix` es un clon superficial.
    pub fn is_shallow(&self, ix: usize) -> bool {
        self.tabs
            .get(ix)
            .and_then(|tab| self.extras_of(&tab.repo))
            .is_some_and(|e| e.shallow)
    }

    /// Elige la rama objetivo de la predicción del repo activo.
    pub fn set_prediction_target(&mut self, target: Option<String>, cx: &mut Context<Self>) {
        let Some(repo) = self.active_tab().map(|tab| tab.repo.clone()) else {
            return;
        };
        let saved = self
            .tabs
            .iter()
            .find(|tab| tab.repo == repo)
            .and_then(|tab| tab.db_id);
        if let Some(db_id) = saved
            && let Err(err) = freekraken_db::repo_settings::set(
                &self.services.db,
                db_id,
                freekraken_db::repo_settings::PREDICTION_TARGET,
                target.as_deref(),
            )
        {
            tracing::warn!(%err, "no se pudo guardar la rama objetivo");
        }
        let extras = self.extras.entry(repo.entity_id()).or_default();
        extras.target = target;
        extras.key = None;
        self.refresh_extras(&repo, cx);
    }

    /// La rama objetivo que se eligió para `repo` en otra sesión.
    fn saved_prediction_target(&self, repo: &Entity<Repository>) -> Option<String> {
        let db_id = self.tabs.iter().find(|tab| tab.repo == *repo)?.db_id?;
        freekraken_db::repo_settings::get(
            &self.services.db,
            db_id,
            freekraken_db::repo_settings::PREDICTION_TARGET,
        )
        .ok()
        .flatten()
    }

    /// Vuelve a leer gitflow y el sparse checkout y, si cambiaron HEAD o la
    /// rama objetivo, recalcula la predicción (en segundo plano).
    pub(crate) fn refresh_extras(&mut self, repo: &Entity<Repository>, cx: &mut Context<Self>) {
        let id = repo.entity_id();
        if !self.extras.contains_key(&id) {
            let target = self.saved_prediction_target(repo);
            self.extras.insert(
                id,
                RepoExtras {
                    target,
                    ..RepoExtras::default()
                },
            );
        }
        let Some(snapshot) = repo.read(cx).snapshot().cloned() else {
            return;
        };
        let git = repo.read(cx).git().clone();
        let read = {
            let git = git.clone();
            let has_submodules = !snapshot.refs.submodules.is_empty();
            cx.background_spawn(async move { read_extras(&git, has_submodules) })
        };
        cx.spawn(async move |this, cx| {
            let (gitflow, sparse, pending, shallow, submodules, lfs_patterns) = read.await;
            let _ = this.update(cx, |this, cx| {
                let extras = this.extras.entry(id).or_default();
                if extras.gitflow != gitflow
                    || extras.sparse != sparse
                    || extras.gitflow_pending != pending
                    || extras.shallow != shallow
                    || extras.submodules != submodules
                    || extras.lfs_patterns != lfs_patterns
                {
                    extras.gitflow = gitflow;
                    extras.sparse = sparse;
                    extras.gitflow_pending = pending;
                    extras.shallow = shallow;
                    extras.submodules = submodules;
                    extras.lfs_patterns = lfs_patterns;
                    cx.notify();
                }
            });
        })
        .detach();
        crate::op_feedback::track_conflicts(self.extras.entry(id).or_default(), &snapshot);
        self.refresh_structure(repo, &snapshot, cx);

        let extras = self.extras.entry(id).or_default();
        let target = if snapshot.in_progress.is_some() {
            None
        } else {
            prediction_target(&snapshot, extras.target.as_deref())
        };
        let (Some(head), Some((name, tip))) = (snapshot.refs.head.oid(), target) else {
            if extras.prediction != Prediction::None {
                extras.key = None;
                extras.prediction = Prediction::None;
                cx.notify();
            }
            return;
        };
        if extras.key == Some((head, tip)) && extras.prediction.target() == Some(name.as_str()) {
            return;
        }
        extras.key = Some((head, tip));
        if snapshot.head_contains(tip) == Some(true) {
            extras.prediction = Prediction::UpToDate { target: name };
            cx.notify();
            return;
        }
        extras.prediction = Prediction::Computing {
            target: name.clone(),
        };
        cx.notify();
        let task = cx.background_spawn(async move {
            git.predict_conflicts(&head.to_string(), &tip.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(extras) = this.extras.get_mut(&id) else {
                    return;
                };
                if extras.key != Some((head, tip)) {
                    return;
                }
                extras.prediction = match result {
                    Ok(files) if files.is_empty() => Prediction::Clean { target: name },
                    Ok(files) => Prediction::Conflicts {
                        target: name,
                        files,
                    },
                    Err(err) => {
                        tracing::debug!(%err, "no se pudo predecir los conflictos");
                        Prediction::None
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Indicador de la barra: conflictos previstos con la rama objetivo, con
    /// un menú para fusionar, hacer rebase o cambiar de objetivo.
    pub(crate) fn render_prediction(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.active_tab()?;
        let snapshot = tab.repo.read(cx).snapshot().cloned()?;
        let prediction = self.extras_of(&tab.repo)?.prediction.clone();
        let theme = cx.theme();
        let (icon, color, label) = match &prediction {
            Prediction::None => return None,
            Prediction::Computing { target } => (
                IconName::LoaderCircle,
                theme.muted_foreground,
                t_with("predict.computing", &[("target", target)]),
            ),
            Prediction::UpToDate { target } => (
                IconName::Check,
                theme.muted_foreground,
                t_with("predict.up_to_date", &[("target", target)]),
            ),
            Prediction::Clean { target } => (
                IconName::CircleCheck,
                theme.success,
                t_with("predict.clean", &[("target", target)]),
            ),
            Prediction::Conflicts { target, files } => (
                IconName::CircleAlert,
                theme.warning,
                t_count("predict.conflicts", files.len(), &[("target", target)]),
            ),
        };
        let view = cx.entity();
        let current = snapshot
            .refs
            .head
            .branch_name()
            .map_or_else(|| "HEAD".to_owned(), str::to_owned);
        let candidates = target_candidates(&snapshot);
        let chosen = self.extras_of(&tab.repo).and_then(|e| e.target.clone());
        Some(
            Button::new("conflict-prediction")
                .debug_selector(|| "toolbar-prediction".into())
                .ghost()
                .small()
                .icon(Icon::new(icon).text_color(color))
                .label(label)
                .tooltip(t("predict.tip"))
                .dropdown_menu(move |menu, _, _| {
                    prediction_menu(
                        menu,
                        &view,
                        &prediction,
                        &current,
                        &candidates,
                        chosen.as_deref(),
                    )
                })
                .into_any_element(),
        )
    }

    // ── Sparse checkout ───────────────────────────────────────────────────

    /// Pide los directorios del sparse checkout del repo activo.
    pub(crate) fn prompt_sparse_checkout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .active
            .and_then(|ix| self.sparse_dirs(ix, cx))
            .unwrap_or_default()
            .join(" ");
        self.prompt_text(
            t("sparse.title"),
            t("sparse.placeholder"),
            current,
            Rc::new(|this, value, _, cx| {
                this.run_operation(Operation::SparseCheckout(Some(sparse_dirs(&value))), cx);
            }),
            window,
            cx,
        );
    }

    // ── Gitflow ───────────────────────────────────────────────────────────

    /// Pide los nombres y prefijos para inicializar gitflow.
    pub(crate) fn prompt_gitflow_init(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut defaults = GitflowConfig::default();
        if let Some(snapshot) = self
            .active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
            && !snapshot.refs.branches.iter().any(|b| b.name == "main")
            && snapshot.refs.branches.iter().any(|b| b.name == "master")
        {
            defaults.main = "master".into();
        }
        let fields = [
            ("gitflow.main", &defaults.main),
            ("gitflow.develop", &defaults.develop),
            ("gitflow.feature", &defaults.feature),
            ("gitflow.release", &defaults.release),
            ("gitflow.hotfix", &defaults.hotfix),
            ("gitflow.version_tag", &defaults.version_tag),
        ]
        .into_iter()
        .map(|(key, value)| (t(key), value.clone()))
        .collect();
        self.prompt_fields(
            t("gitflow.init_title"),
            fields,
            Rc::new(|this, values, _, cx| {
                let value = |ix: usize| values.get(ix).map_or_default(|v| v.trim().to_owned());
                let config = GitflowConfig {
                    main: value(0),
                    develop: value(1),
                    feature: value(2),
                    release: value(3),
                    hotfix: value(4),
                    version_tag: value(5),
                };
                this.run_operation(Operation::GitflowInit(config), cx);
            }),
            window,
            cx,
        );
    }

    /// Pide el nombre de una feature, release o hotfix y la empieza.
    pub(crate) fn prompt_gitflow_start(
        &mut self,
        kind: FlowKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_text(
            t(start_key(kind)),
            t(if kind.is_versioned() {
                "gitflow.version"
            } else {
                "gitflow.name"
            }),
            String::new(),
            Rc::new(move |this, value, _, cx| {
                let name = value.trim().to_owned();
                if !name.is_empty() {
                    this.run_operation(Operation::GitflowStart { kind, name }, cx);
                }
            }),
            window,
            cx,
        );
    }

    /// Termina una rama de gitflow: confirma y, en una release o un
    /// hotfix, pide el mensaje del tag. Con `keep`, la rama no se borra.
    pub(crate) fn prompt_gitflow_finish(
        &mut self,
        kind: FlowKind,
        name: String,
        rebase: bool,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.gitflow() else { return };
        let branch = format!("{}{name}", kind.prefix(&config));
        if kind.is_versioned() {
            let tag = format!("{}{name}", config.version_tag);
            self.prompt_text(
                t_with(
                    "gitflow.finish_versioned",
                    &[
                        ("branch", &branch),
                        ("main", &config.main),
                        ("develop", &config.develop),
                        ("tag", &tag),
                    ],
                ),
                t("gitflow.tag_message"),
                tag.clone(),
                Rc::new(move |this, message, _, cx| {
                    let options = FinishOptions {
                        tag_message: Some(message),
                        delete_branch: !keep,
                        ..FinishOptions::default()
                    };
                    this.run_operation(
                        Operation::GitflowFinish {
                            kind,
                            name: name.clone(),
                            options,
                        },
                        cx,
                    );
                }),
                window,
                cx,
            );
        } else {
            let op = Operation::GitflowFinish {
                kind,
                name,
                options: FinishOptions {
                    rebase,
                    delete_branch: !keep,
                    ..FinishOptions::default()
                },
            };
            self.confirm(
                op.label(),
                t_with(
                    match (rebase, keep) {
                        (true, _) => "gitflow.finish_feature_rebase",
                        (false, true) => "gitflow.finish_feature_keep",
                        (false, false) => "gitflow.finish_feature",
                    },
                    &[("branch", &branch), ("develop", &config.develop)],
                ),
                t("gitflow.finish"),
                false,
                Rc::new(move |this, _, cx| this.run_operation(op.clone(), cx)),
                window,
                cx,
            );
        }
    }
}

/// Clave del título del diálogo para empezar una rama de `kind`.
pub(crate) fn start_key(kind: FlowKind) -> &'static str {
    match kind {
        FlowKind::Feature => "gitflow.start_feature",
        FlowKind::Release => "gitflow.start_release",
        FlowKind::Hotfix => "gitflow.start_hotfix",
    }
}

/// Ramas de gitflow en curso: tipo, nombre (sin prefijo) y rama completa.
pub(crate) fn gitflow_branches(
    snapshot: &RepoSnapshot,
    config: &GitflowConfig,
) -> Vec<(FlowKind, String, String)> {
    let mut found = Vec::new();
    for kind in FlowKind::ALL {
        let prefix = kind.prefix(config);
        if prefix.is_empty() {
            continue;
        }
        for branch in &snapshot.refs.branches {
            if let Some(name) = branch.name.strip_prefix(prefix)
                && !name.is_empty()
            {
                found.push((kind, name.to_owned(), branch.name.clone()));
            }
        }
    }
    found
}

/// Directorios escritos separados por espacios, comas o saltos de línea.
pub(crate) fn sparse_dirs(text: &str) -> Vec<String> {
    text.split([' ', ',', '\n', '\t'])
        .map(|d| d.trim().trim_matches('/'))
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
        .collect()
}

fn prediction_menu(
    menu: PopupMenu,
    view: &Entity<Workspace>,
    prediction: &Prediction,
    current: &str,
    candidates: &[String],
    chosen: Option<&str>,
) -> PopupMenu {
    let mut menu = menu;
    if let Prediction::Conflicts { files, .. } = prediction {
        menu = menu.label(t("predict.files"));
        for file in files.iter().take(10) {
            menu = menu.item(PopupMenuItem::new(file.display().to_string()).disabled(true));
        }
        if files.len() > 10 {
            menu = menu.item(PopupMenuItem::new("…").disabled(true));
        }
        menu = menu.separator();
    }
    if let Some(target) = prediction.target()
        && !matches!(prediction, Prediction::UpToDate { .. })
    {
        let names = [("name", target), ("current", current)];
        let merge_target = target.to_owned();
        let merge_view = view.clone();
        let rebase_target = target.to_owned();
        let rebase_view = view.clone();
        menu = menu
            .item(
                PopupMenuItem::new(t_with("menu.merge_into", &names)).on_click(
                    move |_, window, cx| {
                        merge_view.update(cx, |this, cx| {
                            this.merge_into_current(
                                merge_target.clone(),
                                MergeMode::Default,
                                window,
                                cx,
                            );
                        });
                    },
                ),
            )
            .item(
                PopupMenuItem::new(t_with("menu.rebase_onto", &names)).on_click(
                    move |_, window, cx| {
                        rebase_view.update(cx, |this, cx| {
                            this.rebase_current_onto(rebase_target.clone(), window, cx);
                        });
                    },
                ),
            )
            .separator();
    }
    menu = menu.label(t("predict.target"));
    let selected = prediction.target().map(str::to_owned);
    for name in candidates {
        let view = view.clone();
        let target = name.clone();
        menu = menu.item(
            PopupMenuItem::new(name.clone())
                .checked(selected.as_deref() == Some(name.as_str()))
                .on_click(move |_, _, cx| {
                    let target = target.clone();
                    view.update(cx, |this, cx| this.set_prediction_target(Some(target), cx));
                }),
        );
    }
    if chosen.is_some() {
        let view = view.clone();
        menu = menu
            .separator()
            .item(
                PopupMenuItem::new(t("predict.default_target")).on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.set_prediction_target(None, cx));
                }),
            );
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_dirs_accept_spaces_commas_and_slashes() {
        assert_eq!(
            sparse_dirs(" docs, /src/app/\nlib  "),
            ["docs", "src/app", "lib"]
        );
        assert!(sparse_dirs("  ").is_empty());
    }
}
