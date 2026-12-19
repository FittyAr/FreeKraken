//! Atajos de teclado: la lista que se ve con Ctrl+/ y los cambios del
//! usuario (`keymap.toml`).
//!
//! Los atajos por defecto los registra cada vista al arrancar. Aquí se
//! guardan esos valores y, cuando cambia `keymap.toml`, se vuelven a
//! registrar con los del usuario en lugar de los que sustituye.

use std::collections::BTreeMap;
use std::rc::Rc;

use freekraken_i18n::{t, t_with};
use freekraken_settings::{FileWatcher, Keymap};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::kbd::Kbd;
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Global, InteractiveElement as _,
    IntoElement, KeyBinding, KeyBindingContextPredicate, Keystroke, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::Workspace;

const LIST_HEIGHT: f32 = 440.0;

/// Acciones por grupo: nombre de la acción y clave de su texto.
const GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "keymap.group_general",
        &[
            ("freekraken::ToggleCommandPalette", "keymap.palette"),
            ("freekraken::QuickOpen", "keymap.quick_open"),
            ("freekraken::ShowShortcuts", "palette.shortcuts"),
            ("freekraken::OpenPreferences", "palette.preferences"),
            ("freekraken::OpenRepository", "palette.open_repo"),
            ("freekraken::CloneRepository", "palette.clone"),
            ("freekraken::InitRepository", "palette.init"),
            ("freekraken::SwitchRepository", "palette.switch_repo"),
            ("freekraken::ShowHome", "palette.home"),
            ("freekraken::NewTab", "keymap.new_tab"),
            ("freekraken::CloseTab", "palette.close_tab"),
            ("freekraken::NextTab", "palette.next_tab"),
            ("freekraken::PreviousTab", "palette.previous_tab"),
            ("freekraken::SelectTab1", "keymap.tab_1"),
            ("freekraken::SelectTab2", "keymap.tab_2"),
            ("freekraken::SelectTab3", "keymap.tab_3"),
            ("freekraken::SelectTab4", "keymap.tab_4"),
            ("freekraken::SelectTab5", "keymap.tab_5"),
            ("freekraken::SelectTab6", "keymap.tab_6"),
            ("freekraken::SelectTab7", "keymap.tab_7"),
            ("freekraken::SelectTab8", "keymap.tab_8"),
            ("freekraken::SelectLastTab", "keymap.last_tab"),
            ("freekraken::ToggleLeftPanel", "palette.toggle_left"),
            ("freekraken::ToggleRightPanel", "palette.toggle_right"),
            ("freekraken::ToggleActivityLog", "palette.toggle_activity"),
            ("freekraken::ToggleTheme", "palette.toggle_theme"),
            ("freekraken::ToggleFullscreen", "palette.fullscreen"),
            ("freekraken::ZoomIn", "palette.zoom_in"),
            ("freekraken::ZoomOut", "palette.zoom_out"),
            ("freekraken::ZoomReset", "palette.zoom_reset"),
            ("freekraken::SwitchProfile", "palette.switch_profile"),
            ("freekraken::ShowAbout", "palette.about"),
            ("freekraken::Quit", "keymap.quit"),
        ],
    ),
    (
        "keymap.group_repo",
        &[
            ("freekraken::Undo", "palette.undo"),
            ("freekraken::Redo", "palette.redo"),
            ("freekraken::Refresh", "palette.refresh"),
            ("freekraken::Fetch", "palette.fetch"),
            ("freekraken::Pull", "palette.pull"),
            ("freekraken::Push", "palette.push"),
            ("freekraken::NewBranch", "palette.new_branch"),
            ("freekraken::SwitchBranch", "palette.switch_branch"),
            ("freekraken::MergeBranch", "palette.merge_branch"),
            ("freekraken::RebaseBranch", "palette.rebase_branch"),
            ("freekraken::CompareBranch", "palette.compare_branch"),
            ("freekraken::UpdateFromDefault", "palette.update_default"),
            ("freekraken::ContinueOperation", "palette.continue"),
            ("freekraken::AbortOperation", "palette.abort"),
            ("freekraken::SkipCommit", "palette.skip"),
            ("freekraken::StashChanges", "palette.stash"),
            ("freekraken::PopStash", "palette.pop"),
            ("freekraken::FocusFilter", "palette.filter_refs"),
            ("freekraken::FindFile", "keymap.find_file"),
            ("freekraken::NewFile", "palette.new_file"),
            ("freekraken::RepoSettings", "palette.repo_settings"),
            ("freekraken::ToggleLaunchpad", "palette.launchpad"),
            ("freekraken::CreatePullRequest", "palette.create_pull"),
            ("freekraken::CreateIssue", "palette.create_issue"),
            ("freekraken::RefreshHosting", "palette.refresh_hosting"),
            ("freekraken::ToggleAgents", "palette.agents"),
            ("freekraken::NewAgentTask", "palette.new_task"),
            ("freekraken::ToggleJjView", "jj.palette"),
        ],
    ),
    (
        "keymap.group_external",
        &[
            ("freekraken::ToggleTerminal", "palette.terminal"),
            ("freekraken::NewTerminal", "palette.new_terminal"),
            ("freekraken::OpenInEditor", "palette.open_editor"),
            ("freekraken::OpenInTerminal", "palette.open_terminal"),
            ("freekraken::RevealRepository", "palette.reveal"),
            ("freekraken::OpenInDiffTool", "palette.open_difftool"),
        ],
    ),
    (
        "keymap.group_changes",
        &[
            ("freekraken_daily::StageSelection", "keymap.stage_selection"),
            (
                "freekraken_daily::UnstageSelection",
                "keymap.unstage_selection",
            ),
            (
                "freekraken_daily::DiscardSelection",
                "keymap.discard_selection",
            ),
            ("freekraken_daily::SelectAllFiles", "keymap.select_files"),
            ("freekraken_daily::ToggleWipTree", "wip.tree_view"),
            ("freekraken::StageAll", "keymap.stage_all"),
            ("freekraken::UnstageAll", "keymap.unstage_all"),
            ("freekraken::FocusCommitMessage", "keymap.focus_message"),
            ("freekraken::CommitChanges", "keymap.commit"),
            ("freekraken::StageAllAndCommit", "keymap.stage_and_commit"),
            ("freekraken::GenerateCommitMessage", "palette.ai_commit"),
        ],
    ),
    (
        "keymap.group_graph",
        &[
            ("commit_graph::SelectPrevious", "keymap.graph_previous"),
            ("commit_graph::SelectNext", "keymap.graph_next"),
            ("commit_graph::ExtendPrevious", "keymap.graph_extend_up"),
            ("commit_graph::ExtendNext", "keymap.graph_extend_down"),
            ("commit_graph::SelectFirst", "keymap.graph_first"),
            ("commit_graph::SelectLast", "keymap.graph_last"),
            ("commit_graph::BranchNext", "keymap.graph_branch_next"),
            (
                "commit_graph::BranchPrevious",
                "keymap.graph_branch_previous",
            ),
            ("commit_graph::OpenDiff", "keymap.graph_open_diff"),
            ("commit_graph::ShowAll", "keymap.graph_show_all"),
            ("commit_graph::FocusSearch", "keymap.graph_search"),
            ("commit_graph::ClearSearch", "keymap.graph_clear_search"),
        ],
    ),
    (
        "keymap.group_diff",
        &[
            ("diff_view::PreviousChange", "keymap.diff_previous_change"),
            ("diff_view::NextChange", "keymap.diff_next_change"),
            ("diff_view::PreviousFile", "keymap.diff_previous_file"),
            ("diff_view::NextFile", "keymap.diff_next_file"),
            ("diff_view::SearchDiff", "keymap.diff_search"),
            ("diff_view::CloseSearch", "keymap.close_search"),
            ("diff_view::OpenExternalDiff", "keymap.diff_external"),
            ("diff_view::ApplyLines", "keymap.diff_apply_lines"),
            ("diff_view::PreviousConflict", "keymap.conflict_previous"),
            ("diff_view::NextConflict", "keymap.conflict_next"),
            ("diff_view::SaveConflict", "keymap.conflict_save"),
            ("diff_view::CloseDiff", "keymap.diff_close"),
        ],
    ),
    (
        "keymap.group_rebase",
        &[
            ("rebase::Pick", "rebase.pick"),
            ("rebase::Reword", "rebase.reword"),
            ("rebase::Squash", "rebase.squash"),
            ("rebase::Fixup", "rebase.fixup"),
            ("rebase::Edit", "rebase.edit"),
            ("rebase::Drop", "rebase.drop"),
            ("rebase::MoveUp", "rebase.move_up"),
            ("rebase::MoveDown", "rebase.move_down"),
            ("rebase::RowUp", "keymap.rebase_up"),
            ("rebase::RowDown", "keymap.rebase_down"),
        ],
    ),
    (
        "keymap.group_views",
        &[
            ("file_history::SelectPrevious", "keymap.history_previous"),
            ("file_history::SelectNext", "keymap.history_next"),
            ("file_history::Close", "keymap.history_close"),
            ("editor_view::SaveFile", "keymap.editor_save"),
            ("editor_view::SaveAndStage", "keymap.editor_save_stage"),
            ("editor_view::CloseEditor", "keymap.editor_close"),
            ("jj_view::SelectPrevious", "keymap.jj_previous"),
            ("jj_view::SelectNext", "keymap.jj_next"),
            ("jj_view::CloseDiff", "keymap.jj_close"),
        ],
    ),
];

