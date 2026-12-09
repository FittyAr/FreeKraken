//! Cambios sin commitear: listas de archivos stageados y sin stagear,
//! acciones por archivo, diff del WIP y caja de commit (WIP-01 a WIP-06).

#![allow(clippy::too_many_lines, reason = "funciones de render declarativas")]

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use freekraken_diff_view::{DiffTarget, DiffView, WipAction, status_color};
use freekraken_git::{FileStatus, Oid, WipFile, WipSide, WorkingStatus};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{CommitOptions, OpOutcome, Operation, Repository};
use freekraken_telemetry::audit::{NewAudit, Origin};
use freekraken_telemetry::{ACTIVITY_TARGET, OperationResult, UsageEvent};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState, TextareaState};
use gpui::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    px, uniform_list,
};

use crate::Workspace;
use crate::actions::CommitChanges;
use crate::activity::log_operation;

/// Contexto de teclado de la caja de commit.
pub const COMMIT_CONTEXT: &str = "CommitBox";

/// Mensaje y opciones del próximo commit de una pestaña.
#[allow(
    clippy::struct_excessive_bools,
    reason = "las casillas de la caja de commit"
)]
pub(crate) struct CommitBox {
    pub summary: Entity<InputState>,
    pub body: Entity<TextareaState>,
    /// Resumen y descripción con autocompletado de `@`, `#` y `:`.
    pub summary_box: Entity<crate::autocomplete::Autocomplete>,
    pub body_box: Entity<crate::autocomplete::Autocomplete>,
    pub amend: bool,
    pub no_verify: bool,
    pub signoff: bool,
    pub allow_empty: bool,
    /// Co-autores, aparte del mensaje (se escriben como trailers).
    pub co_authors: crate::co_authors::CoAuthors,
    /// Filtro de las listas de archivos.
    pub filter: Entity<InputState>,
    /// Plantilla del repo (`commit.template`), para volver a ponerla tras
    /// cada commit.
    pub template: Option<String>,
    /// Tipos de cambio que se muestran (vacío: todos).
    pub(crate) kinds: KindFilter,
    /// Última aplicación del filtro: con miles de archivos no se repite en
    /// cada frame.
    filtered: std::cell::RefCell<Option<Filtered>>,
    /// Rama cuyo borrador de mensaje está en la caja (COMMIT-11).
    pub draft_branch: Option<String>,
}

/// Tipo de cambio por el que se filtra la lista (STAGE-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Unstaged,
    Staged,
    New,
    Modified,
    Deleted,
    Renamed,
    Conflicted,
}

impl ChangeKind {
    const SIDES: [Self; 2] = [Self::Unstaged, Self::Staged];
    const STATUSES: [Self; 5] = [
        Self::New,
        Self::Modified,
        Self::Deleted,
        Self::Renamed,
        Self::Conflicted,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Unstaged => "wip.kind_unstaged",
            Self::Staged => "wip.kind_staged",
            Self::New => "wip.kind_new",
            Self::Modified => "wip.kind_modified",
            Self::Deleted => "wip.kind_deleted",
            Self::Renamed => "wip.kind_renamed",
            Self::Conflicted => "wip.kind_conflicted",
        }
    }
}

impl From<WipSide> for ChangeKind {
    fn from(side: WipSide) -> Self {
        match side {
            WipSide::Unstaged => Self::Unstaged,
            WipSide::Staged => Self::Staged,
        }
    }
}

impl From<FileStatus> for ChangeKind {
    fn from(status: FileStatus) -> Self {
        match status {
            FileStatus::Added | FileStatus::Untracked => Self::New,
            FileStatus::Modified | FileStatus::TypeChange => Self::Modified,
            FileStatus::Deleted => Self::Deleted,
            FileStatus::Renamed | FileStatus::Copied => Self::Renamed,
            FileStatus::Conflicted => Self::Conflicted,
        }
    }
}

/// Tipos elegidos. Los del mismo grupo (lado o estado) se suman; entre
/// grupos, el archivo debe cumplir los dos. Un grupo sin elegir no filtra.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct KindFilter(u8);

impl KindFilter {
    fn bit(kind: ChangeKind) -> u8 {
        1 << kind as u8
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn contains(self, kind: ChangeKind) -> bool {
        self.0 & Self::bit(kind) != 0
    }

    pub(crate) fn toggle(&mut self, kind: ChangeKind) {
        self.0 ^= Self::bit(kind);
    }

    fn shows(self, side: WipSide, status: FileStatus) -> bool {
        let passes = |group: &[ChangeKind], kind: ChangeKind| {
            !group.iter().any(|k| self.contains(*k)) || self.contains(kind)
        };
        passes(&ChangeKind::SIDES, side.into()) && passes(&ChangeKind::STATUSES, status.into())
    }
}

/// Índices de los archivos que pasan el filtro para un status dado.
struct Filtered {
    working: Arc<WorkingStatus>,
    filter: String,
    kinds: KindFilter,
    unstaged: Arc<[usize]>,
    staged: Arc<[usize]>,
}

/// Archivos de un lado del WIP que se muestran: todos o los filtrados.
#[derive(Clone)]
struct FileRows {
    working: Arc<WorkingStatus>,
    side: WipSide,
    shown: Option<Arc<[usize]>>,
}

impl FileRows {
    fn all(&self) -> &[WipFile] {
        side_files(&self.working, self.side)
    }

    fn len(&self) -> usize {
        self.shown.as_ref().map_or(self.all().len(), |s| s.len())
    }

