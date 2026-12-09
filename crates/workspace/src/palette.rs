//! Paleta de comandos y selector rápido (CMD-01, CMD-02).
//!
//! Ctrl+Shift+P (⌘⇧P) lista acciones, pestañas, repos conocidos y ramas del
//! repo activo. Ctrl+P (⌘P) muestra solo pestañas, repos y ramas. El orden
//! lo decide la búsqueda difusa de `freekraken_fuzzy`; el componente de
//! gpui-kit pinta la lista y gestiona el teclado.

#![allow(
    clippy::too_many_lines,
    reason = "listas de entradas y render declarativos"
)]

use std::path::PathBuf;

use freekraken_fuzzy::Fuzzy;
use freekraken_git::Oid;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::NodeId;
use freekraken_ui::IconName;
use gpui::component::command::{Command, CommandItem, CommandState};
use gpui::component::{ActiveTheme as _, Icon, h_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Action, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, SharedString, Styled as _, Window, div, px,
};

use crate::Workspace;
use crate::actions::{
    CloseTab, Fetch, FocusFilter, NewBranch, NextTab, OpenRepository, PopStash, PreviousTab, Pull,
    Push, Redo, Refresh, StashChanges, ToggleActivityLog, ToggleFullscreen, ToggleLeftPanel,
    ToggleRightPanel, ToggleTheme, Undo, ZoomIn, ZoomOut, ZoomReset,
};

const WIDTH: f32 = 560.0;

/// Qué muestra la paleta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    /// Todo: acciones, pestañas, repos y ramas.
    Commands,
    /// Solo destinos: pestañas, repos y ramas.
    QuickOpen,
    /// Archivos del commit actual: abre su historial (HIST-03).
    Files,
    /// Solo repos: pestañas abiertas y repos conocidos (CMD-02).
    Repos,
    /// Solo ramas del repo activo: cambiar a una (BR-11).
    Branches,
    /// Archivos del commit actual: abre su blame («Blame <archivo>»).
    Blame,
}

/// Lo que hace una entrada al confirmarla.
enum Target {
    Action(Box<dyn Action>),
    Home,
    Tab(usize),
    Repo(PathBuf),
    Commit(Oid),
    /// Historial de un archivo hasta este commit.
    FileHistory(Oid, PathBuf),
    /// Blame de un archivo en este commit.
    Blame(Oid, PathBuf),
    /// Abrir la paleta en otro modo (comandos con parámetro).
    Palette(PaletteMode),
    /// Cambiar a la rama local.
    Checkout(String),
    /// Cambiar a una rama remota (con su rama local de seguimiento).
    CheckoutRemote {
        remote: String,
        name: String,
    },
    /// Cambiar de perfil (`None`: el predeterminado).
    Profile(Option<String>),
    Plugin(crate::plugins::PluginAction),
}

struct Entry {
    /// Clave del texto, en las acciones (decide si se ofrecen).
    key: Option<&'static str>,
    label: String,
    /// Texto secundario (ruta, tipo de ref).
    detail: Option<String>,
    icon: IconName,
    target: Target,
}

/// Estado de la paleta abierta.
pub(crate) struct Palette {
    mode: PaletteMode,
    state: Entity<CommandState>,
    entries: Vec<Entry>,
    /// Índices de `entries` que coinciden, en orden de relevancia.
    filtered: Vec<usize>,
}

impl Workspace {
    pub fn toggle_palette(
        &mut self,
        mode: PaletteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.as_ref().is_some_and(|p| p.mode == mode) {
            self.close_palette(window, cx);
            return;
        }
        let entries = self.palette_entries(mode, cx);
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        self.palette = Some(Palette {
            mode,
            state,
            filtered: (0..entries.len()).collect(),
            entries,
        });
        cx.notify();
    }

    pub fn is_palette_open(&self) -> bool {
        self.palette.is_some()
    }

    /// Etiquetas visibles en la paleta, en orden (para tests).
    pub fn palette_labels(&self) -> Vec<String> {
        self.palette.as_ref().map_or_else(Vec::new, |p| {
            p.filtered
                .iter()
                .map(|&i| p.entries[i].label.clone())
                .collect()
        })
    }