/// Clave del texto de una acción de la lista.
pub(crate) fn action_text(action: &str) -> Option<&'static str> {
    GROUPS
        .iter()
        .flat_map(|(_, actions)| *actions)
        .find(|(name, _)| *name == action)
        .map(|(_, text)| *text)
}

/// Atajos registrados al arrancar, antes de los cambios del usuario.
struct DefaultBindings(Rc<[KeyBinding]>);

impl Global for DefaultBindings {}

/// Atajos que el usuario cambió, tal como están aplicados.
#[derive(Default)]
struct UserKeymap(Keymap);

impl Global for UserKeymap {}

/// Guarda los atajos registrados hasta ahora como los de por defecto.
pub(crate) fn capture_defaults(cx: &mut App) {
    let bindings = cx.key_bindings().borrow().bindings().cloned().collect();
    cx.set_global(DefaultBindings(bindings));
}

fn is_known(action: &str) -> bool {
    GROUPS
        .iter()
        .any(|(_, actions)| actions.iter().any(|(name, _)| *name == action))
}

/// La tecla sola escribiría texto: como atajo de toda la ventana impediría
/// usar los campos.
fn types_text(key: &Keystroke) -> bool {
    let modifiers = &key.modifiers;
    !(modifiers.control || modifiers.alt || modifiers.platform || modifiers.function)
        && (key.key.chars().count() == 1 || matches!(key.key.as_str(), "space" | "enter" | "tab"))
}