    fn get(&self, ix: usize) -> Option<&WipFile> {
        match &self.shown {
            Some(shown) => self.all().get(*shown.get(ix)?),
            None => self.all().get(ix),
        }
    }
}

impl CommitBox {
    pub fn new(
        signoff: bool,
        sources: &crate::autocomplete::SourcesFn,
        avatars: crate::co_authors::AvatarSource,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        use crate::autocomplete::{Autocomplete, Target};
        let summary = cx.new(|cx| InputState::new(window, cx).placeholder(t("wip.summary")));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(t("wip.body"))
                .auto_grow(3, 12)
        });
        let target = Target::Line(summary.clone());
        let summary_box =
            cx.new(|cx| Autocomplete::new(target, sources.clone(), window, cx).small());
        let target = Target::Area(body.clone());
        let body_box = cx.new(|cx| Autocomplete::new(target, sources.clone(), window, cx));
        Self {
            summary,
            body,
            summary_box,
            body_box,
            amend: false,
            no_verify: false,
            signoff,
            allow_empty: false,
            co_authors: crate::co_authors::CoAuthors::new(avatars, window, cx),
            filter: cx.new(|cx| InputState::new(window, cx).placeholder(t("wip.filter"))),
            template: None,
            kinds: KindFilter::default(),
            filtered: std::cell::RefCell::default(),
            draft_branch: None,
        }
    }

    /// Fija la plantilla y la pone en la caja si está vacía.
    pub fn set_template(&mut self, template: String, window: &mut Window, cx: &mut App) {
        if self.message(cx).is_empty() {
            let (summary, body) = freekraken_git::split_message(&template);
            self.set_message(summary, body.trim(), window, cx);
        }
        self.template = Some(template);
    }

    /// La caja está vacía o solo tiene la plantilla.
    pub(crate) fn is_untouched(&self, cx: &App) -> bool {
        let message = self.message(cx);
        message.is_empty()
            || self
                .template
                .as_deref()
                .is_some_and(|t| t.trim() == message)
    }

    /// Vacía la caja tras un commit (o deja la plantilla).
    pub(crate) fn reset(&mut self, window: &mut Window, cx: &mut App) {
        self.amend = false;
        self.allow_empty = false;
        self.no_verify = false;
        self.co_authors.set(Vec::new(), window, cx);
        match self.template.clone() {
            Some(template) => {
                let (summary, body) = freekraken_git::split_message(&template);
                self.set_message(summary, body.trim(), window, cx);
            }
            None => self.set_message("", "", window, cx),
        }
    }

    /// Archivos de cada lado que pasan el filtro (sin filtro, todos).
    fn rows(&self, working: &Arc<WorkingStatus>, cx: &App) -> (FileRows, FileRows) {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        let rows = |side, shown| FileRows {
            working: working.clone(),
            side,
            shown,
        };
        if filter.is_empty() && self.kinds.is_empty() {
            return (rows(WipSide::Unstaged, None), rows(WipSide::Staged, None));
        }
        let mut cache = self.filtered.borrow_mut();
        let fresh = cache.as_ref().is_some_and(|c| {
            Arc::ptr_eq(&c.working, working) && c.filter == filter && c.kinds == self.kinds
        });
        if !fresh {
            let pick = |files: &[WipFile], side: WipSide| -> Arc<[usize]> {
                files
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| {
                        self.kinds.shows(side, f.status) && path_matches(&f.path, &filter)
                    })
                    .map(|(ix, _)| ix)
                    .collect()
            };
            *cache = Some(Filtered {
                working: working.clone(),
                unstaged: pick(&working.unstaged, WipSide::Unstaged),
                staged: pick(&working.staged, WipSide::Staged),
                kinds: self.kinds,
                filter,
            });
        }
        let Some(cache) = cache.as_ref() else {
            return (rows(WipSide::Unstaged, None), rows(WipSide::Staged, None));
        };
        (
            rows(WipSide::Unstaged, Some(cache.unstaged.clone())),
            rows(WipSide::Staged, Some(cache.staged.clone())),
        )
    }

    /// Archivos que irían al commit y el filtro no deja ver (con
    /// `stage_all`, también los que aún no están stageados).
    fn hidden_files(
        &self,
        working: &Arc<WorkingStatus>,
        stage_all: bool,
        cx: &App,
    ) -> Vec<PathBuf> {
        let (unstaged, staged) = self.rows(working, cx);
        let mut sides = vec![staged];
        if stage_all {
            sides.push(unstaged);
        }
        let mut hidden: Vec<PathBuf> = sides
            .iter()
            .filter_map(|rows| Some((rows, rows.shown.as_ref()?)))
            .flat_map(|(rows, shown)| {
                rows.all()
                    .iter()
                    .enumerate()
                    .filter(|(ix, _)| shown.binary_search(ix).is_err())
                    .map(|(_, f)| f.path.clone())
            })
            .collect();
        hidden.sort();
        hidden.dedup();
        hidden
    }

    /// Caracteres del resumen.
    pub fn summary_len(&self, cx: &App) -> usize {
        self.summary.read(cx).value().trim().chars().count()
    }

    /// Resumen escrito en la caja (no la plantilla), para nombrar un stash.
    pub(crate) fn written_summary(&self, cx: &App) -> Option<String> {
        if self.is_untouched(cx) {
            return None;
        }
        let summary = self.summary.read(cx).value().trim().to_owned();
        (!summary.is_empty()).then_some(summary)
    }

    /// Resumen y descripción unidos como mensaje de commit.
    pub fn message(&self, cx: &App) -> String {
        let summary = self.summary.read(cx).value().trim().to_owned();
        let body = self.body.read(cx).value().trim().to_owned();
        if body.is_empty() {
            summary
        } else {
            format!("{summary}\n\n{body}")
        }
    }

    /// Mensaje del commit: el de la caja con los co-autores como trailers.
    pub fn full_message(&self, cx: &App) -> String {
        freekraken_git::with_co_authors(&self.message(cx), &self.co_authors.people)
    }

    /// Pone un mensaje completo en la caja: los `Co-authored-by` del final
    /// pasan al campo de co-autores.
    pub(crate) fn load_message(&mut self, message: &str, window: &mut Window, cx: &mut App) {
        let (message, people) = freekraken_git::take_co_authors(message);
        let (summary, body) = freekraken_git::split_message(&message);
        self.set_message(summary, body.trim(), window, cx);
        self.co_authors.set(people, window, cx);
    }

    pub(crate) fn set_message(&self, summary: &str, body: &str, window: &mut Window, cx: &mut App) {
        self.summary.update(cx, |state, cx| {
            state.set_value(summary.to_owned(), window, cx);
        });
        self.body.update(cx, |state, cx| {
            state.set_value(body.to_owned(), window, cx);
        });
    }
}

/// Estado del WIP del repo, o vacío si aún no cargó.
fn working(repo: &Repository) -> Arc<WorkingStatus> {
    repo.snapshot()
        .map_or_else(Arc::default, |s| s.working.clone())
}

fn side_files(working: &WorkingStatus, side: WipSide) -> &[WipFile] {
    match side {
        WipSide::Staged => &working.staged,
        WipSide::Unstaged => &working.unstaged,
    }
}

/// Operación que descarta `paths` del árbol de trabajo.
fn discard_operation(working: &WorkingStatus, paths: &[PathBuf]) -> Operation {
    let (untracked, tracked): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|p| {
        working
            .unstaged
            .iter()
            .any(|f| &f.path == p && f.status == FileStatus::Untracked)
    });
    Operation::Discard { tracked, untracked }
}