    /// Escribe en el buscador de la paleta (para tests).
    pub fn set_palette_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = &self.palette {
            let query = query.to_owned();
            palette
                .state
                .update(cx, |state, cx| state.set_query(query, window, cx));
        }
    }

    /// Ejecuta la entrada visible `row` (para tests y el teclado).
    pub fn confirm_palette(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = self.palette.take() else {
            return;
        };
        let Some(entry) = palette
            .filtered
            .get(row)
            .and_then(|&ix| palette.entries.into_iter().nth(ix))
        else {
            cx.notify();
            return;
        };
        window.focus(&self.focus_handle, cx);
        match entry.target {
            Target::Action(action) => {
                self.services
                    .usage
                    .record(&freekraken_telemetry::UsageEvent::CommandInvoked {
                        command: action.name(),
                    });
                window.dispatch_action(action, cx);
            }
            Target::Home => self.show_home(window, cx),
            Target::Tab(ix) => self.activate_tab(ix, window, cx),
            Target::Repo(path) => self.open_paths(vec![path], window, cx),
            Target::FileHistory(start, path) => {
                self.home.open = false;
                self.open_file_history(start, path, window, cx);
            }
            Target::Blame(commit, path) => {
                self.home.open = false;
                self.open_blame(commit, path, window, cx);
            }
            Target::Palette(mode) => {
                self.toggle_palette(mode, window, cx);
                return;
            }
            Target::Checkout(name) => self.checkout_branch(&name, cx),
            Target::CheckoutRemote { remote, name } => self.checkout_remote(&remote, &name, cx),
            Target::Profile(profile) => self.switch_profile(profile, cx),
            Target::Plugin(action) => self.run_plugin_action(action, window, cx),
            Target::Commit(oid) => {
                self.home.open = false;
                if let Some(tab) = self.active_tab() {
                    let (graph, repo) = (tab.graph.clone(), tab.repo.clone());
                    repo.update(cx, |repo, cx| repo.select(NodeId::Commit(oid), cx));
                    self.home.open = false;
                    let focus = graph.focus_handle(cx);
                    window.focus(&focus, cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn filter_palette(&mut self, query: &str, cx: &mut Context<Self>) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        let keys: Vec<String> = palette
            .entries
            .iter()
            .map(|e| match &e.detail {
                Some(detail) => format!("{} {detail}", e.label),
                None => e.label.clone(),
            })
            .collect();
        palette.filtered = Fuzzy::new()
            .rank(query, keys.iter().map(String::as_str))
            .into_iter()
            .map(|m| m.index)
            .collect();
        cx.notify();
    }

    /// Si la acción `key` tiene sentido ahora: sin repo no se ofrecen las
    /// de Git, sin operación a medias no se ofrece continuarla, etc.
    fn palette_offers(&self, key: &str, cx: &gpui::App) -> bool {
        let tab = self.active_tab();
        let repo = tab.map(|tab| tab.repo.read(cx));
        let snapshot = repo.and_then(|r| r.snapshot());
        let in_progress = snapshot
            .and_then(|s| s.in_progress.as_ref())
            .map(|p| p.kind);
        let hosting = self.active_hosting().is_some_and(|h| h.account.is_some());
        match key {
            "palette.continue" | "palette.abort" => in_progress.is_some(),
            "palette.skip" => matches!(
                in_progress,
                Some(
                    freekraken_git::InProgressKind::Rebase
                        | freekraken_git::InProgressKind::CherryPick
                        | freekraken_git::InProgressKind::Revert
                )
            ),
            "palette.stash" => snapshot.is_some_and(|s| !s.working.is_clean()),
            "palette.pop" => snapshot.is_some_and(|s| !s.refs.stashes.is_empty()),
            "palette.undo" => repo.is_some_and(|r| r.undo_label().is_some()),
            "palette.redo" => repo.is_some_and(|r| r.redo_label().is_some()),
            "palette.update_submodules" => snapshot.is_some_and(|s| !s.refs.submodules.is_empty()),
            "palette.push" | "palette.pull" | "palette.fetch" => {
                snapshot.is_some_and(|s| !s.refs.remotes.is_empty())
            }
            "palette.publish" => snapshot.is_some_and(|s| s.refs.remotes.is_empty()),
            "palette.create_pull" | "palette.create_issue" | "palette.fork" => hosting,
            "palette.ai_commit" | "palette.ai_explain" | "palette.ai_explain_branch" => {
                tab.is_some() && self.settings.ai.enabled
            }
            "palette.ai_compose" => {
                self.settings.ai.enabled && snapshot.is_some_and(|s| !s.working.staged.is_empty())
            }
            "palette.ai_stash" => {
                self.settings.ai.enabled && snapshot.is_some_and(|s| !s.working.is_clean())
            }
            "palette.ai_explain_working" => {
                self.settings.ai.enabled && snapshot.is_some_and(|s| !s.working.is_clean())
            }
            "palette.ai_explain_range" => {
                self.settings.ai.enabled && repo.is_some_and(|r| r.comparison().pair().is_some())
            }
            "palette.ai_resolve" => {
                self.settings.ai.enabled && !self.conflicted_files(cx).is_empty()
            }
            "palette.switch_profile" => self.services.profiles.is_some(),
            "jj.init_palette" => {
                tab.is_some_and(|tab| tab.jj.root.is_none())
                    && repo.is_some_and(|r| r.reader().info().workdir.is_some())
            }
            "palette.next_tab" | "palette.previous_tab" => self.tabs.len() > 1,
            "palette.refresh"
            | "palette.new_branch"
            | "palette.switch_branch"
            | "palette.apply_patch"
            | "palette.lfs_pull"
            | "palette.terminal"
            | "palette.new_terminal"
            | "palette.open_editor"
            | "palette.open_difftool"
            | "palette.open_terminal"
            | "palette.reveal"
            | "palette.maintenance"
            | "palette.gc"
            | "palette.agents"
            | "palette.new_task"
            | "palette.close_tab"
            | "palette.repo_settings"
            | "palette.filter_refs"
            | "palette.blame_file"
            | "palette.new_file" => tab.is_some(),
            _ => true,
        }
    }

    fn palette_entries(&self, mode: PaletteMode, cx: &gpui::App) -> Vec<Entry> {
        if matches!(mode, PaletteMode::Files | PaletteMode::Blame) {
            return self.file_entries(mode, cx);
        }
        if mode == PaletteMode::Branches {
            return self.branch_entries(cx);
        }
        let mut entries = Vec::new();
        if mode == PaletteMode::Commands {
            let action = |key: &'static str, icon: IconName, action: Box<dyn Action>| Entry {
                key: Some(key),
                label: t(key),
                detail: None,
                icon,
                target: Target::Action(action),
            };
            entries.extend([
                action(
                    "palette.open_repo",
                    IconName::FolderOpen,
                    Box::new(OpenRepository),
                ),
                Entry {
                    key: None,
                    label: t("palette.home"),
                    detail: None,
                    icon: IconName::House,
                    target: Target::Home,
                },
                action("palette.refresh", IconName::RefreshCw, Box::new(Refresh)),
                action("palette.fetch", IconName::RefreshCw, Box::new(Fetch)),
                action("palette.pull", IconName::ArrowDownToLine, Box::new(Pull)),
                action("palette.push", IconName::ArrowUpFromLine, Box::new(Push)),
                action(
                    "palette.new_branch",
                    IconName::GitBranch,
                    Box::new(NewBranch),
                ),
                action(
                    "palette.switch_branch",
                    IconName::GitBranch,
                    Box::new(crate::actions::SwitchBranch),
                ),
                action(
                    "palette.switch_repo",
                    IconName::FolderGit2,
                    Box::new(crate::actions::SwitchRepository),
                ),
                action(
                    "palette.clone",
                    IconName::Download,
                    Box::new(crate::actions::CloneRepository),
                ),
                action(
                    "palette.init",
                    IconName::FolderPlus,
                    Box::new(crate::actions::InitRepository),
                ),
                action(
                    "palette.merge_branch",
                    IconName::GitMerge,
                    Box::new(crate::actions::MergeBranch),
                ),
                action(
                    "palette.compare_branch",
                    IconName::GitCompare,
                    Box::new(crate::actions::CompareBranch),
                ),
                action(
                    "palette.update_default",
                    IconName::GitMerge,
                    Box::new(crate::actions::UpdateFromDefault),
                ),
                action(
                    "palette.rebase_branch",
                    IconName::GitBranch,
                    Box::new(crate::actions::RebaseBranch),
                ),
                action(
                    "palette.continue",
                    IconName::Play,
                    Box::new(crate::actions::ContinueOperation),
                ),
                action(
                    "palette.abort",
                    IconName::Ban,
                    Box::new(crate::actions::AbortOperation),
                ),
                action(
                    "palette.skip",
                    IconName::SkipForward,
                    Box::new(crate::actions::SkipCommit),
                ),
                action(
                    "palette.apply_patch",
                    IconName::FileText,
                    Box::new(crate::actions::ApplyPatchFile),
                ),
                action(
                    "palette.apply_patch_worktree",
                    IconName::FileText,
                    Box::new(crate::actions::ApplyPatchToWorkingTree),
                ),
                action(
                    "palette.repo_settings",
                    IconName::Settings,
                    Box::new(crate::actions::RepoSettings),
                ),
                action(
                    "palette.update_submodules",
                    IconName::Package,
                    Box::new(crate::actions::UpdateSubmodules),
                ),
                action(
                    "palette.lfs_pull",
                    IconName::ArrowDownToLine,
                    Box::new(crate::actions::LfsPull),
                ),
                action(
                    "palette.launchpad",
                    IconName::Inbox,
                    Box::new(crate::actions::ToggleLaunchpad),
                ),
                action(
                    "palette.agents",
                    IconName::Bot,
                    Box::new(crate::actions::ToggleAgents),
                ),
                action(
                    "palette.new_task",
                    IconName::Plus,
                    Box::new(crate::actions::NewAgentTask),
                ),
                action(
                    "palette.accounts",
                    IconName::User,
                    Box::new(crate::actions::ManageAccounts),
                ),
                action(
                    "palette.ssh_keys",
                    IconName::KeyRound,
                    Box::new(crate::actions::ManageSshKeys),
                ),
                action(
                    "palette.issue_tracker",
                    IconName::CircleDot,
                    Box::new(crate::actions::ConfigureIssueTracker),
                ),
                action(
                    "palette.refresh_hosting",
                    IconName::RefreshCw,
                    Box::new(crate::actions::RefreshHosting),
                ),
                action(
                    "palette.create_pull",
                    IconName::GitPullRequestArrow,
                    Box::new(crate::actions::CreatePullRequest),
                ),
                action(
                    "palette.create_issue",
                    IconName::CircleAlert,
                    Box::new(crate::actions::CreateIssue),
                ),
                action(
                    "palette.publish",
                    IconName::Cloud,
                    Box::new(crate::actions::PublishRepository),
                ),
                action(
                    "palette.fork",
                    IconName::GitFork,
                    Box::new(crate::actions::ForkRepository),
                ),
                action(
                    "palette.terminal",
                    IconName::SquareTerminal,
                    Box::new(crate::actions::ToggleTerminal),
                ),
                action(
                    "palette.new_terminal",
                    IconName::Plus,
                    Box::new(crate::actions::NewTerminal),
                ),
                action(
                    "palette.open_editor",
                    IconName::ExternalLink,
                    Box::new(crate::actions::OpenInEditor),
                ),
                action(
                    "palette.open_difftool",
                    IconName::ExternalLink,
                    Box::new(crate::actions::OpenInDiffTool),
                ),
                action(
                    "palette.open_terminal",
                    IconName::SquareTerminal,
                    Box::new(crate::actions::OpenInTerminal),
                ),
                action(
                    "palette.reveal",
                    IconName::FolderOpen,
                    Box::new(crate::actions::RevealRepository),
                ),
                action(
                    "palette.maintenance",
                    IconName::Package,
                    Box::new(crate::actions::RunMaintenance),
                ),
                action(
                    "palette.gc",
                    IconName::Package,
                    Box::new(crate::actions::RunGc),
                ),
                action(
                    "palette.ai_commit",
                    IconName::Sparkles,
                    Box::new(crate::actions::GenerateCommitMessage),
                ),
                action(
                    "palette.ai_explain",
                    IconName::Sparkles,
                    Box::new(crate::actions::ExplainCommit),
                ),
                action(
                    "palette.ai_explain_range",
                    IconName::Sparkles,
                    Box::new(crate::actions::ExplainRange),
                ),
                action(
                    "palette.ai_explain_working",
                    IconName::Sparkles,
                    Box::new(crate::actions::ExplainWorkingChanges),
                ),
                action(
                    "palette.ai_explain_branch",
                    IconName::Sparkles,
                    Box::new(crate::actions::ExplainBranch),
                ),
                action(
                    "palette.ai_compose",
                    IconName::Sparkles,
                    Box::new(crate::actions::ComposeCommits),
                ),
                action(
                    "palette.ai_stash",
                    IconName::Sparkles,
                    Box::new(crate::actions::AiStashChanges),
                ),
                action(
                    "palette.ai_resolve",
                    IconName::Sparkles,
                    Box::new(crate::actions::AiResolveConflict),
                ),
                action(
                    "palette.new_file",
                    IconName::FilePlus,
                    Box::new(crate::actions::NewFile),
                ),
                Entry {
                    key: Some("palette.blame_file"),
                    label: t("palette.blame_file"),
                    detail: None,
                    icon: IconName::FileText,
                    target: Target::Palette(PaletteMode::Blame),
                },
                action(
                    "palette.switch_profile",
                    IconName::User,
                    Box::new(crate::actions::SwitchProfile),
                ),
                action(
                    "palette.ai_key",
                    IconName::KeyRound,
                    Box::new(crate::actions::SetAiKey),
                ),
                action(
                    "palette.preferences",
                    IconName::Settings,
                    Box::new(crate::actions::OpenPreferences),
                ),
                action(
                    "palette.shortcuts",
                    IconName::Keyboard,
                    Box::new(crate::actions::ShowShortcuts),
                ),
                action(
                    "palette.choose_theme",
                    IconName::Sun,
                    Box::new(crate::actions::ChooseTheme),
                ),
                action(
                    "palette.welcome",
                    IconName::Star,
                    Box::new(crate::actions::ShowWelcome),
                ),
                action(
                    "palette.tutorial",
                    IconName::FolderGit2,
                    Box::new(crate::actions::OpenTutorial),
                ),
                action(
                    "palette.about",
                    IconName::Info,
                    Box::new(crate::actions::ShowAbout),
                ),
                action("palette.stash", IconName::Archive, Box::new(StashChanges)),
                action("palette.pop", IconName::ArchiveRestore, Box::new(PopStash)),
                action("palette.undo", IconName::Undo2, Box::new(Undo)),
                action("palette.redo", IconName::Redo2, Box::new(Redo)),
                action(
                    "jj.palette",
                    IconName::GitCommitHorizontal,
                    Box::new(crate::jj::ToggleJjView),
                ),
                action(
                    "jj.init_palette",
                    IconName::GitCommitHorizontal,
                    Box::new(crate::jj::InitJj),
                ),
                action("palette.close_tab", IconName::X, Box::new(CloseTab)),
                action(
                    "palette.next_tab",
                    IconName::ChevronRight,
                    Box::new(NextTab),
                ),
                action(
                    "palette.previous_tab",
                    IconName::ArrowLeft,
                    Box::new(PreviousTab),
                ),
                action(
                    "palette.toggle_left",
                    IconName::PanelLeft,
                    Box::new(ToggleLeftPanel),
                ),
                action(
                    "palette.toggle_right",
                    IconName::PanelRight,
                    Box::new(ToggleRightPanel),
                ),
                action(
                    "palette.toggle_activity",
                    IconName::Activity,
                    Box::new(ToggleActivityLog),
                ),
                action(
                    "palette.filter_refs",
                    IconName::Search,
                    Box::new(FocusFilter),
                ),
                action(
                    "palette.toggle_theme",
                    IconName::Moon,
                    Box::new(ToggleTheme),
                ),
                action(
                    "palette.fullscreen",
                    IconName::Layers,
                    Box::new(ToggleFullscreen),
                ),
                action("palette.zoom_in", IconName::Plus, Box::new(ZoomIn)),
                action("palette.zoom_out", IconName::ChevronDown, Box::new(ZoomOut)),
                action("palette.zoom_reset", IconName::Rows2, Box::new(ZoomReset)),
            ]);
            entries.retain(|entry| entry.key.is_none_or(|key| self.palette_offers(key, cx)));
            entries.extend(self.parameterized_entries(cx));
            entries.extend(self.plugin_palette_entries().into_iter().map(
                |(label, detail, action)| Entry {
                    key: None,
                    label,
                    detail: (!detail.is_empty()).then_some(detail),
                    icon: IconName::Puzzle,
                    target: Target::Plugin(action),
                },
            ));
        }
        let titles = self.tab_titles(cx);
        for (ix, title) in titles.into_iter().enumerate() {
            entries.push(Entry {
                key: None,
                label: title,
                detail: Some(t("palette.kind_tab")),
                icon: IconName::FolderGit2,
                target: Target::Tab(ix),
            });
        }
        let open: Vec<PathBuf> = self.open_repo_paths(cx);
        for repo in &self.home.repos {
            let path = PathBuf::from(&repo.path);
            if open.contains(&path) || repo.missing {
                continue;
            }
            entries.push(Entry {
                key: None,
                label: repo.display_name().to_owned(),
                detail: Some(repo.path.clone()),
                icon: IconName::FolderOpen,
                target: Target::Repo(path),
            });
        }
        if mode == PaletteMode::Repos {
            return entries;
        }
        if let Some(snapshot) = self
            .active_tab()
            .and_then(|t| t.repo.read(cx).snapshot().cloned())
        {
            let refs = &snapshot.refs;
            for branch in &refs.branches {
                entries.push(Entry {
                    key: None,
                    label: branch.name.clone(),
                    detail: Some(t("palette.kind_branch")),
                    icon: IconName::GitBranch,
                    target: Target::Commit(branch.target),
                });
            }
            for branch in &refs.remote_branches {
                entries.push(Entry {
                    key: None,
                    label: branch.short_name(),
                    detail: Some(t("palette.kind_remote")),
                    icon: IconName::Cloud,
                    target: Target::Commit(branch.target),
                });
            }
            for tag in &refs.tags {
                entries.push(Entry {
                    key: None,
                    label: tag.name.clone(),
                    detail: Some(t("palette.kind_tag")),
                    icon: IconName::Tag,
                    target: Target::Commit(tag.target),
                });
            }
        }
        entries
    }

    /// Ramas del repo activo para cambiar a una: las locales (la actual
    /// marcada) y las remotas sin rama local del mismo nombre.
    fn branch_entries(&self, cx: &gpui::App) -> Vec<Entry> {
        let Some(snapshot) = self
            .active_tab()
            .and_then(|t| t.repo.read(cx).snapshot().cloned())
        else {
            return Vec::new();
        };
        let refs = &snapshot.refs;
        let mut entries: Vec<Entry> = refs
            .branches
            .iter()
            .map(|branch| Entry {
                key: None,
                label: branch.name.clone(),
                detail: Some(if branch.is_head {
                    t("palette.current_branch")
                } else {
                    t("palette.kind_branch")
                }),
                icon: IconName::GitBranch,
                target: if branch.is_head {
                    Target::Commit(branch.target)
                } else {
                    Target::Checkout(branch.name.clone())
                },
            })
            .collect();
        entries.extend(
            refs.remote_branches
                .iter()
                .filter(|r| r.name != "HEAD" && !refs.branches.iter().any(|b| b.name == r.name))
                .map(|r| Entry {
                    key: None,
                    label: r.short_name(),
                    detail: Some(t("palette.kind_remote")),
                    icon: IconName::Cloud,
                    target: Target::CheckoutRemote {
                        remote: r.remote.clone(),
                        name: r.name.clone(),
                    },
                }),
        );
        entries
    }

    /// Archivos del commit seleccionado (o de HEAD): abren su historial o,
    /// en el modo `Blame`, su blame.
    fn file_entries(&self, mode: PaletteMode, cx: &gpui::App) -> Vec<Entry> {
        let Some(tab) = self.active_tab() else {
            return Vec::new();
        };
        let repo = tab.repo.read(cx);
        let selected = match repo.selected() {
            Some(NodeId::Commit(oid)) => Some(oid),
            _ => None,
        };
        let Some(start) = selected.or_else(|| repo.snapshot()?.refs.head.oid()) else {
            return Vec::new();
        };
        let paths = repo.reader().tree_paths(start).unwrap_or_else(|err| {
            tracing::warn!(%err, "no se pudieron listar los archivos");
            Vec::new()
        });
        paths
            .into_iter()
            .map(|path| {
                let name = path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let detail = Some(path.to_string_lossy().into_owned());
                if mode == PaletteMode::Blame {
                    Entry {
                        key: None,
                        label: t_with("palette.blame_of", &[("file", &name)]),
                        detail,
                        icon: IconName::FileText,
                        target: Target::Blame(start, path),
                    }
                } else {
                    Entry {
                        key: None,
                        label: name,
                        detail,
                        icon: IconName::File,
                        target: Target::FileHistory(start, path),
                    }
                }
            })
            .collect()
    }

    /// Comandos con parámetro: «Checkout <rama>» por cada rama local que no
    /// es la actual y «Cambiar a perfil <nombre>» por cada perfil que no está
    /// en uso.
    fn parameterized_entries(&self, cx: &gpui::App) -> Vec<Entry> {
        let mut entries = Vec::new();
        if let Some(snapshot) = self
            .active_tab()
            .and_then(|t| t.repo.read(cx).snapshot().cloned())
            && snapshot.in_progress.is_none()
        {
            for branch in snapshot.refs.branches.iter().filter(|b| !b.is_head) {
                entries.push(Entry {
                    key: None,
                    label: t_with("palette.checkout_branch", &[("branch", &branch.name)]),
                    detail: None,
                    icon: IconName::GitBranch,
                    target: Target::Checkout(branch.name.clone()),
                });
            }
        }
        if let Some(profiles) = &self.services.profiles {
            let names = std::iter::once(None).chain(profiles.names().into_iter().map(Some));
            for profile in names.filter(|name| *name != profiles.current) {
                let label = profile.clone().unwrap_or_else(|| t("profiles.default"));
                entries.push(Entry {
                    key: None,
                    label: t_with("palette.switch_to_profile", &[("profile", &label)]),
                    detail: None,
                    icon: IconName::User,
                    target: Target::Profile(profile),
                });
            }
        }
        entries
    }

    pub(crate) fn render_palette(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let palette = self.palette.as_ref()?;
        let view = cx.entity();
        let theme = cx.theme().clone();
        let items = palette.filtered.iter().map(|&ix| {
            let entry = &palette.entries[ix];
            let item = CommandItem::new()
                .label(entry.label.clone())
                .icon(Icon::new(entry.icon));
            match (&entry.target, &entry.detail) {
                // Las acciones las ejecuta `confirm_palette`, no el componente.
                (Target::Action(_), _) | (_, None) => item,
                (_, Some(detail)) => {
                    let label: SharedString = entry.label.clone().into();
                    let detail: SharedString = detail.clone().into();
                    let icon = entry.icon;
                    item.child(move |_, cx| {
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(Icon::new(icon).text_color(cx.theme().muted_foreground))
                            .child(div().flex_shrink_0().child(label.clone()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(detail.clone()),
                            )
                    })
                }
            }
        });
        let placeholder = match palette.mode {
            PaletteMode::Commands => t("palette.placeholder"),
            PaletteMode::QuickOpen => t("palette.quick_placeholder"),
            PaletteMode::Files => t("palette.files_placeholder"),
            PaletteMode::Repos => t("palette.repos_placeholder"),
            PaletteMode::Branches => t("palette.branches_placeholder"),
            PaletteMode::Blame => t("palette.blame_placeholder"),
        };
        let (query_view, confirm_view, cancel_view, outside_view) =
            (view.clone(), view.clone(), view.clone(), view);
        let count = palette.filtered.len();
        Some(
            div()
                .id("palette-overlay")
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(px(72.))
                .bg(gpui::black().opacity(0.2))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    outside_view.update(cx, |this, cx| this.close_palette(window, cx));
                })
                .child(
                    div()
                        .id("palette")
                        .w(px(WIDTH))
                        .max_h(px(440.))
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .shadow_lg()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Command::new(&palette.state)
                                .filterable(false)
                                .placeholder(placeholder)
                                .max_h(px(400.))
                                .items(items)
                                .empty(|_, _, _| div().p_3().text_sm().child(t("palette.empty")))
                                .on_query(move |query, _, cx| {
                                    let query = query.to_owned();
                                    query_view
                                        .update(cx, |this, cx| this.filter_palette(&query, cx));
                                })
                                .on_confirm(move |index, window, cx| {
                                    confirm_view.update(cx, |this, cx| {
                                        this.confirm_palette(index.row, window, cx);
                                    });
                                })
                                .on_cancel(move |window, cx| {
                                    cancel_view
                                        .update(cx, |this, cx| this.close_palette(window, cx));
                                }),
                        )
                        .when(count > 0, |this| {
                            this.child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(freekraken_i18n::t_count("palette.count", count, &[])),
                            )
                        }),
                ),
        )
    }
}