/// Contextos en los que funciona una acción: los de sus atajos por defecto
/// o, si no tiene, toda la ventana.
fn contexts(defaults: &[KeyBinding], action: &str) -> Vec<Option<Rc<KeyBindingContextPredicate>>> {
    let mut found: Vec<Option<Rc<KeyBindingContextPredicate>>> = Vec::new();
    for binding in defaults.iter().filter(|b| b.action().name() == action) {
        let context = binding.predicate();
        if !found.contains(&context) {
            found.push(context);
        }
    }
    if found.is_empty() {
        found.push(
            KeyBindingContextPredicate::parse(crate::actions::CONTEXT)
                .ok()
                .map(Rc::new),
        );
    }
    found
}

/// `true` si la acción vale para toda la ventana (también al escribir).
fn is_window_wide(contexts: &[Option<Rc<KeyBindingContextPredicate>>]) -> bool {
    let window = KeyBindingContextPredicate::parse(crate::actions::CONTEXT).ok();
    contexts
        .iter()
        .any(|c| c.as_deref().is_none_or(|c| Some(c) == window.as_ref()))
}

/// Por qué no vale un atajo de `keymap.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeymapProblem {
    UnknownAction(String),
    InvalidKey(String),
    /// Letra suelta para una acción de toda la ventana.
    NeedsModifier(String),
}