impl Workspace {
    /// Encola una operación en el repo de la pestaña activa.
    pub fn run_operation(&mut self, op: Operation, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            let repo = tab.repo.clone();
            repo.update(cx, |repo, cx| repo.run(op, cx));
        }
    }

    /// Ejecuta una operación destructiva tras confirmarla, si las
    /// preferencias lo piden y la ventana puede mostrar diálogos.
    pub(crate) fn run_confirmed(
        &mut self,
        op: Operation,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_ask = window.root::<gpui::base::Root>().flatten().is_some();
        if !self.settings.git.confirm_discard || !can_ask {
            self.run_operation(op, cx);
            return;
        }
        let this = cx.entity().downgrade();
        let mut description = op.label();
        // Al descartar se nombran los archivos (los primeros, si son muchos).
        if let Operation::Discard { tracked, untracked } = &op {
            let paths: Vec<_> = tracked.iter().chain(untracked).collect();
            description.push_str(":\n");
            for path in paths.iter().take(NAMED_FILES) {
                description.push('\n');
                description.push_str(&path.display().to_string());
            }
            if paths.len() > NAMED_FILES {
                description.push('\n');
                description.push_str(&freekraken_i18n::t_count(
                    "wip.and_more",
                    paths.len() - NAMED_FILES,
                    &[],
                ));
            }
        }
        if let Operation::RemoveWorktreeAndBranch { remote, .. } = &op {
            description.push_str("\n\n");
            description.push_str(&t(if remote.is_some() {
                "menu.remove_worktree_branch_remote_detail"
            } else {
                "menu.remove_worktree_branch_detail"
            }));
        }
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let op = op.clone();
            alert
                .title(title.clone())
                .description(description.clone())
                .show_cancel(true)
                .ok_text(t("wip.confirm"))
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(t("wip.cancel"))
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.run_operation(op.clone(), cx));
                    true
                })
        });
    }

    /// Stagea, quita del stage o descarta archivos del WIP.
    pub fn wip_action(
        &mut self,
        paths: Vec<PathBuf>,
        action: WipAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        match action {
            WipAction::Stage => self.run_operation(Operation::Stage(paths), cx),
            WipAction::Unstage => self.run_operation(Operation::Unstage(paths), cx),
            WipAction::Discard => {
                let op = discard_operation(&working(tab.repo.read(cx)), &paths);
                self.run_confirmed(op, t("wip.discard_title"), window, cx);
            }
        }
    }

    /// Descarta todos los cambios sin stagear.
    pub fn discard_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let working = working(tab.repo.read(cx));
        let paths: Vec<PathBuf> = working.unstaged.iter().map(|f| f.path.clone()).collect();
        if paths.is_empty() {
            return;
        }
        let op = discard_operation(&working, &paths);
        self.run_confirmed(op, t("wip.discard_title"), window, cx);
    }

    /// Abre el diff de un archivo del WIP en la pestaña activa.
    pub fn open_wip_diff(
        &mut self,
        path: PathBuf,
        side: WipSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let working = working(tab.repo.read(cx));
        // Un archivo en conflicto se abre en la herramienta de conflictos.
        let conflicted = side_files(&working, side)
            .iter()
            .any(|f| f.path == path && f.status == freekraken_git::FileStatus::Conflicted);
        if conflicted {
            self.open_conflict(path, window, cx);
            return;
        }
        let files: Arc<[PathBuf]> = side_files(&working, side)
            .iter()
            .map(|f| f.path.clone())
            .collect();
        let target = DiffTarget {
            commit: Oid::ZERO,
            base: None,
            path,
            files,
            wip: Some(side),
        };
        let diff = tab.diff.clone();
        diff.update(cx, |diff, cx| diff.open(target, window, cx));
        cx.notify();
    }

    /// Tras recargar el WIP, el diff abierto se recalcula o, si el archivo
    /// pasó al otro lado (se stageó entero), se sigue allí.
    pub(crate) fn sync_wip_diff(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.repo == *repo) else {
            return;
        };
        let diff = tab.diff.clone();
        let Some(target) = diff.read(cx).target().cloned() else {
            return;
        };
        let Some(side) = target.wip else { return };
        let working = working(repo.read(cx));
        let in_side = |side| {
            side_files(&working, side)
                .iter()
                .any(|f| f.path == target.path)
        };
        let other = match side {
            WipSide::Staged => WipSide::Unstaged,
            WipSide::Unstaged => WipSide::Staged,
        };
        if in_side(side) {
            diff.update(cx, |diff, cx| diff.reload(window, cx));
        } else if in_side(other) {
            let files: Arc<[PathBuf]> = side_files(&working, other)
                .iter()
                .map(|f| f.path.clone())
                .collect();
            let next = DiffTarget {
                files,
                wip: Some(other),
                ..target
            };
            diff.update(cx, |diff, cx| diff.open(next, window, cx));
        } else {
            diff.update(cx, DiffView::close);
        }
    }

    /// Crea el commit con lo stageado y el mensaje de la caja.
    pub fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_with(false, window, cx);
    }

    /// Stagea todos los cambios y crea el commit (Ctrl+Mayús+Enter).
    pub fn stage_all_and_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_with(true, window, cx);
    }

    fn commit_with(&mut self, stage_all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        if tab.commit.message(cx).is_empty() {
            crate::view::notify_error(window, t("wip.empty_message"), cx);
            return;
        }
        // Con un filtro puesto, el commit puede llevar archivos que no se
        // ven: se nombran antes de seguir (STAGE-07).
        let hidden = tab
            .commit
            .hidden_files(&working(tab.repo.read(cx)), stage_all, cx);
        if hidden.is_empty() {
            self.commit_visible(stage_all, window, cx);
            return;
        }
        let mut body = freekraken_i18n::t_count("wip.hidden_body", hidden.len(), &[]);
        body.push('\n');
        for path in hidden.iter().take(NAMED_FILES) {
            body.push('\n');
            body.push_str(&path.display().to_string());
        }
        if hidden.len() > NAMED_FILES {
            body.push('\n');
            body.push_str(&freekraken_i18n::t_count(
                "wip.and_more",
                hidden.len() - NAMED_FILES,
                &[],
            ));
        }
        self.confirm(
            t("wip.hidden_title"),
            body,
            t("wip.markers_ok"),
            false,
            Rc::new(move |this, window, cx| this.commit_visible(stage_all, window, cx)),
            window,
            cx,
        );
    }

    /// Sigue con el commit una vez aceptados los archivos que oculta el
    /// filtro.
    fn commit_visible(&mut self, stage_all: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Un merge a medias sin conflictos se termina con este mensaje.
        if self.merge_ready(cx) {
            self.commit_and_merge(stage_all, window, cx);
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        let amend = tab.commit.amend;
        let allow_empty = tab.commit.allow_empty;
        let status = working(tab.repo.read(cx));
        let nothing = status.staged.is_empty() && (!stage_all || status.unstaged.is_empty());
        if nothing && !amend && !allow_empty {
            crate::view::notify_error(window, t("wip.nothing_staged"), cx);
            return;
        }
        let options = CommitOptions {
            message: tab.commit.full_message(cx),
            amend,
            signoff: tab.commit.signoff,
            no_verify: tab.commit.no_verify,
            allow_empty,
        };
        let git = tab.repo.read(cx).git().clone();
        // Después, los hooks de los plugins antes del commit.
        let run: crate::ref_menu::MenuAction = std::rc::Rc::new(move |this, window, cx| {
            this.commit_through_plugins(options.clone(), stage_all, window, cx);
        });
        self.check_then_commit(git, stage_all, run, window, cx);
    }

    /// Mira lo que va al commit antes de seguir con `run`: si lleva marcas de
    /// conflicto olvidadas (COMMIT-12) o secretos, se pide confirmación.
    #[allow(clippy::unused_self, reason = "parte de la vista")]
    fn check_then_commit(
        &self,
        git: freekraken_git_cli::GitCli,
        stage_all: bool,
        run: crate::ref_menu::MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let secrets = self.settings.git.check_secrets;
        let check = cx.background_spawn(async move {
            let mut marked = git.conflict_markers(true).unwrap_or_default();
            if stage_all {
                for file in git.conflict_markers(false).unwrap_or_default() {
                    if !marked.contains(&file) {
                        marked.push(file);
                    }
                }
            }
            let marked = marked.iter().map(|f| f.display().to_string()).collect();
            let secret = if secrets {
                secret_files(&git, stage_all)
            } else {
                Vec::new()
            };
            (marked, secret)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (marked, secret): (Vec<String>, Vec<String>) = check.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let count = |key: &str, files: &[String]| {
                    freekraken_i18n::t_count(key, files.len(), &[("files", &files.join(", "))])
                };
                let (title, body) = match (marked.is_empty(), secret.is_empty()) {
                    (true, true) => {
                        run(this, window, cx);
                        return;
                    }
                    (false, true) => ("wip.markers_title", count("wip.markers_body", &marked)),
                    (true, false) => ("wip.secrets_title", count("wip.secrets_body", &secret)),
                    (false, false) => (
                        "wip.secrets_title",
                        format!(
                            "{}\n\n{}",
                            count("wip.secrets_body", &secret),
                            count("wip.markers_body", &marked)
                        ),
                    ),
                };
                this.confirm(t(title), body, t("wip.markers_ok"), true, run, window, cx);
            });
        })
        .detach();
    }

    /// «Commit y merge» (COMMIT-06): con un merge a medias y sin
    /// conflictos, el commit lo termina con el mensaje de la caja. Lo que
    /// quede sin stagear va al commit si se pidió stagear todo.
    fn commit_and_merge(&mut self, stage_all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let message = tab.commit.full_message(cx);
        let git = repo.read(cx).git().clone();
        let run: crate::ref_menu::MenuAction = Rc::new(move |this, _, cx| {
            if stage_all {
                this.run_on(&repo, Operation::StageAll, cx);
            }
            this.daily.merge_commit = Some(repo.entity_id());
            this.run_on(
                &repo,
                Operation::ContinueMerge {
                    message: message.clone(),
                },
                cx,
            );
        });
        self.check_then_commit(git, stage_all, run, window, cx);
    }

    /// Activa o no «enmendar». Al activarlo con la caja vacía, se copia el
    /// mensaje del último commit (y sus co-autores pasan a su campo).
    pub fn set_amend(&mut self, amend: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let Some(tab) = self.tabs.get_mut(ix) else {
            return;
        };
        tab.commit.amend = amend;
        let empty = tab.commit.message(cx).is_empty();
        if amend && empty {
            let repo = tab.repo.read(cx);
            let head = repo.snapshot().and_then(|s| s.refs.head.oid());
            let detail = head.and_then(|oid| repo.reader().commit_detail(oid).ok());
            if let Some(detail) = detail {
                let message = format!("{}\n\n{}", detail.info.summary, detail.body);
                tab.commit.load_message(&message, window, cx);
            }
        }
        cx.notify();
    }

    /// Escribe el mensaje en la caja de commit de la pestaña activa, como si
    /// lo tecleara el usuario (para tests).
    pub fn set_commit_message(
        &mut self,
        summary: &str,
        body: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab() {
            tab.commit.set_message(summary, body, window, cx);
            // `set_value` no emite `Change`: se guarda como si se escribiera.
            let repo = tab.repo.clone();
            self.save_commit_draft(&repo, cx);
            cx.notify();
        }
    }

    /// Mensaje de la caja de commit, sin los co-autores (para tests).
    pub fn commit_message(&self, cx: &App) -> Option<String> {
        self.active_tab().map(|tab| tab.commit.message(cx))
    }

    /// Anota el resultado de una operación en el Activity Log y la
    /// auditoría, y avisa si falló.
    pub(crate) fn on_operation_finished(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(outcome) = repo.read(cx).last_outcome().cloned() else {
            return;
        };
        // Para saber en el Activity Log de qué repo es cada entrada.
        let repo_id = self
            .tabs
            .iter()
            .find(|t| t.repo == *repo)
            .and_then(|t| t.db_id);
        self.after_hosting_operation(repo, outcome.kind, outcome.result.is_ok(), window, cx);
        self.plugins_on_operation(repo, &outcome, cx);
        self.after_task_operation(&outcome, window, cx);
        if outcome.op.as_ref().is_some_and(Operation::is_network) {
            let auth_failed = outcome
                .result
                .as_ref()
                .is_err_and(|err| crate::git_actions::is_auth_error(err));
            self.credentials
                .operation_finished(auth_failed, &self.services.git_credentials);
        }
        let path = repo.read(cx).path().display().to_string();
        if outcome.kind == "fetch"
            && outcome.result.is_ok()
            && self.settings.git.prune_gone_branches
        {
            let keep = self.settings.git.protected_branches.clone();
            self.run_on(repo, Operation::PruneGoneBranches { keep }, cx);
        }
        // Tras sincronizar, los tags del remoto pueden haber cambiado (TAG-02).
        if outcome.result.is_ok() && matches!(outcome.kind, "fetch" | "pull" | "push" | "push_tag")
        {
            self.refresh_remote_tags(repo, true, cx);
        }
        let background = matches!(outcome.kind, "fetch" | "fast_forward_tracking")
            && self.background_ops.remove(&repo.entity_id());
        if outcome.kind == "fetch" {
            self.last_fetch
                .insert(repo.entity_id(), std::time::Instant::now());
            if outcome.result.is_ok() && self.settings.git.auto_fast_forward {
                self.fast_forward_after_fetch(repo, cx);
            }
        }
        self.services.usage.record(&UsageEvent::OperationFinished {
            operation: outcome.kind,
            result: operation_result(&outcome),
            background,
        });
        if background {
            // El fetch automático no molesta: sin conexión, solo queda en el log.
            match &outcome.result {
                // Con el logging extendido queda en el Activity Log.
                Err(err) => tracing::debug!(
                    target: ACTIVITY_TARGET,
                    repo_id,
                    details = %err,
                    "{}",
                    t_with("ops.failed", &[("name", &outcome.label)])
                ),
                Ok(moved) if outcome.kind == "fast_forward_tracking" => {
                    for line in moved.lines() {
                        tracing::info!(
                            target: ACTIVITY_TARGET,
                            repo_id,
                            "{}",
                            t_with("ops.fast_forwarded", &[("name", line)])
                        );
                    }
                }
                Ok(_) => {}
            }
            self.audit_operation(Origin::Background, path, &outcome);
            self.refresh_activity(cx);
            return;
        }
        match &outcome.result {
            Ok(output) => {
                log_operation(
                    tracing::Level::INFO,
                    repo_id,
                    &t_with("ops.done", &[("name", &outcome.label)]),
                    &outcome.record,
                    output,
                );
                // «Commit y merge» desde la caja cuenta como un commit.
                let merge_commit = outcome.kind == "continue_merge"
                    && self.daily.merge_commit.take() == Some(repo.entity_id());
                if outcome.kind == "commit" || merge_commit {
                    self.clear_commit_draft(repo, cx);
                    // Push tras el commit, si el repo lo tiene activado.
                    self.after_commit(repo, window, cx);
                }
                if let Some(op) = &outcome.op {
                    warn_large_files(repo, op, window, cx);
                }
                crate::op_feedback::offer_undo(repo, &outcome, window, cx);
                if matches!(outcome.kind, "commit" | "continue_merge")
                    && let Some(tab) = self.tabs.iter_mut().find(|t| t.repo == *repo)
                {
                    tab.commit.reset(window, cx);
                }
                // Tras un squash, el mensaje que propone git (CONF-06, OP-02).
                if outcome.kind == "merge" {
                    self.offer_merge_message(repo, window, cx);
                }
                // Al deshacer un commit su mensaje vuelve a la caja, salvo
                // que ya se haya escrito otro.
                if let Some(message) = &outcome.restored_message
                    && let Some(tab) = self.tabs.iter_mut().find(|t| t.repo == *repo)
                    && tab.commit.is_untouched(cx)
                {
                    tab.commit.load_message(message, window, cx);
                }
            }
            Err(err) if outcome.stopped => {
                // Un merge detenido por conflictos: su mensaje va a la caja.
                if outcome.kind == "merge" {
                    self.offer_merge_message(repo, window, cx);
                }
                // Conflictos: no es un fallo; el aviso de arriba guía al usuario.
                log_operation(
                    tracing::Level::WARN,
                    repo_id,
                    &t_with("ops.stopped", &[("name", &outcome.label)]),
                    &outcome.record,
                    err,
                );
            }
            Err(err) => {
                let title = t_with("ops.failed", &[("name", &outcome.label)]);
                log_operation(
                    tracing::Level::ERROR,
                    repo_id,
                    &format!("{title}: {}", err.lines().next().unwrap_or_default()),
                    &outcome.record,
                    err,
                );
                let certificate = freekraken_git_cli::certificate_failure(err);
                let remedy = outcome
                    .op
                    .as_ref()
                    .and_then(|op| crate::op_errors::remedy(repo, outcome.kind, op, err, cx));
                let handled = remedy.is_some_and(|r| self.offer_remedy(r, repo, window, cx));
                match &outcome.op {
                    _ if handled => {}
                    _ if freekraken_git_cli::git_not_found(err) => {
                        self.offer_git_missing(window, cx);
                    }
                    Some(op) if certificate.is_some() => {
                        let server = certificate.unwrap_or_default();
                        crate::view::notify_error(window, format!("{title}\n{err}"), cx);
                        let (repo, op) = (repo.clone(), op.clone());
                        let retry: crate::connection::Retry = Rc::new(move |_, _, cx| {
                            repo.update(cx, |repo, cx| repo.run(op.clone(), cx));
                        });
                        self.offer_certificate_trust(server, err.clone(), retry, window, cx);
                    }
                    Some(op) if freekraken_git_cli::stale_lock_file(err).is_some() => {
                        let lock = freekraken_git_cli::stale_lock_file(err).unwrap_or_default();
                        self.offer_remove_lock(lock, op.clone(), repo.clone(), window, cx);
                    }
                    Some(Operation::Push(_))
                        if let Some(blocked) = freekraken_git_cli::push_protection(err) =>
                    {
                        self.show_push_protection(blocked, window, cx);
                    }
                    Some(Operation::Push(_))
                        if let Some(scope) = freekraken_git_cli::push_missing_scope(err) =>
                    {
                        // SYNC-10: el token no tiene el scope `workflow`.
                        self.confirm(
                            t("accounts.scope_push_title"),
                            t_with("accounts.scope_push_body", &[("scope", &scope)]),
                            t("accounts.reconnect"),
                            false,
                            Rc::new(Self::open_accounts),
                            window,
                            cx,
                        );
                    }
                    Some(Operation::Push(_)) if freekraken_git_cli::push_denied(err) => {
                        self.offer_fork_after_push(err.clone(), window, cx);
                    }
                    Some(Operation::Push(options))
                        if !options.force_with_lease && push_rejected(err) =>
                    {
                        self.offer_push_rejected(options.clone(), err.clone(), window, cx);
                    }
                    _ => crate::view::notify_error(window, format!("{title}\n{err}"), cx),
                }
            }
        }
        self.audit_operation(Origin::User, path, &outcome);
        self.refresh_activity(cx);
        cx.notify();
    }

    /// Apunta la operación en la auditoría: comandos, código de salida y
    /// refs que cambiaron.
    fn audit_operation(&self, origin: Origin, path: String, outcome: &OpOutcome) {
        let record = &outcome.record;
        let (refs_before, refs_after) = record.refs.clone().unzip();
        self.services.auditor.record(NewAudit {
            origin: Some(origin),
            repository_path: Some(path),
            operation: outcome.kind.to_owned(),
            command: (!record.commands.is_empty()).then(|| record.commands.join("\n")),
            exit_code: record.exit_code,
            refs_before,
            refs_after,
            ..NewAudit::default()
        });
    }

    /// Tras un fetch, avanza las ramas que siguen a su upstream (BR-08). La
    /// actual solo si no hay cambios ni una operación a medias. Va como
    /// operación de fondo: solo deja en el Activity Log lo que avanzó.
    fn fast_forward_after_fetch(&mut self, repo: &Entity<Repository>, cx: &mut Context<Self>) {
        let include_current = repo
            .read(cx)
            .snapshot()
            .is_some_and(|s| s.working.is_clean() && s.in_progress.is_none());
        self.background_ops.insert(repo.entity_id());
        repo.update(cx, |repo, cx| {
            repo.run(Operation::FastForwardTracking { include_current }, cx);
        });
    }

    /// Pone en la caja de commit (si no se escribió nada) el mensaje que
    /// propone git para el merge a medias o el squash.
    fn offer_merge_message(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = repo.read(cx).git().pending_merge_message() else {
            return;
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.repo == *repo)
            && tab.commit.is_untouched(cx)
        {
            tab.commit.load_message(&message, window, cx);
        }
    }

    /// Contador del largo del resumen con aviso al pasar del límite de las
    /// preferencias (COMMIT-01). Sin límite o sin resumen no se muestra.
    fn render_summary_length(&self, cx: &App) -> Option<AnyElement> {
        let limit = usize::try_from(self.settings.git.summary_limit).ok()?;
        let len = self.active_tab()?.commit.summary_len(cx);
        if limit == 0 || len == 0 {
            return None;
        }
        let theme = cx.theme();
        let over = len > limit;
        Some(
            h_flex()
                .debug_selector(|| "wip-summary-length".into())
                .justify_end()
                .gap_1()
                .text_xs()
                .text_color(if over {
                    theme.warning
                } else {
                    theme.muted_foreground
                })
                .when(over, |this| {
                    this.child(
                        div()
                            .debug_selector(|| "wip-summary-too-long".into())
                            .child(t_with(
                                "wip.summary_too_long",
                                &[("limit", &limit.to_string())],
                            )),
                    )
                })
                .child(format!("{len}/{limit}"))
                .into_any_element(),
        )
    }

    #[allow(clippy::unused_self, reason = "parte de la vista")]
    /// Push bloqueado por la protección de secretos del proveedor: qué
    /// secretos, dónde y los enlaces para permitirlos.
    fn show_push_protection(
        &mut self,
        blocked: freekraken_git_cli::PushProtection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let secrets = blocked.secrets.iter().enumerate().map(|(ix, secret)| {
                let allow = secret.allow_url.clone();
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().text_sm().child(if secret.kind.is_empty() {
                                t("ops.secret_unknown")
                            } else {
                                secret.kind.clone()
                            }))
                            .when_some(allow, |this, url| {
                                this.child(
                                    Button::new(("secret-allow", ix))
                                        .xsmall()
                                        .ghost()
                                        .label(t("ops.secret_allow"))
                                        .on_click(move |_, _, cx| cx.open_url(&url)),
                                )
                            }),
                    )
                    .children(
                        secret
                            .locations
                            .iter()
                            .map(|at| div().text_xs().text_color(muted).child(at.clone())),
                    )
            });
            let help = blocked.help_url.clone();
            dialog
                .title(t("ops.push_protection"))
                .w(px(560.))
                .child(
                    v_flex()
                        .gap_3()
                        .child(div().text_sm().child(t("ops.push_protection_body")))
                        .when(blocked.skip_by_message, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(t("ops.push_protection_skip")),
                            )
                        })
                        .children(secrets),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .when_some(help, |this, url| {
                            this.child(
                                Button::new("push-protection-help")
                                    .label(t("ops.push_protection_help"))
                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                            )
                        })
                        .child(
                            Button::new("push-protection-close")
                                .primary()
                                .label(t("pulls.close"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        ),
                )
        });
    }

    #[allow(clippy::unused_self, reason = "parte de la vista")]
    /// Push sin permiso de escritura: ofrece hacer un fork (pasa a ser
    /// `origin`) para publicar ahí.
    fn offer_fork_after_push(
        &mut self,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(t("ops.push_denied"))
                .description(format!("{}\n\n{error}", t("ops.push_denied_body")))
                .show_cancel(true)
                .cancel_text(t("wip.cancel"))
                .ok_text(t("fork.action"))
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.fork_repository(window, cx));
                    true
                })
        });
    }

    pub(crate) fn render_wip_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(tab) = self.active_tab() else {
            return div().into_any_element();
        };
        let repo = tab.repo.read(cx);
        let working = working(repo);
        let busy = repo.running().is_some();
        let open = tab
            .diff
            .read(cx)
            .target()
            .and_then(|t| Some((t.wip?, t.path.clone())));
        let theme = cx.theme().clone();
        let staged_count = working.staged.len();
        // Merge a medias sin conflictos: el botón lo termina (COMMIT-06).
        let merging = self.merge_ready(cx);
        let can_commit =
            (staged_count > 0 || merging || tab.commit.amend || tab.commit.allow_empty) && !busy;
        let (unstaged, staged) = tab.commit.rows(&working, cx);

        let unstaged_header = h_flex()
            .gap_1()
            .child(section_title(
                &t_with(
                    "wip.unstaged",
                    &[("count", &working.unstaged.len().to_string())],
                ),
                cx,
            ))
            .child(div().flex_1())
            .when(!working.unstaged.is_empty(), |this| {
                this.child(
                    Button::new("wip-discard-all")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Undo2))
                        .hint(t("wip.discard_all"))
                        .on_click(cx.listener(|this, _, window, cx| this.discard_all(window, cx))),
                )
                .child(
                    Button::new("wip-stage-all")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Plus))
                        .label(t("wip.stage_all"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run_operation(Operation::StageAll, cx);
                        })),
                )
            });
        let unstaged_header = crate::tutorial::highlight(
            unstaged_header,
            self.tutorial_highlights(crate::tutorial::TutorialTarget::Changes, cx),
            cx,
        );
        let staged_header = h_flex()
            .gap_1()
            .child(section_title(
                &t_with("wip.staged", &[("count", &staged_count.to_string())]),
                cx,
            ))
            .child(div().flex_1())
            .when(staged_count > 0, |this| {
                this.child(
                    Button::new("wip-stash-staged")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Archive))
                        .hint(t("wip.stash_staged"))
                        .on_click(cx.listener(|this, _, _, cx| this.stash_staged(cx))),
                )
            })
            .when(staged_count > 0, |this| {
                this.child(
                    Button::new("wip-unstage-all")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Minus))
                        .label(t("wip.unstage_all"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run_operation(Operation::UnstageAll, cx);
                        })),
                )
            });

        let commit = &tab.commit;
        let push_after = self.push_after_commit(&tab.repo);
        let commit_highlight =
            self.tutorial_highlights(crate::tutorial::TutorialTarget::CommitBox, cx);
        let commit_box = v_flex()
            .key_context(COMMIT_CONTEXT)
            .on_action(cx.listener(|this, _: &CommitChanges, window, cx| this.commit(window, cx)))
            .on_action(
                cx.listener(|this, _: &crate::actions::StageAllAndCommit, window, cx| {
                    this.stage_all_and_commit(window, cx);
                }),
            )
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(theme.border)
            .when(commit_highlight, |this| {
                crate::tutorial::highlight(this, true, cx).p_1()
            })
            .child(
                h_flex()
                    .gap_1()
                    .child(section_title(&t("wip.commit_title"), cx))
                    .child(div().flex_1())
                    .when(staged_count > 0 && self.settings.ai.enabled, |this| {
                        let busy = self.is_ai_busy();
                        // Mientras espera, el mismo botón la detiene.
                        this.child(if busy {
                            Button::new("wip-ai-stop")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::CircleX))
                                .label(t("ai.stop"))
                                .tooltip(t("ai.stop_tip"))
                                .on_click(cx.listener(|this, _, _, cx| this.stop_ai(cx)))
                        } else {
                            Button::new("wip-ai-message")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Sparkles))
                                .label(t("ai.generate"))
                                .tooltip(t("ai.generate_tip"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.generate_commit_message(window, cx);
                                }))
                        })
                        .when(staged_count > 1, |this| {
                            this.child(
                                Button::new("wip-ai-compose")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::Layers))
                                    .hint(t("ai.compose_tip"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ai_compose(window, cx);
                                    })),
                            )
                        })
                    })
                    .children(self.plugin_message_buttons(cx)),
            )
            .child(commit.summary_box.clone())
            .children(self.render_summary_length(cx))
            .child(commit.body_box.clone())
            .children(self.render_spelling(cx))
            .children(self.render_dictionary_notice(cx))
            .child(self.render_co_authors(cx))
            .child(
                Checkbox::new("wip-amend")
                    .label(t("wip.amend"))
                    .checked(commit.amend)
                    .on_click(cx.listener(|this, checked: &bool, window, cx| {
                        this.set_amend(*checked, window, cx);
                    })),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .text_xs()
                    .child(commit_option(
                        "wip-no-verify",
                        t("wip.no_verify"),
                        commit.no_verify,
                        |c, v| c.no_verify = v,
                        cx,
                    ))
                    .child(commit_option(
                        "wip-signoff",
                        t("wip.signoff"),
                        commit.signoff,
                        |c, v| c.signoff = v,
                        cx,
                    ))
                    .child(commit_option(
                        "wip-allow-empty",
                        t("wip.allow_empty"),
                        commit.allow_empty,
                        |c, v| c.allow_empty = v,
                        cx,
                    ))
                    .child(
                        Checkbox::new("wip-push-after")
                            .label(t("wip.push_after_commit"))
                            .checked(push_after)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_push_after_commit(*checked, cx);
                            })),
                    ),
            )
            .children(self.render_commit_warnings(cx))
            .child(
                Button::new("wip-commit")
                    .primary()
                    .small()
                    .w_full()
                    .icon(Icon::new(IconName::GitCommitHorizontal))
                    .label(match (commit.amend && !merging, push_after) {
                        _ if merging && push_after => t("wip.commit_merge_push_button"),
                        _ if merging => t("wip.commit_merge_button"),
                        (true, false) => t("wip.amend_button"),
                        (true, true) => t("wip.amend_push_button"),
                        (false, false) => {
                            freekraken_i18n::t_count("wip.commit_button", staged_count, &[])
                        }
                        (false, true) => {
                            freekraken_i18n::t_count("wip.commit_push_button", staged_count, &[])
                        }
                    })
                    .disabled(!can_commit)
                    .on_click(cx.listener(|this, _, window, cx| this.commit(window, cx))),
            );

        let no_changes = working.unstaged.is_empty() && staged_count == 0;
        let all_filter = tab.commit.filter.read(cx).value().to_string();
        let tree = self.daily.tree_view;
        let files = v_flex()
            .key_context(crate::daily::WIP_FILES_CONTEXT)
            .when_some(self.daily.focus.as_ref(), |this, focus| {
                this.track_focus(focus)
            })
            .on_action(
                cx.listener(|this, _: &crate::daily::StageSelection, window, cx| {
                    this.act_on_selection(WipAction::Stage, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::daily::UnstageSelection, window, cx| {
                    this.act_on_selection(WipAction::Unstage, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::daily::DiscardSelection, window, cx| {
                    this.act_on_selection(WipAction::Discard, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::daily::SelectAllFiles, _, cx| {
                    this.select_all_files(cx);
                }),
            )
            .gap_3()
            .children(self.render_selection_bar(cx))
            .children(self.render_whitespace_warning(cx))
            .child(
                v_flex()
                    .gap_1()
                    .child(unstaged_header)
                    .child(self.render_wip_files(unstaged, open.clone(), cx)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(staged_header)
                    .child(self.render_wip_files(staged, open, cx)),
            );
        v_flex()
            .p_3()
            .gap_3()
            .text_sm()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .text_base()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t("right.wip_title")),
                    )
                    .child(
                        Button::new("wip-all-files")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::FolderSearch))
                            .selected(self.daily.all_files)
                            .hint(t(if self.daily.all_files {
                                "wip.hide_all_files"
                            } else {
                                "wip.show_all_files"
                            }))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_all_files(cx))),
                    )
                    .when(!no_changes, |this| {
                        this.child(
                            Button::new("wip-tree-toggle")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(if tree {
                                    IconName::ListOrdered
                                } else {
                                    IconName::Folders
                                }))
                                .hint(t(if tree {
                                    "wip.path_view"
                                } else {
                                    "wip.tree_view"
                                }))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_wip_tree(cx))),
                        )
                    }),
            )
            .when(
                working.unstaged.len() + staged_count > 1 || self.daily.all_files,
                |this| {
                    this.child(
                        h_flex()
                            .gap_1()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&tab.commit.filter)
                                        .small()
                                        .prefix(Icon::new(IconName::Search).xsmall())
                                        .cleanable(true),
                                ),
                            )
                            .child(Self::kind_filter_button(tab.commit.kinds, cx)),
                    )
                },
            )
            .map(|this| {
                if no_changes {
                    this.child(self.render_no_changes(cx))
                } else {
                    this.child(files)
                }
            })
            .when(self.daily.all_files, |this| {
                this.child(self.render_all_files(&all_filter, cx))
            })
            .child(commit_box)
            .into_any_element()
    }

    /// Botón con los tipos de cambio que se muestran.
    fn kind_filter_button(kinds: KindFilter, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        Button::new("wip-kinds")
            .ghost()
            .small()
            .icon(Icon::new(IconName::Funnel))
            .selected(!kinds.is_empty())
            .hint(t("wip.kinds"))
            .dropdown_menu(move |menu, _, _| {
                let item = |kind: ChangeKind| {
                    let view = view.clone();
                    PopupMenuItem::new(t(kind.label()))
                        .checked(kinds.contains(kind))
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| this.toggle_change_kind(kind, cx));
                        })
                };
                let menu = ChangeKind::SIDES
                    .into_iter()
                    .fold(menu, |menu, kind| menu.item(item(kind)))
                    .separator();
                let menu = ChangeKind::STATUSES
                    .into_iter()
                    .fold(menu, |menu, kind| menu.item(item(kind)));
                let view = view.clone();
                menu.separator().item(
                    PopupMenuItem::new(t("wip.kinds_all"))
                        .disabled(kinds.is_empty())
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.change_kinds(|kinds| *kinds = KindFilter::default(), cx);
                            });
                        }),
                )
            })
    }

    /// Muestra u oculta los cambios de un tipo en la lista.
    pub fn toggle_change_kind(&mut self, kind: ChangeKind, cx: &mut Context<Self>) {
        self.change_kinds(|kinds| kinds.toggle(kind), cx);
    }

    fn change_kinds(&mut self, change: impl FnOnce(&mut KindFilter), cx: &mut Context<Self>) {
        if let Some(ix) = self.active
            && let Some(tab) = self.tabs.get_mut(ix)
        {
            change(&mut tab.commit.kinds);
            cx.notify();
        }
    }

    fn render_wip_files(
        &self,
        files: FileRows,
        open: Option<(WipSide, PathBuf)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let side = files.side;
        let prefix = match side {
            WipSide::Staged => "wip-staged",
            WipSide::Unstaged => "wip-unstaged",
        };
        let count = files.len();
        if count == 0 {
            return v_flex()
                .child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("wip.none")),
                )
                .into_any_element();
        }
        // Rutas en el orden de la lista (para elegir un rango con Mayús).
        let list: Rc<[PathBuf]> = (0..count)
            .filter_map(|ix| files.get(ix).map(|f| f.path.clone()))
            .collect();
        let rows: Rc<[ListRow]> = if self.daily.tree_view {
            let names: Vec<String> = list
                .iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            crate::tree::flatten(&refs, &self.daily.collapsed, prefix, "")
                .into_iter()
                .map(|row| match row {
                    crate::tree::TreeRow::Folder {
                        depth,
                        key,
                        name,
                        expanded,
                        count,
                    } => ListRow::Folder {
                        depth,
                        key,
                        name,
                        expanded,
                        count,
                    },
                    crate::tree::TreeRow::Leaf { depth, index, name } => ListRow::File {
                        ix: index,
                        depth,
                        name: Some(name),
                    },
                })
                .collect()
        } else {
            (0..count)
                .map(|ix| ListRow::File {
                    ix,
                    depth: 0,
                    name: None,
                })
                .collect()
        };
        let repo_id = self.active_repo().map(|r| r.entity_id());
        let selection = self.daily.selection.clone();
        // Lista virtual: solo se construyen las filas visibles, así que miles
        // de archivos sin seguir no bloquean la ventana.
        #[allow(clippy::cast_precision_loss, reason = "pocas filas visibles")]
        let height = rows.len().min(MAX_VISIBLE_FILES) as f32 * FILE_ROW_HEIGHT;
        let view = cx.entity();
        uniform_list(prefix, rows.len(), move |range, _, cx| {
            range
                .filter_map(|row_ix| match rows.get(row_ix)? {
                    ListRow::Folder {
                        depth,
                        key,
                        name,
                        expanded,
                        count,
                    } => Some(wip_folder_row(
                        &view, prefix, row_ix, *depth, key, name, *expanded, *count, cx,
                    )),
                    ListRow::File { ix, depth, name } => {
                        let file = files.get(*ix)?;
                        let selected =
                            repo_id.is_some_and(|repo| selection.contains(repo, side, &file.path));
                        Some(wip_file_row(
                            &view,
                            prefix,
                            *ix,
                            file,
                            side,
                            open.as_ref(),
                            &RowLook {
                                selected,
                                depth: *depth,
                                name: name.clone(),
                                list: list.clone(),
                            },
                            cx,
                        ))
                    }
                })
                .collect()
        })
        .w_full()
        .h(px(height))
        .into_any_element()
    }
}

