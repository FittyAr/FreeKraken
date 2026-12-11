//! Partes de la vista jj que van más allá del detalle básico: comparar un
//! merge con cada padre, los conflictos de jj (listar, ver con sus
//! marcadores y resolverlos con un lado o a tres vías en la herramienta de
//! conflictos) y el split por bloques o líneas (también de renombrados y
//! borrados; los binarios, enteros).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use freekraken_diff_view::{ConflictChoice, ConflictEvent, ConflictView};
use freekraken_git::{DiffLineKind, FULL_CONTEXT, FileDiff, FileStatus, Oid, RepoReader};
use freekraken_i18n::{t, t_with};
use freekraken_jj_cli::{
    Change, ChangedFile, JjCommand, JjError, PartialSplit, ResolveSide, SplitContent,
};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px, uniform_list,
};

use super::{Files, JjView, JobKind, muted};
use crate::split::{blocks, flat_lines, partial_content};

/// Líneas cambiadas que se muestran por archivo al elegir bloques.
const MAX_PICK_LINES: usize = 400;

/// Conflictos del change elegido.
pub(super) enum Conflicts {
    None,
    Loading,
    Ready {
        commit: String,
        files: Arc<Vec<String>>,
    },
    Failed(SharedString),
}

/// Diff completo de un archivo desplegado para el split por líneas.
pub(super) enum SplitDiff {
    Loading,
    Ready(Arc<FileDiff>),
    /// Binario o demasiado grande: solo se separa entero.
    WholeOnly,
    Failed(SharedString),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TextKind {
    /// Archivo con los marcadores de conflicto de jj.
    Conflict,
    /// Diff calculado por jj (un merge contra sus padres combinados).
    Patch,
}

pub(super) enum TextState {
    Loading,
    Ready(Arc<Vec<SharedString>>),
    Failed(SharedString),
}

/// Texto de jj que ocupa el panel derecho.
pub(super) struct TextPanel {
    kind: TextKind,
    revision: String,
    path: String,
    state: TextState,
}

/// Bytes de `path` en `commit` (vacío si no existe).
fn content_at(
    reader: &dyn RepoReader,
    base: Oid,
    commit: Oid,
    path: &str,
) -> Result<Vec<u8>, JjError> {
    let diff = reader
        .compare_file_diff(base, commit, Path::new(path), 0)
        .map_err(|err| JjError::Parse(err.to_string()))?;
    blob(reader, diff.new_blob)
}

fn blob(reader: &dyn RepoReader, oid: Option<Oid>) -> Result<Vec<u8>, JjError> {
    let Some(oid) = oid else {
        return Ok(Vec::new());
    };
    reader
        .blob(oid, u64::MAX)
        .map_err(|err| JjError::Parse(err.to_string()))?
        .ok_or_else(|| JjError::Parse(format!("falta el blob {oid}")))
}

/// Diff de `path` (un renombrado desde `source`) con el lado viejo tomado
/// de `source` en el padre. jj y gix detectan los renombrados cada uno a su
/// manera: si gix no los emparejó, el diff de `path` sale como archivo
/// nuevo.
fn renamed_diff(
    reader: &dyn RepoReader,
    parent: Oid,
    commit: Oid,
    path: &str,
    source: &str,
) -> Result<FileDiff, JjError> {
    let diff = reader
        .compare_file_diff(parent, commit, Path::new(path), FULL_CONTEXT)
        .map_err(|err| JjError::Parse(err.to_string()))?;
    if diff.old_blob.is_some() && diff.old_path.as_deref() == Some(Path::new(source)) {
        return Ok(diff);
    }
    // Del change al padre, `source` aparece: su lado nuevo es el del padre.
    let old_blob = reader
        .compare_file_diff(commit, parent, Path::new(source), 0)
        .map_err(|err| JjError::Parse(err.to_string()))?
        .new_blob;
    let old = blob(reader, old_blob)?;
    let new = blob(reader, diff.new_blob)?;
    let binary = is_binary(&old) || is_binary(&new);
    let hunks = if binary {
        Vec::new()
    } else {
        freekraken_git::build_hunks(
            &String::from_utf8_lossy(&old),
            &String::from_utf8_lossy(&new),
            FULL_CONTEXT,
        )
    };
    Ok(FileDiff {
        old_path: Some(source.into()),
        status: FileStatus::Renamed,
        binary,
        old_size: old.len() as u64,
        old_blob,
        hunks,
        ..diff
    })
}

/// Heurística de Git: un NUL en los primeros 8000 bytes.
fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

/// Lo que se separa en la primera parte de un split parcial.
struct Selection {
    whole: Vec<ChangedFile>,
    lines: Vec<(String, Arc<FileDiff>, BTreeSet<usize>)>,
}

/// Archivos de la primera parte para un archivo separado por líneas: en un
/// renombrado, el origen desaparece (con el archivo nuevo va el
/// renombrado); en un borrado, elegir todas las líneas es borrarlo.
fn picked_files(
    path: &str,
    diff: &FileDiff,
    picked: &BTreeSet<usize>,
    old: &[u8],
    new: &[u8],
) -> Option<Vec<(String, SplitContent)>> {
    let mut files = Vec::new();
    if diff.status == FileStatus::Renamed
        && let Some(source) = &diff.old_path
    {
        let source = source.to_string_lossy().replace('\\', "/");
        if source != path {
            files.push((source, SplitContent::Absent));
        }
    }
    let changed = flat_lines(diff)
        .iter()
        .filter(|l| l.kind != DiffLineKind::Context)
        .count();
    let content = if diff.status == FileStatus::Deleted && picked.len() >= changed {
        SplitContent::Absent
    } else {
        SplitContent::Bytes(partial_content(old, new, diff, picked)?)
    };
    files.push((path.to_owned(), content));
    Some(files)
}

/// Archivos de la primera parte con su contenido.
fn build_plan_files(
    reader: &dyn RepoReader,
    parent: Oid,
    commit: Oid,
    selection: &Selection,
) -> Result<Vec<(String, SplitContent)>, JjError> {
    let mut files = Vec::new();
    for file in &selection.whole {
        if let Some(source) = &file.source
            && file.status == FileStatus::Renamed
        {
            files.push((source.clone(), SplitContent::Absent));
        }
        let content = if file.status == FileStatus::Deleted {
            SplitContent::Absent
        } else {
            SplitContent::Bytes(content_at(reader, parent, commit, &file.path)?)
        };
        files.push((file.path.clone(), content));
    }
    for (path, diff, picked) in &selection.lines {
        let old = blob(reader, diff.old_blob)?;
        let new = blob(reader, diff.new_blob)?;
        let picked = picked_files(path, diff, picked, &old, &new)
            .ok_or_else(|| JjError::Parse(format!("no se pudo separar {path} por líneas")))?;
        files.extend(picked);
    }
    Ok(files)
}

impl JjView {
    pub(super) fn reset_split_lines(&mut self) {
        self.split_lines.clear();
        self.split_expanded.clear();
        self.split_diffs.clear();
        self.split_tasks.clear();
    }