impl KeymapProblem {
    fn message(&self) -> String {
        match self {
            Self::UnknownAction(name) => t_with("keymap.unknown_action", &[("action", name)]),
            Self::InvalidKey(key) => t_with("keymap.invalid_key", &[("key", key)]),
            Self::NeedsModifier(key) => t_with("keymap.needs_modifier", &[("key", key)]),
        }
    }
}

/// Vuelve a registrar todos los atajos con los del usuario en lugar de los
/// de por defecto de esas acciones. Lo que no vale se salta y se devuelve.
pub(crate) fn apply(keymap: &Keymap, cx: &mut App) -> Vec<KeymapProblem> {
    let Some(defaults) = cx.try_global::<DefaultBindings>().map(|d| d.0.clone()) else {
        return Vec::new();
    };
    let os = cx.platform_info().os;
    let mut problems = Vec::new();
    let mut custom = Vec::new();
    let mut applied = Keymap::new();
    for (action, keys) in keymap {
        if !is_known(action) {
            problems.push(KeymapProblem::UnknownAction(action.clone()));
            continue;
        }
        let contexts = contexts(&defaults, action);
        let window_wide = is_window_wide(&contexts);
        let mut valid = Vec::new();
        for key in keys {
            let strokes: Result<Vec<Keystroke>, _> = key
                .split_whitespace()
                .map(|stroke| Keystroke::parse_with_os(stroke, os))
                .collect();
            let first = match strokes {
                Ok(strokes) if !strokes.is_empty() => strokes[0].clone(),
                _ => {
                    problems.push(KeymapProblem::InvalidKey(key.clone()));
                    continue;
                }
            };
            if window_wide && types_text(&first) {
                problems.push(KeymapProblem::NeedsModifier(key.clone()));
                continue;
            }
            for context in &contexts {
                let Ok(built) = cx.build_action(action, None) else {
                    continue;
                };
                if let Ok(binding) = KeyBinding::load(key, built, context.clone(), false, None, cx)
                {
                    custom.push(binding);
                }
            }
            valid.push(key.clone());
        }
        // Si nada de lo escrito vale, la acción conserva lo suyo.
        if keys.is_empty() || !valid.is_empty() {
            applied.insert(action.clone(), valid);
        }
    }
    let kept: Vec<KeyBinding> = defaults
        .iter()
        .filter(|b| !applied.contains_key(b.action().name()))
        .cloned()
        .collect();
    cx.clear_key_bindings();
    cx.bind_keys(kept);
    // Los últimos ganan: lo del usuario, por encima de lo de por defecto.
    cx.bind_keys(custom);
    cx.set_global(UserKeymap(applied));
    problems
}

/// Teclas de cada acción, en el orden en que se registraron y sin repetir
/// las que valen para varios contextos.
fn current_keys(cx: &App) -> BTreeMap<&'static str, Vec<Vec<Keystroke>>> {
    let mut keys: BTreeMap<&'static str, Vec<Vec<Keystroke>>> = BTreeMap::new();
    for binding in cx.key_bindings().borrow().bindings() {
        let strokes: Vec<Keystroke> = binding
            .keystrokes()
            .iter()
            .map(|k| k.inner().clone())
            .collect();
        let list = keys.entry(binding.action().name()).or_default();
        if !list.contains(&strokes) {
            list.push(strokes);
        }
    }
    keys
}

/// Acciones (de las de la lista) que ya usan esa tecla en el mismo sitio
/// que `action`.
fn conflicts(action: &str, key: &str, cx: &App) -> Vec<&'static str> {
    let Ok(stroke) = Keystroke::parse_with_os(key, cx.platform_info().os) else {
        return Vec::new();
    };
    let Some(defaults) = cx.try_global::<DefaultBindings>() else {
        return Vec::new();
    };
    let own = contexts(&defaults.0, action);
    let mut names: Vec<&'static str> = Vec::new();
    for binding in cx.key_bindings().borrow().bindings() {
        let name = binding.action().name();
        if name != action
            && is_known(name)
            && !names.contains(&name)
            && binding.match_keystrokes(std::slice::from_ref(&stroke)) == Some(false)
            && (own.contains(&binding.predicate()) || is_window_wide(&own))
        {
            names.push(name);
        }
    }
    names
}