/// Fila de las listas del WIP: un archivo o, en la vista en árbol, una
/// carpeta.
enum ListRow {
    Folder {
        depth: usize,
        key: String,
        name: String,
        expanded: bool,
        count: usize,
    },
    File {
        /// Índice en la lista de archivos (filtrada).
        ix: usize,
        depth: usize,
        /// Nombre a mostrar en la vista en árbol (sin la carpeta).
        name: Option<String>,
    },
}

/// Cómo se pinta la fila de un archivo.
struct RowLook {
    selected: bool,
    depth: usize,
    name: Option<String>,
    /// Rutas de la lista, para la selección con Mayús.
    list: Rc<[PathBuf]>,
}

/// Sangría de cada nivel de la vista en árbol.
const TREE_INDENT: f32 = 12.0;

/// Carpeta de la vista en árbol: un clic la pliega o la despliega.
#[allow(clippy::too_many_arguments, reason = "datos de la fila")]
fn wip_folder_row(
    view: &Entity<Workspace>,
    prefix: &'static str,
    row_ix: usize,
    depth: usize,
    key: &str,
    name: &str,
    expanded: bool,
    count: usize,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let key = key.to_owned();
    let view = view.clone();
    #[allow(clippy::cast_precision_loss, reason = "profundidad pequeña")]
    let indent = depth as f32 * TREE_INDENT;
    h_flex()
        .id((SharedString::from(format!("{prefix}-folder")), row_ix))
        .h(px(FILE_ROW_HEIGHT))
        .w_full()
        .gap_1()
        .pl(px(indent))
        .rounded(theme.radius)
        .text_xs()
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_click(move |_, _, cx| {
            let key = key.clone();
            view.update(cx, |this, cx| this.toggle_wip_folder(key, cx));
        })
        .child(
            Icon::new(if expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .xsmall(),
        )
        .child(
            Icon::new(IconName::Folder)
                .xsmall()
                .text_color(theme.muted_foreground),
        )
        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
        .child(
            div()
                .text_color(theme.muted_foreground)
                .child(count.to_string()),
        )
        .into_any_element()
}

/// Archivos que se nombran en una pregunta (del resto, cuántos son).
const NAMED_FILES: usize = 8;
/// Filas visibles de cada lista de archivos antes de desplazarse.
const MAX_VISIBLE_FILES: usize = 20;
const FILE_ROW_HEIGHT: f32 = 24.0;

fn path_matches(path: &std::path::Path, filter: &str) -> bool {
    path.to_string_lossy().to_lowercase().contains(filter)
}

/// Una fila de las listas de archivos del WIP.
#[allow(clippy::too_many_arguments, reason = "datos de la fila")]
fn wip_file_row(
    view: &Entity<Workspace>,
    prefix: &'static str,
    ix: usize,
    file: &WipFile,
    side: WipSide,
    open: Option<&(WipSide, PathBuf)>,
    look: &RowLook,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let color = status_color(file.status, cx);
    let path = look
        .name
        .clone()
        .unwrap_or_else(|| file.path.display().to_string());
    let full_path = file.path.display().to_string();
    let is_open = open.is_some_and(|(s, p)| *s == side && *p == file.path);
    let tooltip: SharedString = match &file.old_path {
        Some(old) => format!("{} → {full_path}", old.display()).into(),
        None => full_path.clone().into(),
    };
    let menu_path = file.path.clone();
    let menu_status = file.status;
    let menu_view = view.clone();
    let (icon, action, action_tip) = match side {
        WipSide::Unstaged => (IconName::Plus, WipAction::Stage, t("diff.stage_file")),
        WipSide::Staged => (IconName::Minus, WipAction::Unstage, t("diff.unstage_file")),
    };
    let on_click = {
        let view = view.clone();
        let list = look.list.clone();
        move |event: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            let modifiers = event.modifiers();
            view.update(cx, |this, cx| {
                this.wip_row_clicked(side, ix, &list, modifiers, window, cx);
            });
        }
    };
    #[allow(clippy::cast_precision_loss, reason = "profundidad pequeña")]
    let indent = look.depth as f32 * TREE_INDENT;
    let run = |action: WipAction| {
        let view = view.clone();
        let path = file.path.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            view.update(cx, |this, cx| {
                this.wip_action(vec![path.clone()], action, window, cx);
            });
        }
    };
    h_flex()
        .id((prefix, ix))
        .h(px(FILE_ROW_HEIGHT))
        .w_full()
        .gap_2()
        .px_1()
        .pl(px(indent + 4.))
        .rounded(theme.radius)
        .text_xs()
        .cursor_pointer()
        .when(is_open || look.selected, |this| this.bg(theme.list_active))
        .when(look.selected, |this| {
            this.border_1().border_color(theme.ring)
        })
        .hover(|s| s.bg(theme.list_hover))
        .on_click(on_click)
        .tooltip(move |window, cx| {
            gpui::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .child(
            div()
                .w(px(12.))
                .flex_shrink_0()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(color)
                .child(file.status.letter().to_string()),
        )
        .child(div().flex_1().min_w_0().truncate().child(path))
        .children(crate::modules_ui::submodule_badge(view, &file.path, cx))
        .children(crate::modules_ui::lfs_badge(view, &file.path, cx))
        .when(side == WipSide::Unstaged, |this| {
            this.child(
                Button::new((SharedString::from(format!("{prefix}-discard")), ix))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Undo2))
                    .hint(t("diff.discard_file"))
                    .on_click(run(WipAction::Discard)),
            )
        })
        .child(
            Button::new((SharedString::from(format!("{prefix}-action")), ix))
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .hint(action_tip)
                .on_click(run(action)),
        )
        .context_menu(move |menu, _, cx| {
            let menu = wip_file_menu(&menu_view, menu, &menu_path, side, menu_status);
            let menu = crate::modules_ui::file_extra_items(&menu_view, menu, &menu_path, cx);
            let origin = crate::plugins::FileOrigin::Wip(side);
            let extra = menu_view.read(cx).plugin_file_entries(&menu_path, origin);
            crate::ref_menu::fill_menu(&menu_view, extra, menu)
        })
        .into_any_element()
}