    /// El archivo admite elegir bloques o líneas: change con un solo padre
    /// (los binarios se despliegan para elegirlos enteros).
    pub(super) fn can_pick_lines(&self, file: &ChangedFile) -> bool {
        self.selected_change().is_some_and(|c| c.parents.len() == 1)
            && matches!(
                file.status,
                FileStatus::Modified
                    | FileStatus::Added
                    | FileStatus::Deleted
                    | FileStatus::Renamed
                    | FileStatus::Copied
            )
    }

    /// El archivo es un renombrado: (origen).
    fn rename_source(&self, path: &str) -> Option<String> {
        self.files()?
            .iter()
            .find(|f| f.path == path && f.status == FileStatus::Renamed)
            .and_then(|f| f.source.clone())
    }

    /// Separa solo el renombrado de `path` (sin líneas), o deja de hacerlo.
    fn toggle_split_rename(&mut self, path: &str, cx: &mut Context<Self>) {
        self.split_paths.remove(path);
        match self.split_lines.get(path) {
            Some(lines) if lines.is_empty() => {
                self.split_lines.remove(path);
            }
            Some(_) => {}
            None => {
                self.split_lines.insert(path.to_owned(), BTreeSet::new());
            }
        }
        cx.notify();
    }

    pub(super) fn toggle_split_expanded(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.split_expanded.remove(path) {
            self.split_expanded.insert(path.to_owned());
            if !self.split_diffs.contains_key(path) {
                self.load_split_diff(path, cx);
            }
        }
        cx.notify();
    }