fn label_of(action: &str) -> String {
    GROUPS
        .iter()
        .flat_map(|(_, actions)| actions.iter())
        .find(|(name, _)| *name == action)
        .map_or_else(|| action.to_owned(), |(_, key)| t(key))
}

impl Workspace {
    /// Aplica `keymap.toml` y, fuera de los tests, lo vigila.
    pub(crate) fn init_keymap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_keymap(window, cx);
        if !self.services.watch_files {
            return;
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let watcher = FileWatcher::spawn(&self.services.paths.keymap_file(), move |_| {
            let _ = tx.unbounded_send(());
        });
        match watcher {
            Ok(watcher) => {
                self.keymap_watcher = Some(watcher);
                cx.spawn_in(window, async move |this, cx| {
                    use futures::StreamExt as _;
                    while rx.next().await.is_some() {
                        let reloaded = this.update_in(cx, Workspace::reload_keymap);
                        if reloaded.is_err() {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(err) => tracing::warn!(%err, "sin recarga en caliente de los atajos"),
        }
    }

    /// Lee `keymap.toml` y registra los atajos. Un archivo roto deja los que
    /// había.
    pub(crate) fn reload_keymap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.services.paths.keymap_file();
        let keymap = match freekraken_settings::load_keymap(&path) {
            Ok(keymap) => keymap,
            Err(err) => {
                tracing::warn!(%err, "atajos no válidos; se mantienen los anteriores");
                cx.defer_in(window, move |_, window, cx| {
                    crate::view::notify_error(
                        window,
                        t_with("keymap.broken", &[("error", &err.to_string())]),
                        cx,
                    );
                });
                return;
            }
        };
        let problems = apply(&keymap, cx);
        #[cfg(target_os = "macos")]
        crate::app_menu::install_native(cx);
        if !problems.is_empty() {
            let text = problems
                .iter()
                .map(KeymapProblem::message)
                .collect::<Vec<_>>()
                .join("\n");
            tracing::warn!(%text, "hay atajos que no valen en keymap.toml");
            cx.defer_in(window, move |_, window, cx| {
                crate::view::notify_error(window, text, cx);
            });
        }
        cx.notify();
    }

    /// Guarda las teclas de una acción (`None`: las de por defecto) y las
    /// aplica.
    pub(crate) fn set_shortcut(
        &mut self,
        action: &str,
        keys: Option<&[String]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.services.paths.keymap_file();
        match freekraken_settings::set_shortcut(&path, action, keys) {
            Ok(()) => self.reload_keymap(window, cx),
            Err(err) => crate::view::notify_error(window, err.to_string(), cx),
        }
    }

    /// Abre la lista de atajos.
    pub fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let workspace = cx.entity();
        let list = cx.new(|cx| ShortcutsDialog::new(workspace, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("keymap.title"))
                .w(px(680.))
                .child(list.clone())
        });
    }
}

/// Contenido del diálogo: la lista con su búsqueda.
pub(crate) struct ShortcutsDialog {
    workspace: Entity<Workspace>,
    filter: Entity<InputState>,
    /// Acción a la que se le está dando una tecla nueva.
    recording: Option<&'static str>,
    /// Aviso de la última tecla (no vale, o ya la usa otra acción).
    notice: Option<String>,
    interceptor: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl ShortcutsDialog {
    fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("keymap.filter")));
        filter.update(cx, |state, cx| state.focus(window, cx));
        let subscriptions = vec![
            cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.observe(&workspace, |_, _, cx| cx.notify()),
        ];
        Self {
            workspace,
            filter,
            recording: None,
            notice: None,
            interceptor: None,
            _subscriptions: subscriptions,
        }
    }