/// Si git rechazó el push porque el remoto tiene commits que no están aquí.
fn push_rejected(error: &str) -> bool {
    [
        "[rejected]",
        "non-fast-forward",
        "fetch first",
        "[remote rejected]",
    ]
    .iter()
    .any(|needle| error.contains(needle))
        && !error.contains("protected branch")
}

/// Cómo terminó una operación, para la telemetría (sin el mensaje).
/// Tamaño a partir del cual un archivo stageado merece el aviso (STAGE-08):
/// los proveedores suelen rechazar archivos de más de 100 MiB.
const LARGE_FILE_LIMIT: u64 = 100 * 1024 * 1024;

/// Tras stagear, avisa de los archivos de más de 100 MiB que no van por Git
/// LFS y sugiere usarlo.
fn warn_large_files(repo: &Entity<Repository>, op: &Operation, window: &mut Window, cx: &mut App) {
    let paths: Vec<PathBuf> = match op {
        Operation::Stage(paths) => paths.clone(),
        Operation::StageAll => working(repo.read(cx))
            .unstaged
            .iter()
            .map(|f| f.path.clone())
            .collect(),
        _ => return,
    };
    let large = repo.read(cx).git().large_files(&paths, LARGE_FILE_LIMIT);
    if large.is_empty() {
        return;
    }
    let files = large
        .iter()
        .map(|(path, size)| {
            #[allow(clippy::cast_precision_loss, reason = "solo para mostrar")]
            let mib = *size as f64 / (1024.0 * 1024.0);
            format!("{} ({mib:.0} MiB)", path.display())
        })
        .collect::<Vec<_>>()
        .join(", ");
    crate::view::notify_warning(window, t_with("wip.large_files", &[("files", &files)]), cx);
}

