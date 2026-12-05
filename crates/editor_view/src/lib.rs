//! Editor de archivos integrado: abrir un archivo del repo, editarlo,
//! guardarlo (en su codificación) y, si se quiere, stagearlo. Los archivos
//! Markdown tienen vista previa.

extern crate gpui_kit as gpui;

mod encoding;

pub use encoding::{Decoded, decode, encode, language_for};

use std::path::{Path, PathBuf};

use freekraken_i18n::{t, t_with};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Editor, EditorState, InputEvent};
use gpui::component::text::TextView;
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, actions, div, px,
};

/// Contexto de teclado del editor.
pub const CONTEXT: &str = "FileEditor";

actions!(editor_view, [SaveFile, SaveAndStage, CloseEditor]);

/// Tecla modificadora principal: ⌘ en macOS y Ctrl en el resto.
macro_rules! primary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

/// Registra los atajos del editor.
pub fn init(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new(primary!("s"), SaveFile, ctx),
        KeyBinding::new(primary!("shift-s"), SaveAndStage, ctx),
    ]);
}

/// Lo que el editor avisa al workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorEvent {
    Closed,
    /// Guardado (ruta absoluta).
    Saved(PathBuf),
    /// Guardado y hay que stagearlo (ruta absoluta).
    SaveAndStage(PathBuf),
}

/// Archivo abierto en el editor.
struct OpenFile {
    path: PathBuf,
    state: Entity<EditorState>,
    /// Texto en disco (para saber si hay cambios).
    saved: String,
    encoding: &'static encoding_rs::Encoding,
    bom: bool,
    lossy: bool,
    markdown: bool,
    _changes: Subscription,
}

/// Editor de un archivo.
pub struct FileEditor {
    file: Option<OpenFile>,
    preview: bool,
    error: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<EditorEvent> for FileEditor {}

impl Focusable for FileEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.file {
            Some(file) => file.state.focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl FileEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            file: None,
            preview: false,
            error: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.file.is_some()
    }

    pub fn path(&self) -> Option<&Path> {
        self.file.as_ref().map(|f| f.path.as_path())
    }

    /// Texto actual del editor.
    pub fn text(&self, cx: &App) -> Option<String> {
        self.file
            .as_ref()
            .map(|f| f.state.read(cx).value().to_string())
    }

    /// Hay cambios sin guardar.
    pub fn is_dirty(&self, cx: &App) -> bool {
        self.file
            .as_ref()
            .is_some_and(|f| f.state.read(cx).value().as_ref() != f.saved)
    }

    /// Abre `path`. Los binarios y los archivos de más de 4 MB no se abren.
    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        const MAX: u64 = 4 * 1024 * 1024;
        let bytes = match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > MAX => {
                self.error = Some(t("editor.too_big"));
                cx.notify();
                return;
            }
            Ok(_) => std::fs::read(&path),
            Err(err) => Err(err),
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(err) => {
                self.error = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        if bytes.iter().take(8000).any(|&b| b == 0)
            && encoding_rs::Encoding::for_bom(&bytes).is_none()
        {
            self.error = Some(t("editor.binary"));
            cx.notify();
            return;
        }
        let decoded = decode(&bytes);
        let language = language_for(&path);
        let state = cx.new(|cx| EditorState::new(window, cx).language(language.clone()));
        let text = decoded.text.clone();
        state.update(cx, |state, cx| state.set_value(text, window, cx));
        let changes = cx.subscribe(&state, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        state.read(cx).focus_handle(cx).focus(window, cx);
        self.error = None;
        self.preview = false;
        self.file = Some(OpenFile {
            path,
            state,
            saved: decoded.text,
            encoding: decoded.encoding,
            bom: decoded.bom,
            lossy: decoded.lossy,
            markdown: language == "markdown",
            _changes: changes,
        });
        cx.notify();
    }

    /// Escribe el archivo en su codificación original.
    pub fn save(&mut self, cx: &mut Context<Self>) -> Result<PathBuf, String> {
        let Some(file) = &mut self.file else {
            return Err(t("editor.nothing_open"));
        };
        let text = file.state.read(cx).value().to_string();
        let bytes = encode(&text, file.encoding, file.bom);
        std::fs::write(&file.path, bytes).map_err(|err| err.to_string())?;
        file.saved = text;
        cx.notify();
        Ok(file.path.clone())
    }

    fn save_and_emit(&mut self, stage: bool, cx: &mut Context<Self>) {
        match self.save(cx) {
            Ok(path) => cx.emit(if stage {
                EditorEvent::SaveAndStage(path)
            } else {
                EditorEvent::Saved(path)
            }),
            Err(err) => {
                self.error = Some(err);
                cx.notify();
            }
        }
    }

    /// Cierra el archivo (descartando lo no guardado).
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.file = None;
        self.error = None;
        cx.emit(EditorEvent::Closed);
        cx.notify();
    }