    /// Espera la tecla nueva de `action`: la siguiente que se pulse es suya,
    /// aunque ya haga otra cosa.
    fn record(&mut self, action: &'static str, cx: &mut Context<Self>) {
        self.recording = Some(action);
        self.notice = None;
        let this = cx.weak_entity();
        self.interceptor = Some(cx.intercept_keystrokes(move |event, window, cx| {
            let key = event.keystroke.clone();
            cx.stop_propagation();
            let _ = this.update(cx, |this, cx| this.recorded(&key, window, cx));
        }));
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.interceptor = None;
        cx.notify();
    }

    fn recorded(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.recording else {
            return;
        };
        // Solo modificadores: todavía falta la tecla.
        if matches!(
            key.key.as_str(),
            "" | "shift" | "control" | "ctrl" | "alt" | "platform" | "cmd" | "super" | "function"
        ) {
            return;
        }
        if key.key == "escape" && !key.modifiers.modified() {
            self.stop(cx);
            return;
        }
        let name = key.unparse(cx.platform_info().os);
        let window_wide = cx
            .try_global::<DefaultBindings>()
            .is_some_and(|d| is_window_wide(&contexts(&d.0, action)));
        if window_wide && types_text(key) {
            self.notice = Some(KeymapProblem::NeedsModifier(Kbd::format(key)).message());
            cx.notify();
            return;
        }
        let taken = conflicts(action, &name, cx);
        self.stop(cx);
        self.notice = (!taken.is_empty()).then(|| {
            let names: Vec<String> = taken.iter().map(|a| format!("«{}»", label_of(a))).collect();
            t_with(
                "keymap.conflict",
                &[("key", &Kbd::format(key)), ("actions", &names.join(", "))],
            )
        });
        self.workspace.update(cx, |workspace, cx| {
            workspace.set_shortcut(action, Some(&[name]), window, cx);
        });
    }

    fn render_row(
        &self,
        ix: usize,
        action: &'static str,
        label: String,
        keys: &[Vec<Keystroke>],
        changed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let recording = self.recording == Some(action);
        h_flex()
            .id(("shortcut", ix))
            .group("shortcut")
            .h(px(32.))
            // La lista se desplaza: las filas no se encogen para caber.
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .rounded(cx.theme().radius)
            .hover(|s| s.bg(cx.theme().muted))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .map(|row| {
                if recording {
                    return row.child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(t("keymap.press_key")),
                    );
                }
                row.child(h_flex().gap_2().children(keys.iter().map(|strokes| {
                    h_flex()
                        .gap_1()
                        .children(strokes.iter().cloned().map(Kbd::new))
                })))
            })
            .when(changed && !recording, |row| {
                row.child(
                    Button::new(("reset", ix))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Undo2))
                        .hint(t("keymap.reset"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.notice = None;
                            this.workspace.update(cx, |workspace, cx| {
                                workspace.set_shortcut(action, None, window, cx);
                            });
                        })),
                )
            })
            .when(!keys.is_empty() && !recording, |row| {
                row.child(
                    Button::new(("clear", ix))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .hint(t("keymap.remove"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.notice = None;
                            this.workspace.update(cx, |workspace, cx| {
                                workspace.set_shortcut(action, Some(&[]), window, cx);
                            });
                        })),
                )
            })
            .child(
                Button::new(("change", ix))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(if recording {
                        IconName::X
                    } else {
                        IconName::Pencil
                    }))
                    .hint(if recording {
                        t("ops.cancel")
                    } else {
                        t("keymap.change")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.recording == Some(action) {
                            this.stop(cx);
                        } else {
                            this.record(action, cx);
                        }
                    })),
            )
            .into_any_element()
    }
}