    fn load_split_diff(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(change) = self.selected_change() else {
            return;
        };
        let (Some(commit), Some(parent)) = (
            change.oid(),
            change.parents.first().and_then(|p| p.parse::<Oid>().ok()),
        ) else {
            return;
        };
        let commit_id = change.commit_id.clone();
        self.split_diffs.insert(path.to_owned(), SplitDiff::Loading);
        let reader = self.reader.clone();
        let file = path.to_owned();
        let source = self.rename_source(path);
        let task = cx.background_spawn(async move {
            match source {
                Some(source) => renamed_diff(reader.as_ref(), parent, commit, &file, &source),
                None => reader
                    .compare_file_diff(parent, commit, Path::new(&file), FULL_CONTEXT)
                    .map_err(|err| JjError::Parse(err.to_string())),
            }
        });
        let file = path.to_owned();
        self.split_tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.files_commit.as_deref() != Some(commit_id.as_str()) {
                    return;
                }
                let state = match result {
                    Ok(diff) if diff.binary || diff.too_large || diff.submodule => {
                        SplitDiff::WholeOnly
                    }
                    Ok(diff) => SplitDiff::Ready(Arc::new(diff)),
                    Err(err) => SplitDiff::Failed(err.to_string().into()),
                };
                this.split_diffs.insert(file, state);
                cx.notify();
            });
        }));
    }

    /// Marca o desmarca líneas del split (todas si ya estaban todas).
    fn toggle_split_lines(&mut self, path: &str, lines: &[usize], cx: &mut Context<Self>) {
        self.split_paths.remove(path);
        let set = self.split_lines.entry(path.to_owned()).or_default();
        if lines.iter().all(|ix| set.contains(ix)) {
            for ix in lines {
                set.remove(ix);
            }
        } else {
            set.extend(lines.iter().copied());
        }
        if set.is_empty() {
            self.split_lines.remove(path);
        }
        cx.notify();
    }

    /// Split con bloques o líneas elegidos (y archivos enteros, si los hay).
    pub(super) fn split_partial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.selected_change().cloned() else {
            return;
        };
        let (Some(commit), Some(parent_id)) = (change.oid(), change.parents.first().cloned())
        else {
            return;
        };
        let Ok(parent) = parent_id.parse::<Oid>() else {
            return;
        };
        let Files::Ready(files) = &self.files else {
            return;
        };
        let whole = files
            .iter()
            .filter(|f| self.split_paths.contains(&f.path))
            .cloned()
            .collect();
        let lines = self
            .split_lines
            .iter()
            .filter_map(|(path, picked)| match self.split_diffs.get(path) {
                Some(SplitDiff::Ready(diff)) => Some((path.clone(), diff.clone(), picked.clone())),
                _ => None,
            })
            .collect();
        let selection = Selection { whole, lines };
        let message = self.split_message.read(cx).value().trim().to_owned();
        self.split_message
            .update(cx, |state, cx| state.set_value("", window, cx));
        let reader = self.reader.clone();
        let revision = change.change_id.clone();
        self.run_job(
            t("jj.op.split"),
            JobKind::Other,
            Box::new(move |backend| {
                let files = build_plan_files(reader.as_ref(), parent, commit, &selection)?;
                backend.split_partial(&PartialSplit {
                    revision,
                    parent: parent_id,
                    files,
                    message,
                })
            }),
            window,
            cx,
        );
    }

    // --- Merges ------------------------------------------------------------

    fn set_compare_parent(&mut self, parent: Option<String>, cx: &mut Context<Self>) {
        if self.compare_parent == parent {
            return;
        }
        self.compare_parent = parent;
        self.text = None;
        self.diff.update(cx, freekraken_diff_view::DiffView::close);
        if let Some(commit) = self.files_commit.clone() {
            self.load_files(&commit, cx);
        }
        cx.notify();
    }

    /// Elegir contra qué se compara un merge: sus padres combinados (como
    /// `jj diff`) o cada padre.
    pub(super) fn render_parent_choice(
        &self,
        change: &Change,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if change.parents.len() < 2 {
            return None;
        }
        let theme = cx.theme();
        let combined = Button::new("jj-compare-combined")
            .xsmall()
            .outline()
            .label(t("jj.compare_combined"))
            .hint(t("jj.compare_combined_hint"))
            .selected(self.compare_parent.is_none())
            .on_click(cx.listener(|this, _, _, cx| this.set_compare_parent(None, cx)));
        let parents = change.parents.iter().enumerate().map(|(ix, parent)| {
            let short = parent.get(..8).unwrap_or(parent).to_owned();
            let summary = self
                .snapshot
                .change_by_commit(parent)
                .map_or_default(|c| c.summary().to_owned());
            let choose = parent.clone();
            let number = (ix + 1).to_string();
            Button::new(("jj-compare-parent", ix))
                .xsmall()
                .outline()
                .label(t_with(
                    "jj.compare_parent",
                    &[("n", &number), ("id", &short)],
                ))
                .hint(summary)
                .selected(self.compare_parent.as_deref() == Some(parent.as_str()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_compare_parent(Some(choose.clone()), cx);
                }))
        });
        Some(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .pt_2()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(t("jj.compare_with")),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .child(combined)
                        .children(parents),
                )
                .into_any_element(),
        )
    }

    // --- Conflictos --------------------------------------------------------

    pub(super) fn load_conflicts(&mut self, change: &Change, cx: &mut Context<Self>) {
        if !change.conflict {
            self.conflicts = super::Conflicts::None;
            self.conflicts_task = None;
            return;
        }
        if matches!(&self.conflicts, Conflicts::Ready { commit, .. } if *commit == change.commit_id)
        {
            return;
        }
        self.conflicts = Conflicts::Loading;
        let backend = self.backend.clone();
        let commit = change.commit_id.clone();
        let task = cx.background_spawn({
            let commit = commit.clone();
            async move { backend.conflicted_files(&commit) }
        });
        self.conflicts_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.selected_change().map(|c| c.commit_id.as_str()) != Some(commit.as_str()) {
                    return;
                }
                this.conflicts = match result {
                    Ok(files) => Conflicts::Ready {
                        commit,
                        files: Arc::new(files),
                    },
                    Err(err) => Conflicts::Failed(err.to_string().into()),
                };
                cx.notify();
            });
        }));
    }

    /// Resuelve el conflicto de `path` quedándose con un lado.
    pub fn resolve_conflict(
        &mut self,
        path: &str,
        side: ResolveSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(change) = self.selected_change() else {
            return;
        };
        let revision = change.revset().to_owned();
        self.text = None;
        self.run(
            JjCommand::Resolve {
                revision,
                path: path.to_owned(),
                side,
            },
            window,
            cx,
        );
    }

    /// Resuelve el conflicto de `path` con un archivo del disco, que se elige
    /// en el diálogo del sistema (para binarios, sobre todo).
    pub fn choose_resolution_file(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(change) = self.selected_change() else {
            return;
        };
        let revision = change.revset().to_owned();
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("conflict.choose_file_title").into()),
        });
        let path = path.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let Some(files) = freekraken_ui::picked(chosen, cx).await else {
                return;
            };
            let Some(file) = files.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.resolve_with_file(revision, path, file, window, cx);
            });
        })
        .detach();
    }

    /// Deja el contenido de `file` como resolución de `path` en `revision`.
    pub fn resolve_with_file(
        &mut self,
        revision: String,
        path: String,
        file: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.text = None;
        self.close_conflict(cx);
        self.run_job(
            t("jj.op.resolve"),
            JobKind::Other,
            Box::new(move |backend| {
                let content = std::fs::read(&file)?;
                backend.write_resolution(&revision, &path, &content)
            }),
            window,
            cx,
        );
    }

    /// Abre `path` del change elegido en la herramienta de conflictos: los
    /// bloques con la base y cada lado, y el resultado editable.
    pub fn open_conflict(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.selected_change() else {
            return;
        };
        let revision = change.revset().to_owned();
        let files: Arc<[PathBuf]> = self
            .conflicted_files()
            .map_or_default(|files| files.iter().map(PathBuf::from).collect());
        self.text = None;
        self.conflict_revision = Some(revision.clone());
        let backend = self.backend.clone();
        let file = path.to_owned();
        let task = cx.background_spawn({
            let revision = revision.clone();
            async move { backend.conflict_text(&revision, &file) }
        });
        let file = path.to_owned();
        self.conflict_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.conflict_revision.as_deref() != Some(revision.as_str()) {
                    return;
                }
                let path = PathBuf::from(&file);
                this.conflict.update(cx, |tool, cx| match result {
                    Ok(text) => tool.open(path, &text, files, window, cx),
                    Err(err) => tool.fail(path, err.to_string(), cx),
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn close_conflict(&mut self, cx: &mut Context<Self>) {
        self.conflict_revision = None;
        self.conflict_task = None;
        self.conflict.update(cx, ConflictView::close);
    }

    /// La herramienta de conflictos, si está abierta.
    pub fn conflict_tool(&self) -> &gpui::Entity<ConflictView> {
        &self.conflict
    }

    pub(crate) fn on_conflict_event(
        &mut self,
        event: &ConflictEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(revision) = self.conflict_revision.clone() else {
            return;
        };
        let text = |path: &PathBuf| path.to_string_lossy().replace('\\', "/");
        match event {
            ConflictEvent::Closed => {
                self.conflict_revision = None;
                cx.notify();
            }
            ConflictEvent::Open(path) => self.open_conflict(&text(path), window, cx),
            ConflictEvent::TakeSide { path, side } => {
                let side = match side {
                    ConflictChoice::Ours => ResolveSide::Ours,
                    ConflictChoice::Theirs => ResolveSide::Theirs,
                };
                let path = text(path);
                self.close_conflict(cx);
                self.run(
                    JjCommand::Resolve {
                        revision,
                        path,
                        side,
                    },
                    window,
                    cx,
                );
            }
            ConflictEvent::Save { path, content } => {
                if self.running.is_some() {
                    return;
                }
                let path = text(path);
                let content = content.clone();
                self.saving_conflict = Some(path.clone());
                self.run_job(
                    t("jj.op.resolve"),
                    JobKind::Other,
                    Box::new(move |backend| {
                        backend.write_resolution(&revision, &path, content.as_bytes())
                    }),
                    window,
                    cx,
                );
            }
            // Solo tienen sentido con el índice de Git: la vista no los
            // muestra.
            ConflictEvent::MarkResolved(_)
            | ConflictEvent::External(_)
            | ConflictEvent::OpenVersion { .. } => {}
        }
    }

    /// Cabecera y herramienta de conflictos, en lugar de la lista y el
    /// detalle.
    pub(super) fn render_conflict_tool(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.conflict.read(cx).is_open() {
            return None;
        }
        let theme = cx.theme();
        let revision = self.conflict_revision.clone().unwrap_or_default();
        let short = revision.get(..12).unwrap_or(&revision).to_owned();
        let busy = self.running.is_some();
        Some(
            v_flex()
                .flex_1()
                .min_h_0()
                .child(
                    h_flex()
                        .h(px(32.))
                        .px_2()
                        .gap_2()
                        .flex_shrink_0()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.title_bar)
                        .text_sm()
                        .child(
                            Button::new("jj-conflict-back")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::ArrowLeft))
                                .label(t("jj.back_to_detail"))
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.close_conflict(cx))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(t_with("jj.conflict_tool_title", &[("id", &short)])),
                        ),
                )
                .child(div().flex_1().min_h_0().child(self.conflict.clone()))
                .into_any_element(),
        )
    }

    /// Archivos en conflicto del change elegido, si ya se cargaron.
    pub fn conflicted_files(&self) -> Option<&[String]> {
        match &self.conflicts {
            Conflicts::Ready { files, .. } => Some(files),
            _ => None,
        }
    }

    fn resolve_buttons(
        &self,
        id: usize,
        path: &str,
        mutable: bool,
        cx: &Context<Self>,
    ) -> [AnyElement; 3] {
        let busy = self.running.is_some();
        let ours = path.to_owned();
        let theirs = path.to_owned();
        let file = path.to_owned();
        [
            Button::new(("jj-resolve-ours", id))
                .xsmall()
                .outline()
                .label(t("jj.resolve_ours"))
                .hint(t("jj.resolve_ours_hint"))
                .disabled(busy || !mutable)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.resolve_conflict(&ours, ResolveSide::Ours, window, cx);
                }))
                .into_any_element(),
            Button::new(("jj-resolve-theirs", id))
                .xsmall()
                .outline()
                .label(t("jj.resolve_theirs"))
                .hint(t("jj.resolve_theirs_hint"))
                .disabled(busy || !mutable)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.resolve_conflict(&theirs, ResolveSide::Theirs, window, cx);
                }))
                .into_any_element(),
            Button::new(("jj-resolve-file", id))
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::FolderOpen))
                .hint(t("conflict.choose_file"))
                .disabled(busy || !mutable)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.choose_resolution_file(&file, window, cx);
                }))
                .into_any_element(),
        ]
    }

    pub(super) fn render_conflicts(
        &self,
        change: &Change,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !change.conflict {
            return None;
        }
        let theme = cx.theme();
        let mutable = !change.immutable && !change.root;
        let body: AnyElement = match &self.conflicts {
            Conflicts::None | Conflicts::Loading => muted(t("jj.loading"), cx).into_any_element(),
            Conflicts::Failed(err) => div()
                .text_xs()
                .text_color(theme.danger)
                .child(err.clone())
                .into_any_element(),
            Conflicts::Ready { files, .. } => v_flex()
                .gap_0p5()
                .children(files.iter().enumerate().map(|(ix, path)| {
                    let open = path.clone();
                    let revision = change.revset().to_owned();
                    h_flex()
                        .gap_1()
                        .text_sm()
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .xsmall()
                                .text_color(theme.danger),
                        )
                        .child(
                            div()
                                .id(("jj-conflict-open", ix))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .cursor_pointer()
                                .hover(|s| s.text_color(theme.primary))
                                .child(path.clone())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_conflict(&open, window, cx);
                                })),
                        )
                        .child({
                            let show = path.clone();
                            Button::new(("jj-conflict-markers", ix))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::FileText))
                                .hint(t("jj.conflict_markers"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_text(
                                        TextKind::Conflict,
                                        revision.clone(),
                                        show.clone(),
                                        cx,
                                    );
                                }))
                        })
                        .children(self.resolve_buttons(ix, path, mutable, cx))
                        .into_any_element()
                }))
                .into_any_element(),
        };
        Some(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .pt_2()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.danger)
                        .child(t("jj.conflicts")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t("jj.conflicts_hint")),
                )
                .child(body)
                .into_any_element(),
        )
    }

    // --- Texto de jj -------------------------------------------------------

    pub(super) fn open_text(
        &mut self,
        kind: TextKind,
        revision: String,
        path: String,
        cx: &mut Context<Self>,
    ) {
        self.diff.update(cx, freekraken_diff_view::DiffView::close);
        self.text = Some(TextPanel {
            kind,
            revision: revision.clone(),
            path: path.clone(),
            state: TextState::Loading,
        });
        let backend = self.backend.clone();
        let task = cx.background_spawn({
            let path = path.clone();
            async move {
                match kind {
                    TextKind::Conflict => backend.file_text(&revision, &path),
                    TextKind::Patch => backend.diff_text(&revision, &path),
                }
            }
        });
        self.text_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(text) = this
                    .text
                    .as_mut()
                    .filter(|t| t.path == path && t.kind == kind)
                else {
                    return;
                };
                text.state = match result {
                    Ok(body) => TextState::Ready(Arc::new(
                        body.lines()
                            .map(|l| SharedString::from(l.to_owned()))
                            .collect(),
                    )),
                    Err(err) => TextState::Failed(err.to_string().into()),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Texto abierto en el panel derecho: (es un conflicto, ruta).
    pub fn text_panel(&self) -> Option<(bool, &str)> {
        self.text
            .as_ref()
            .map(|t| (t.kind == TextKind::Conflict, t.path.as_str()))
    }

    pub(super) fn render_text(&self, text: &TextPanel, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mutable = self
            .selected_change()
            .is_some_and(|c| !c.immutable && !c.root && c.revset() == text.revision);
        let title = match text.kind {
            TextKind::Conflict => t_with("jj.conflict_title", &[("path", &text.path)]),
            TextKind::Patch => t_with("jj.patch_title", &[("path", &text.path)]),
        };
        let header = h_flex()
            .h(px(34.))
            .px_2()
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .child(
                Button::new("jj-text-back")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .hint(t("jj.back_to_detail"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.text = None;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .when(text.kind == TextKind::Conflict, |this| {
                this.children(self.resolve_buttons(usize::MAX, &text.path, mutable, cx))
            });
        let body: AnyElement = match &text.state {
            TextState::Loading => muted(t("jj.loading"), cx).into_any_element(),
            TextState::Failed(err) => div()
                .p_3()
                .text_xs()
                .text_color(theme.danger)
                .child(err.clone())
                .into_any_element(),
            TextState::Ready(lines) => {
                let lines = lines.clone();
                let kind = text.kind;
                let mono = theme.mono_font_family.clone();
                uniform_list("jj-text", lines.len(), move |range, _, cx| {
                    let theme = cx.theme();
                    range
                        .map(|ix| {
                            let line = &lines[ix];
                            let (color, marker) = line_style(kind, line, theme);
                            div()
                                .id(("jj-text-line", ix))
                                .h(px(18.))
                                .px_2()
                                .whitespace_nowrap()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(color)
                                .when(marker, |this| {
                                    this.font_weight(gpui::FontWeight::BOLD)
                                        .bg(color.opacity(0.1))
                                })
                                .child(line.clone())
                        })
                        .collect()
                })
                .flex_1()
                .into_any_element()
            }
        };
        v_flex().size_full().child(header).child(body)
    }

    // --- Split por bloques o líneas ---------------------------------------

    #[allow(clippy::too_many_lines, reason = "elementos de la interfaz")]
    pub(super) fn render_split_blocks(
        &self,
        path: &str,
        file_ix: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let busy = self.running.is_some();
        let diff = match self.split_diffs.get(path) {
            None | Some(SplitDiff::Loading) => {
                return div()
                    .pl_6()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("jj.loading"))
                    .into_any_element();
            }
            Some(SplitDiff::Failed(err)) => {
                return div()
                    .pl_6()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(err.clone())
                    .into_any_element();
            }
            Some(SplitDiff::WholeOnly) => {
                let whole = path.to_owned();
                let checked = self.split_paths.contains(path);
                return h_flex()
                    .pl_6()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .text_color(theme.muted_foreground)
                            .child(t("jj.split_binary")),
                    )
                    .child(
                        Button::new(("jj-split-whole", file_ix))
                            .xsmall()
                            .outline()
                            .label(t("jj.split_whole"))
                            .selected(checked)
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_split_path(&whole, !checked, cx);
                            })),
                    )
                    .into_any_element();
            }
            Some(SplitDiff::Ready(diff)) => diff.clone(),
        };
        let picked = self.split_lines.get(path);
        let lines = flat_lines(&diff);
        let mono = theme.mono_font_family.clone();
        let mut shown = 0;
        let mut out = v_flex().pl_6().gap_1();
        if diff.status == FileStatus::Renamed
            && let Some(source) = &diff.old_path
        {
            // Las líneas de un renombrado llevan el renombrado consigo; sin
            // líneas, se puede separar solo el renombrado.
            let with_lines = picked.is_some_and(|p| !p.is_empty());
            let toggle = path.to_owned();
            out = out.child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .child(
                        Checkbox::new(SharedString::from(format!("jj-split-rename-{file_ix}")))
                            .checked(picked.is_some())
                            .disabled(busy || with_lines)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_split_rename(&toggle, cx);
                            })),
                    )
                    .child(div().text_color(theme.muted_foreground).child(t_with(
                        "jj.split_rename",
                        &[("from", &source.to_string_lossy()), ("to", path)],
                    ))),
            );
        }
        for (bix, block) in blocks(&diff).into_iter().enumerate() {
            if shown >= MAX_PICK_LINES {
                out = out.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t("jj.split_too_many")),
                );
                break;
            }
            let all = picked.is_some_and(|p| block.lines.iter().all(|ix| p.contains(ix)));
            let some = picked.is_some_and(|p| block.lines.iter().any(|ix| p.contains(ix)));
            let block_path = path.to_owned();
            let block_lines = block.lines.clone();
            let number = (bix + 1).to_string();
            let header = h_flex()
                .gap_1()
                .text_xs()
                .child(
                    Checkbox::new(SharedString::from(format!(
                        "jj-split-block-{file_ix}-{bix}"
                    )))
                    .checked(all)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_split_lines(&block_path, &block_lines, cx);
                    })),
                )
                .child(
                    div()
                        .text_color(if some {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        })
                        .child(t_with("jj.split_block", &[("n", &number)])),
                );
            let rows = block.lines.iter().map(|&ix| {
                let line = lines[ix];
                let selected = picked.is_some_and(|p| p.contains(&ix));
                let (sign, color) = match line.kind {
                    DiffLineKind::Added => ('+', theme.success),
                    DiffLineKind::Removed => ('-', theme.danger),
                    DiffLineKind::Context => (' ', theme.foreground),
                };
                let toggle = path.to_owned();
                div()
                    .id(SharedString::from(format!("jj-split-line-{file_ix}-{ix}")))
                    .px_1()
                    .rounded_sm()
                    .whitespace_nowrap()
                    .overflow_x_hidden()
                    .font_family(mono.clone())
                    .text_xs()
                    .text_color(color)
                    .cursor_pointer()
                    .when(selected, |this| this.bg(theme.primary.opacity(0.18)))
                    .hover(|s| s.bg(theme.list_hover))
                    .child(format!("{sign}{}", line.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_split_lines(&toggle, &[ix], cx);
                    }))
            });
            shown += block.lines.len();
            out = out.child(header).child(v_flex().children(rows));
        }
        out.into_any_element()
    }
}