fn operation_result(outcome: &freekraken_repo_state::OpOutcome) -> OperationResult {
    match &outcome.result {
        Ok(_) => OperationResult::Ok,
        Err(_) if outcome.stopped => OperationResult::Stopped,
        Err(err) if crate::git_actions::is_auth_error(err) => OperationResult::AuthFailed,
        Err(err) if push_rejected(err) => OperationResult::Rejected,
        Err(_) => OperationResult::Failed,
    }
}

/// Casilla de una opción del commit.
fn commit_option(
    id: &'static str,
    label: String,
    checked: bool,
    set: fn(&mut CommitBox, bool),
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    Checkbox::new(id)
        .label(label)
        .checked(checked)
        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
            if let Some(ix) = this.active
                && let Some(tab) = this.tabs.get_mut(ix)
            {
                set(&mut tab.commit, *checked);
                cx.notify();
            }
        }))
}

/// Lo que hace una entrada del menú de un archivo.
type FileAction = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// Menú contextual de un archivo del WIP.
fn wip_file_menu(
    view: &Entity<Workspace>,
    menu: PopupMenu,
    path: &std::path::Path,
    side: WipSide,
    status: FileStatus,
) -> PopupMenu {
    let item = |label: String, action: FileAction| {
        let view = view.clone();
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let action = action.clone();
            view.update(cx, |this, cx| action(this, window, cx));
        })
    };
    let p = path.to_path_buf();
    let rel = path.to_string_lossy().replace('\\', "/");
    let mut menu = menu.item(item(
        t("wip.open_diff"),
        Rc::new({
            let p = p.clone();
            move |this, window, cx| this.open_wip_diff(p.clone(), side, window, cx)
        }),
    ));
    if status != FileStatus::Deleted {
        menu = menu
            .item(item(
                t("editor.edit_file"),
                Rc::new({
                    let p = p.clone();
                    move |this, window, cx| this.edit_file(&p, window, cx)
                }),
            ))
            .item(item(
                t("tools.open_in_editor"),
                Rc::new({
                    let p = p.clone();
                    move |this, window, cx| {
                        let absolute = this
                            .active_tab()
                            .map(|tab| tab.repo.read(cx).path().join(&p));
                        this.open_in_editor(absolute, window, cx);
                    }
                }),
            ))
            .item(item(
                t("editor.delete_file"),
                Rc::new({
                    let p = p.clone();
                    move |this, window, cx| {
                        if let Some(root) = this
                            .active_tab()
                            .map(|t| t.repo.read(cx).path().to_path_buf())
                        {
                            this.confirm_delete_file(root.join(&p), window, cx);
                        }
                    }
                }),
            ));
    }
    let (label, action) = match side {
        WipSide::Unstaged => (t("diff.stage_file"), WipAction::Stage),
        WipSide::Staged => (t("diff.unstage_file"), WipAction::Unstage),
    };
    menu = menu.item(item(
        label,
        Rc::new({
            let p = p.clone();
            move |this, window, cx| this.wip_action(vec![p.clone()], action, window, cx)
        }),
    ));
    if side == WipSide::Unstaged {
        menu = menu.item(item(
            t("diff.discard_file"),
            Rc::new({
                let p = p.clone();
                move |this, window, cx| {
                    this.wip_action(vec![p.clone()], WipAction::Discard, window, cx);
                }
            }),
        ));
    }
    if status == FileStatus::Conflicted {
        for (key, side) in [
            (
                "conflict.take_ours",
                freekraken_repo_state::ConflictSide::Ours,
            ),
            (
                "conflict.take_theirs",
                freekraken_repo_state::ConflictSide::Theirs,
            ),
        ] {
            menu = menu.item(item(
                t(key),
                Rc::new({
                    let p = p.clone();
                    move |this, _, cx| {
                        this.run_operation(
                            Operation::Resolve {
                                paths: vec![p.clone()],
                                side: Some(side),
                            },
                            cx,
                        );
                    }
                }),
            ));
        }
    } else {
        menu = menu.item(item(
            t("menu.external_diff"),
            Rc::new({
                let p = p.clone();
                move |this, window, cx| this.launch_difftool(&p, None, None, window, cx)
            }),
        ));
    }
    if status != FileStatus::Conflicted {
        menu = menu.item(item(
            t("wip.stash_file"),
            Rc::new({
                let p = p.clone();
                move |this, _, cx| {
                    this.run_operation(
                        Operation::StashPush {
                            message: None,
                            include_untracked: true,
                            paths: vec![p.clone()],
                        },
                        cx,
                    );
                }
            }),
        ));
    }
    menu = menu.separator();
    let tracked = status != FileStatus::Untracked;
    let ignore = |pattern: String| -> FileAction {
        Rc::new(move |this, _, cx| {
            this.run_operation(
                Operation::Ignore {
                    pattern: pattern.clone(),
                    untrack: tracked,
                },
                cx,
            );
        })
    };
    // Con un archivo que ya se sigue, ignorar también deja de seguir todo lo
    // que coincide: si no, el patrón no tendría efecto.
    let label = |key: &str, names: &[(&str, &str)]| {
        let text = t_with(key, names);
        if tracked {
            t_with("wip.ignore_untrack", &[("ignore", &text)])
        } else {
            text
        }
    };
    menu = menu.item(item(
        label("wip.ignore_file", &[]),
        ignore(format!("/{rel}")),
    ));
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let pattern = format!("*.{ext}");
        menu = menu.item(item(
            label("wip.ignore_ext", &[("ext", &pattern)]),
            ignore(pattern.clone()),
        ));
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let dir = format!("/{}/", dir.to_string_lossy().replace('\\', "/"));
        menu = menu.item(item(
            label("wip.ignore_dir", &[("dir", &dir)]),
            ignore(dir.clone()),
        ));
    }
    menu = menu.separator();
    let copy = rel.clone();
    menu = menu.item(item(
        t("wip.copy_path"),
        Rc::new(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
        }),
    ));
    menu.item(item(
        t("wip.reveal"),
        Rc::new(move |this, _, cx| {
            if let Some(tab) = this.active_tab() {
                let full = tab.repo.read(cx).path().join(&p);
                cx.reveal_path(&full);
            }
        }),
    ))
}