impl Render for ShortcutsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        let keys = current_keys(cx);
        let changed: Vec<String> = cx
            .try_global::<UserKeymap>()
            .map_or_default(|k| k.0.keys().cloned().collect());
        let mut rows: Vec<AnyElement> = Vec::new();
        for (group, actions) in GROUPS {
            let mut found = Vec::new();
            for (action, label) in *actions {
                let label = t(label);
                let own = keys.get(action).map_or(&[][..], Vec::as_slice);
                let matches = filter.is_empty()
                    || label.to_lowercase().contains(&filter)
                    || own.iter().flatten().any(|key| {
                        Kbd::format(key).to_lowercase().contains(&filter)
                            || key.unparse(cx.platform_info().os).contains(&filter)
                    });
                if matches {
                    let edited = changed.iter().any(|c| c == action);
                    let ix = rows.len() + found.len() + 1;
                    found.push(self.render_row(ix, action, label, own, edited, cx));
                }
            }
            if !found.is_empty() {
                rows.push(
                    div()
                        .flex_shrink_0()
                        .px_2()
                        .pt_2()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(SharedString::from(t(group)))
                        .into_any_element(),
                );
                rows.extend(found);
            }
        }
        let path = self.workspace.read(cx).services.paths.keymap_file();
        v_flex()
            .gap_2()
            .child(Input::new(&self.filter).small())
            .children(
                self.notice
                    .clone()
                    .map(|notice| div().text_sm().text_color(cx.theme().warning).child(notice)),
            )
            .child(
                v_flex()
                    .id("shortcuts")
                    .h(px(LIST_HEIGHT))
                    .overflow_y_scroll()
                    .text_sm()
                    .when(rows.is_empty(), |list| {
                        list.child(div().p_2().child(t("palette.empty")))
                    })
                    .children(rows),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t_with(
                        "keymap.file_hint",
                        &[("path", &path.display().to_string())],
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: [&str; 8] = [
        "freekraken::",
        "freekraken_daily::",
        "commit_graph::",
        "diff_view::",
        "file_history::",
        "editor_view::",
        "jj_view::",
        "rebase::",
    ];

    /// Todas las acciones con atajo por defecto salen en la lista, y las de
    /// la lista existen y tienen texto.
    #[gpui::test]
    fn every_shortcut_is_listed(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            freekraken_ui::init(cx);
            crate::init(cx);
            for binding in cx.key_bindings().borrow().bindings() {
                let name = binding.action().name();
                if OWN.iter().any(|prefix| name.starts_with(prefix)) {
                    assert!(is_known(name), "{name} no está en la lista");
                }
            }
            for (group, actions) in GROUPS {
                assert_ne!(t(group), *group);
                for (action, label) in *actions {
                    assert!(cx.build_action(action, None).is_ok(), "{action} no existe");
                    assert_ne!(t(label), *label, "{action} no tiene texto");
                }
            }
        });
    }

    fn keys_of(action: &str, cx: &App) -> Vec<String> {
        current_keys(cx)
            .get(action)
            .into_iter()
            .flatten()
            .map(|strokes| strokes[0].unparse(cx.platform_info().os))
            .collect()
    }

    #[gpui::test]
    fn user_keys_replace_the_defaults(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            freekraken_ui::init(cx);
            crate::init(cx);
            let own = |action: &str, keys: &[&str]| {
                (
                    action.to_owned(),
                    keys.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>(),
                )
            };
            let push = keys_of("freekraken::Push", cx);
            let total = cx.key_bindings().borrow().bindings().len();

            let keymap = Keymap::from([
                own("freekraken::Push", &["ctrl-alt-u", "f8"]),
                own("freekraken::NewBranch", &[]),
                own("freekraken::Pull", &["p"]),
                own("freekraken::Nada", &["f9"]),
                own("commit_graph::SelectNext", &["n"]),
                own("freekraken::Fetch", &["ctrl-nada-x"]),
            ]);
            let problems = apply(&keymap, cx);
            assert_eq!(keys_of("freekraken::Push", cx), ["ctrl-alt-u", "f8"]);
            assert!(keys_of("freekraken::NewBranch", cx).is_empty());
            // Una letra suelta vale en el grafo, pero no en toda la ventana.
            assert_eq!(keys_of("commit_graph::SelectNext", cx), ["n"]);
            assert_ne!(keys_of("freekraken::Pull", cx), ["p"]);
            assert_eq!(problems.len(), 3, "{problems:?}");
            assert_eq!(
                conflicts("freekraken::Pull", "f8", cx),
                ["freekraken::Push"]
            );

            assert!(apply(&Keymap::new(), cx).is_empty());
            assert_eq!(keys_of("freekraken::Push", cx), push);
            assert_eq!(cx.key_bindings().borrow().bindings().len(), total);
        });
    }
}