/// Color de una línea del texto de jj y si es un marcador.
fn line_style(kind: TextKind, line: &str, theme: &gpui::component::Theme) -> (gpui::Hsla, bool) {
    match kind {
        TextKind::Conflict => {
            let marker = [
                "<<<<<<<",
                ">>>>>>>",
                "%%%%%%%",
                "+++++++",
                "-------",
                "\\\\\\\\\\\\\\",
            ]
            .iter()
            .any(|m| line.starts_with(m));
            if marker {
                (theme.warning, true)
            } else {
                (theme.foreground, false)
            }
        }
        TextKind::Patch => {
            if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") {
                (theme.muted_foreground, true)
            } else if line.starts_with("@@") {
                (theme.info, false)
            } else if line.starts_with('+') {
                (theme.success, false)
            } else if line.starts_with('-') {
                (theme.danger, false)
            } else {
                (theme.foreground, false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use freekraken_git_gix::GixRepo;
    use freekraken_test_support::TestRepo;
    use pretty_assertions::assert_eq;

    fn all(diff: &FileDiff) -> BTreeSet<usize> {
        flat_lines(diff)
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind != DiffLineKind::Context)
            .map(|(ix, _)| ix)
            .collect()
    }

    fn content(files: &[(String, SplitContent)], path: &str) -> Option<SplitContent> {
        files
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, c)| c.clone())
    }

    /// Un renombrado que gix no empareja (cambia casi todo) y que jj sí
    /// marca: el lado viejo sale del origen en el padre.
    #[test]
    fn renamed_files_are_split_with_their_source() {
        let repo = TestRepo::new();
        let parent = repo.commit("viejo.txt", "uno\ndos\ntres\ncuatro\n", "Base");
        repo.git(&["mv", "viejo.txt", "nuevo.txt"]);
        repo.write("nuevo.txt", "UNO\nDOS\nTRES\ncuatro\n");
        repo.git(&["add", "-A"]);
        let commit = repo.commit_staged("Renombra y cambia");
        let reader = GixRepo::discover(repo.path()).unwrap();
        let (parent, commit): (Oid, Oid) = (
            parent.trim().parse().unwrap(),
            commit.trim().parse().unwrap(),
        );
        let diff = renamed_diff(&reader, parent, commit, "nuevo.txt", "viejo.txt").unwrap();
        assert_eq!(diff.old_path.as_deref(), Some(Path::new("viejo.txt")));
        assert!(diff.old_blob.is_some());
        let old = blob(&reader, diff.old_blob).unwrap();
        let new = blob(&reader, diff.new_blob).unwrap();
        assert_eq!(old, b"uno\ndos\ntres\ncuatro\n");

        // Solo el renombrado: el contenido del origen con el nombre nuevo.
        let files = picked_files("nuevo.txt", &diff, &BTreeSet::new(), &old, &new).unwrap();
        assert_eq!(content(&files, "viejo.txt"), Some(SplitContent::Absent));
        assert_eq!(
            content(&files, "nuevo.txt"),
            Some(SplitContent::Bytes(old.clone()))
        );
        // El renombrado con el borrado de la primera línea.
        let first: BTreeSet<usize> = flat_lines(&diff)
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind == DiffLineKind::Removed && l.text.starts_with("uno"))
            .map(|(ix, _)| ix)
            .collect();
        assert_eq!(first.len(), 1);
        let files = picked_files("nuevo.txt", &diff, &first, &old, &new).unwrap();
        assert_eq!(content(&files, "viejo.txt"), Some(SplitContent::Absent));
        assert_eq!(
            content(&files, "nuevo.txt"),
            Some(SplitContent::Bytes(b"dos\ntres\ncuatro\n".to_vec()))
        );
        // Todo: el archivo nuevo entero.
        let files = picked_files("nuevo.txt", &diff, &all(&diff), &old, &new).unwrap();
        assert_eq!(content(&files, "nuevo.txt"), Some(SplitContent::Bytes(new)));
    }

    #[test]
    fn deleted_files_can_lose_some_lines_or_disappear() {
        let repo = TestRepo::new();
        let parent = repo.commit("borrado.txt", "a\nb\nc\n", "Base");
        repo.git(&["rm", "-q", "borrado.txt"]);
        let commit = repo.commit_staged("Borra");
        let reader = GixRepo::discover(repo.path()).unwrap();
        let (parent, commit): (Oid, Oid) = (
            parent.trim().parse().unwrap(),
            commit.trim().parse().unwrap(),
        );
        let diff = reader
            .compare_file_diff(parent, commit, Path::new("borrado.txt"), FULL_CONTEXT)
            .unwrap();
        assert_eq!(diff.status, FileStatus::Deleted);
        let old = blob(&reader, diff.old_blob).unwrap();
        // Quitar solo «b»: el archivo sigue, sin esa línea.
        let b: BTreeSet<usize> = [1].into();
        let files = picked_files("borrado.txt", &diff, &b, &old, &[]).unwrap();
        assert_eq!(
            files,
            vec![(
                "borrado.txt".into(),
                SplitContent::Bytes(b"a\nc\n".to_vec())
            )]
        );
        // Todas las líneas: la primera parte borra el archivo.
        let files = picked_files("borrado.txt", &diff, &all(&diff), &old, &[]).unwrap();
        assert_eq!(files, vec![("borrado.txt".into(), SplitContent::Absent)]);
    }

    #[test]
    fn binary_renames_are_detected() {
        let repo = TestRepo::new();
        repo.write_bytes("dato.bin", b"\0\x01\x02");
        repo.git(&["add", "-A"]);
        let parent = repo.commit_staged("Base");
        repo.git(&["mv", "dato.bin", "otro.bin"]);
        repo.write_bytes("otro.bin", b"\0\x09");
        repo.git(&["add", "-A"]);
        let commit = repo.commit_staged("Renombra");
        let reader = GixRepo::discover(repo.path()).unwrap();
        let (parent, commit): (Oid, Oid) = (
            parent.trim().parse().unwrap(),
            commit.trim().parse().unwrap(),
        );
        let diff = renamed_diff(&reader, parent, commit, "otro.bin", "dato.bin").unwrap();
        assert!(diff.binary, "solo se separa entero");
    }
}