fn section_title(text: &str, cx: &App) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.to_uppercase())
}

/// Archivos de lo que va al commit que añaden un secreto o que suelen
/// guardarlos (`.env`, claves privadas).
fn secret_files(git: &freekraken_git_cli::GitCli, stage_all: bool) -> Vec<String> {
    /// Un archivo nuevo más grande no se lee.
    const MAX_BYTES: u64 = 1024 * 1024;
    let diff = |args: &[&str]| {
        let mut all = vec![
            "-c",
            "core.quotepath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
        ];
        all.extend(args);
        git.run(&all, None)
            .map_or_default(|out| freekraken_ai::files_with_secrets(&out.stdout))
    };
    let mut files = diff(&["--cached"]);
    if stage_all {
        files.extend(diff(&[]));
        let list = ["ls-files", "--others", "--exclude-standard", "-z"];
        let untracked = git.run(&list, None).map_or_default(|out| out.stdout);
        files.extend(
            untracked
                .split('\0')
                .filter(|path| !path.is_empty())
                .filter(|path| {
                    let full = git.workdir().join(path);
                    freekraken_ai::is_sensitive_file(path)
                        || (std::fs::metadata(&full).is_ok_and(|m| m.len() <= MAX_BYTES)
                            && std::fs::read_to_string(&full)
                                .is_ok_and(|text| freekraken_ai::has_secret(&text)))
                })
                .map(str::to_owned),
        );
    }
    files.sort();
    files.dedup();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_add_up_within_a_group_and_narrow_between_groups() {
        let shows = |kinds: &[ChangeKind], side, status| {
            let mut filter = KindFilter::default();
            for kind in kinds {
                filter.toggle(*kind);
            }
            filter.shows(side, status)
        };
        let (staged, unstaged) = (WipSide::Staged, WipSide::Unstaged);
        // Sin elegir nada se ve todo.
        assert!(shows(&[], staged, FileStatus::Deleted));
        // Dos estados se suman.
        let both = [ChangeKind::New, ChangeKind::Deleted];
        assert!(shows(&both, unstaged, FileStatus::Untracked));
        assert!(shows(&both, staged, FileStatus::Deleted));
        assert!(!shows(&both, staged, FileStatus::Modified));
        // Un lado y un estado se deben cumplir a la vez.
        let new_staged = [ChangeKind::Staged, ChangeKind::New];
        assert!(shows(&new_staged, staged, FileStatus::Added));
        assert!(!shows(&new_staged, unstaged, FileStatus::Untracked));
        assert!(!shows(&new_staged, staged, FileStatus::Modified));
        // Elegir dos veces lo quita.
        assert!(shows(
            &[ChangeKind::New, ChangeKind::New],
            staged,
            FileStatus::Modified
        ));
    }
}