    fn on_save(&mut self, _: &SaveFile, _: &mut Window, cx: &mut Context<Self>) {
        self.save_and_emit(false, cx);
    }

    fn on_save_and_stage(&mut self, _: &SaveAndStage, _: &mut Window, cx: &mut Context<Self>) {
        self.save_and_emit(true, cx);
    }

    fn on_close(&mut self, _: &CloseEditor, _: &mut Window, cx: &mut Context<Self>) {
        self.close(cx);
    }
}

impl Render for FileEditor {
    #[allow(
        clippy::too_many_lines,
        reason = "barra de herramientas y cuerpo en un solo árbol"
    )]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let dirty = self.is_dirty(cx);
        let Some(file) = &self.file else {
            return v_flex()
                .id("file-editor")
                .size_full()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(
                    self.error
                        .clone()
                        .unwrap_or_else(|| t("editor.nothing_open")),
                );
        };
        let name = file.path.display().to_string();
        let encoding = if file.bom {
            format!("{} BOM", file.encoding.name())
        } else {
            file.encoding.name().to_owned()
        };
        let markdown = file.markdown;
        let preview = self.preview && markdown;
        let toolbar = h_flex()
            .h(px(34.))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(IconName::Pencil).xsmall())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .child(if dirty { format!("● {name}") } else { name }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(encoding),
            )
            .when(markdown, |this| {
                this.child(
                    Button::new("editor-preview")
                        .xsmall()
                        .ghost()
                        .icon(Icon::new(IconName::Eye))
                        .label(t("editor.preview"))
                        .selected(preview)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.preview = !this.preview;
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("editor-save")
                    .xsmall()
                    .ghost()
                    .label(t("editor.save"))
                    .disabled(!dirty)
                    .on_click(cx.listener(|this, _, _, cx| this.save_and_emit(false, cx))),
            )
            .child(
                Button::new("editor-save-stage")
                    .xsmall()
                    .primary()
                    .label(t("editor.save_stage"))
                    .on_click(cx.listener(|this, _, _, cx| this.save_and_emit(true, cx))),
            )
            .child(
                Button::new("editor-close")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::X))
                    .hint(t("editor.close"))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            );
        let notice = self.error.clone().or_else(|| {
            file.lossy
                .then(|| t_with("editor.lossy", &[("encoding", file.encoding.name())]))
        });
        let body = if preview {
            let text = file.state.read(cx).value();
            div()
                .id("editor-markdown")
                .flex_1()
                .min_h_0()
                .p_4()
                .overflow_y_scroll()
                .child(TextView::markdown("editor-markdown-text", text))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .child(Editor::new(&file.state).h_full().bordered(false))
                .into_any_element()
        };
        v_flex()
            .id("file-editor")
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_save_and_stage))
            .on_action(cx.listener(Self::on_close))
            .size_full()
            .bg(theme.background)
            .child(toolbar)
            .when_some(notice, |this, notice| {
                this.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .bg(theme.warning.opacity(0.15))
                        .child(notice),
                )
            })
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn files_are_edited_and_saved_in_their_encoding(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nota.txt");
        std::fs::write(&path, b"ma\xf1ana temprano, la canci\xf3n").unwrap();
        cx.update(|cx| {
            freekraken_ui::init(cx);
            init(cx);
        });
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(cx));
        editor.update_in(cx, |editor, window, cx| {
            editor.open(path.clone(), window, cx);
        });
        assert!(editor.read_with(cx, |e, cx| e.text(cx).unwrap().contains("mañana")));
        assert!(!editor.read_with(cx, super::FileEditor::is_dirty));

        editor.update_in(cx, |editor, window, cx| {
            let state = editor.file.as_ref().unwrap().state.clone();
            state.update(cx, |s, cx| s.set_value("mañana, ya", window, cx));
        });
        assert!(editor.read_with(cx, super::FileEditor::is_dirty));
        let saved = editor.update(cx, super::FileEditor::save).unwrap();
        assert_eq!(saved, path);
        assert_eq!(std::fs::read(&path).unwrap(), b"ma\xf1ana, ya");
        assert!(!editor.read_with(cx, super::FileEditor::is_dirty));
    }

    #[gpui::test]
    fn binary_files_are_refused(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, [0u8, 1, 2, 0, 5]).unwrap();
        cx.update(freekraken_ui::init);
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(cx));
        editor.update_in(cx, |editor, window, cx| editor.open(path, window, cx));
        assert!(!editor.read_with(cx, |e, _| e.is_open()));
    }
}
