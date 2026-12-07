//! Partes de la vista jj que van más allá del detalle básico: comparar un
//! merge con cada padre, los conflictos de jj (listar, ver con sus
//! marcadores y resolver con un lado) y el split por bloques o líneas.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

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

/// Lo que se separa en la primera parte de un split parcial.
struct Selection {
    whole: Vec<ChangedFile>,
    lines: Vec<(String, Arc<FileDiff>, BTreeSet<usize>)>,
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
        let content = partial_content(&old, &new, diff, picked)
            .ok_or_else(|| JjError::Parse(format!("no se pudo separar {path} por líneas")))?;
        files.push((path.clone(), SplitContent::Bytes(content)));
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

    /// El archivo admite elegir bloques o líneas: change con un solo padre,
    /// archivo de texto modificado o nuevo.
    pub(super) fn can_pick_lines(&self, file: &ChangedFile) -> bool {
        self.selected_change().is_some_and(|c| c.parents.len() == 1)
            && file.source.is_none()
            && matches!(file.status, FileStatus::Modified | FileStatus::Added)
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
        let task = cx.background_spawn(async move {
            reader.compare_file_diff(parent, commit, Path::new(&file), FULL_CONTEXT)
        });
        let file = path.to_owned();
        self.split_tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.files_commit.as_deref() != Some(commit_id.as_str()) {
                    return;
                }
                let state = match result {
                    Ok(diff) if diff.binary || diff.too_large => {
                        SplitDiff::Failed(t("jj.split_binary").into())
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
    ) -> [AnyElement; 2] {
        let busy = self.running.is_some();
        let ours = path.to_owned();
        let theirs = path.to_owned();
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
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_text(
                                        TextKind::Conflict,
                                        revision.clone(),
                                        open.clone(),
                                        cx,
                                    );
                                })),
                        )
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
            Some(SplitDiff::Ready(diff)) => diff.clone(),
        };
        let picked = self.split_lines.get(path);
        let lines = flat_lines(&diff);
        let mono = theme.mono_font_family.clone();
        let mut shown = 0;
        let mut out = v_flex().pl_6().gap_1();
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
