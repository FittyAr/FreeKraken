//! Editor de archivos integrado: abrir un archivo del repo, editarlo,
//! guardarlo (en su codificación) y, si se quiere, stagearlo. Los archivos
//! Markdown tienen vista previa. Cerrar el archivo o abrir otro con cambios
//! sin guardar pide antes guardarlos o descartarlos. Crear y borrar archivos
//! lo hace el workspace (el editor solo lo pide con sus eventos).

extern crate gpui_kit as gpui;

mod encoding;

pub use encoding::{
    Decoded, EncodingChoice, Unmappable, choices, decode, decode_as, encode, language_for,
    try_encode,
};

use std::path::{Path, PathBuf};

use freekraken_i18n::{t, t_with};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Editor, EditorState, InputEvent};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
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
    /// Se pidió crear un archivo nuevo (junto al abierto, si lo hay).
    NewFileRequested(Option<PathBuf>),
    /// Se pidió borrar el archivo abierto (ruta absoluta).
    DeleteRequested(PathBuf),
}

/// Lo que espera a que el usuario decida qué hacer con los cambios sin
/// guardar.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Close,
    Open(PathBuf),
}

/// Qué hacer con los cambios sin guardar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedChoice {
    /// Guardarlos y seguir.
    Save,
    /// Descartarlos y seguir.
    Discard,
    /// No seguir.
    Cancel,
}

/// Archivo abierto en el editor.
struct OpenFile {
    path: PathBuf,
    state: Entity<EditorState>,
    /// Texto en disco (para saber si hay cambios).
    saved: String,
    /// Codificación con la que se guarda.
    encoding: &'static encoding_rs::Encoding,
    bom: bool,
    /// Codificación del archivo en disco (cambiarla también es un cambio).
    saved_encoding: EncodingChoice,
    lossy: bool,
    markdown: bool,
    _changes: Subscription,
}

impl OpenFile {
    fn choice(&self) -> EncodingChoice {
        EncodingChoice {
            encoding: self.encoding,
            bom: self.bom,
        }
    }
}

/// Editor de un archivo.
pub struct FileEditor {
    file: Option<OpenFile>,
    preview: bool,
    error: Option<String>,
    /// Cierre o apertura que espera a que se decida sobre los cambios.
    pending: Option<Pending>,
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
            pending: None,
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

    /// Hay cambios sin guardar (en el texto o en la codificación).
    pub fn is_dirty(&self, cx: &App) -> bool {
        self.file.as_ref().is_some_and(|f| {
            f.state.read(cx).value().as_ref() != f.saved || f.choice() != f.saved_encoding
        })
    }

    /// Codificación con la que se guardará el archivo abierto.
    pub fn encoding(&self) -> Option<EncodingChoice> {
        self.file.as_ref().map(OpenFile::choice)
    }

    /// Lee `path` con el límite de tamaño del editor.
    fn read(path: &Path) -> Result<Vec<u8>, String> {
        const MAX: u64 = 4 * 1024 * 1024;
        match std::fs::metadata(path) {
            Ok(meta) if meta.len() > MAX => Err(t("editor.too_big")),
            Ok(_) => std::fs::read(path).map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Abre `path`. Los binarios y los archivos de más de 4 MB no se abren.
    /// Con cambios sin guardar en otro archivo, antes pregunta qué hacer con
    /// ellos (ver [`FileEditor::resolve_unsaved`]); el mismo archivo solo
    /// recupera el foco.
    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.path() == Some(path.as_path()) {
            if let Some(file) = &self.file {
                file.state.read(cx).focus_handle(cx).focus(window, cx);
            }
            return;
        }
        if self.is_dirty(cx) {
            self.pending = Some(Pending::Open(path));
            cx.notify();
            return;
        }
        self.open_now(path, window, cx);
    }

    fn open_now(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.pending = None;
        let bytes = match Self::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.error = Some(err);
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
        self.load(path, decoded, window, cx);
    }

    /// Vuelve a leer el archivo con la codificación que elige el usuario
    /// (cuando la detectada no era la buena). No se hace con cambios sin
    /// guardar, que se perderían.
    pub fn reopen_with(
        &mut self,
        encoding: &'static encoding_rs::Encoding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.path().map(Path::to_path_buf) else {
            return;
        };
        if self.is_dirty(cx) {
            self.error = Some(t("editor.reopen_dirty"));
            cx.notify();
            return;
        }
        match Self::read(&path) {
            Ok(bytes) => self.load(path, decode_as(&bytes, encoding), window, cx),
            Err(err) => {
                self.error = Some(err);
                cx.notify();
            }
        }
    }

    /// Guarda el archivo en otra codificación. Si el texto tiene caracteres
    /// que no caben en ella, no se guarda y se avisa.
    pub fn save_with(
        &mut self,
        choice: EncodingChoice,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, String> {
        let Some(file) = &mut self.file else {
            return Err(t("editor.nothing_open"));
        };
        let previous = file.choice();
        file.encoding = choice.encoding;
        file.bom = choice.bom;
        let result = self.save(cx);
        if result.is_err()
            && let Some(file) = &mut self.file
        {
            file.encoding = previous.encoding;
            file.bom = previous.bom;
        }
        result
    }

    fn load(
        &mut self,
        path: PathBuf,
        decoded: Decoded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            saved_encoding: EncodingChoice {
                encoding: decoded.encoding,
                bom: decoded.bom,
            },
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
        let bytes = try_encode(&text, file.encoding, file.bom).map_err(|err| {
            t_with(
                "editor.unmappable",
                &[
                    ("char", &err.first.to_string()),
                    ("encoding", file.encoding.name()),
                ],
            )
        })?;
        std::fs::write(&file.path, bytes).map_err(|err| err.to_string())?;
        file.saved = text;
        file.saved_encoding = file.choice();
        self.error = None;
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

    /// Cierra el archivo. Con cambios sin guardar, antes pregunta qué hacer
    /// con ellos (ver [`FileEditor::resolve_unsaved`]).
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.is_dirty(cx) {
            self.pending = Some(Pending::Close);
            cx.notify();
            return;
        }
        self.discard(cx);
    }

    /// Cierra el archivo sin guardar (ya se decidió, o se borró).
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        self.file = None;
        self.error = None;
        self.pending = None;
        cx.emit(EditorEvent::Closed);
        cx.notify();
    }

    /// Si espera a que se decida sobre los cambios sin guardar.
    pub fn is_asking(&self) -> bool {
        self.pending.is_some()
    }

    /// Decide qué hacer con los cambios sin guardar y sigue con el cierre o
    /// la apertura que esperaba. Si guardar falla, no sigue.
    pub fn resolve_unsaved(
        &mut self,
        choice: UnsavedChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        match choice {
            UnsavedChoice::Cancel => {
                cx.notify();
                return;
            }
            UnsavedChoice::Save => match self.save(cx) {
                Ok(path) => cx.emit(EditorEvent::Saved(path)),
                Err(err) => {
                    self.error = Some(err);
                    cx.notify();
                    return;
                }
            },
            UnsavedChoice::Discard => {}
        }
        match pending {
            Pending::Close => self.discard(cx),
            Pending::Open(path) => self.open_now(path, window, cx),
        }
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

    /// Barra que pregunta qué hacer con los cambios sin guardar.
    fn unsaved_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let pending = self.pending.as_ref()?;
        let theme = cx.theme();
        let message = match pending {
            Pending::Close => t("editor.unsaved_close"),
            Pending::Open(path) => t_with(
                "editor.unsaved_open",
                &[(
                    "file",
                    &path
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                )],
            ),
        };
        let choose = |choice: UnsavedChoice| {
            cx.listener(move |this: &mut Self, _, window, cx| {
                this.resolve_unsaved(choice, window, cx);
            })
        };
        Some(
            h_flex()
                .id("editor-unsaved")
                .px_2()
                .py_1()
                .gap_2()
                .bg(theme.warning.opacity(0.2))
                .child(div().flex_1().text_sm().whitespace_normal().child(message))
                .child(
                    Button::new("editor-unsaved-save")
                        .xsmall()
                        .primary()
                        .label(t("editor.unsaved_save"))
                        .on_click(choose(UnsavedChoice::Save)),
                )
                .child(
                    Button::new("editor-unsaved-discard")
                        .xsmall()
                        .danger()
                        .label(t("editor.unsaved_discard"))
                        .on_click(choose(UnsavedChoice::Discard)),
                )
                .child(
                    Button::new("editor-unsaved-cancel")
                        .xsmall()
                        .ghost()
                        .label(t("editor.unsaved_cancel"))
                        .on_click(choose(UnsavedChoice::Cancel)),
                ),
        )
    }
}

impl FileEditor {
    /// Botón con la codificación actual y su menú: reabrir el archivo con
    /// otra (si la detectada no era la buena) o guardarlo con otra.
    fn encoding_menu(
        current: EncodingChoice,
        dirty: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity();
        Button::new("editor-encoding")
            .xsmall()
            .ghost()
            .label(current.label())
            .accessibility_label(t_with("editor.encoding", &[("encoding", &current.label())]))
            .tooltip(t("editor.encoding_hint"))
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu
                    .scrollable(true)
                    .max_h(px(420.))
                    .item(PopupMenuItem::label(t("editor.reopen_with")));
                let mut seen = Vec::new();
                for choice in choices() {
                    // Reabrir no distingue el BOM: se detecta en el archivo.
                    if seen.contains(&choice.encoding) {
                        continue;
                    }
                    seen.push(choice.encoding);
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(choice.encoding.name())
                            .checked(choice.encoding == current.encoding)
                            .disabled(dirty)
                            .on_click(move |_, window, cx| {
                                view.update(cx, |this, cx| {
                                    this.reopen_with(choice.encoding, window, cx);
                                });
                            }),
                    );
                }
                menu = menu
                    .separator()
                    .item(PopupMenuItem::label(t("editor.save_with")));
                for choice in choices() {
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(choice.label())
                            .checked(choice == current)
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| match this.save_with(choice, cx) {
                                    Ok(path) => cx.emit(EditorEvent::Saved(path)),
                                    Err(err) => {
                                        this.error = Some(err);
                                        cx.notify();
                                    }
                                });
                            }),
                    );
                }
                menu
            })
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
        let encoding = file.choice();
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
            .child(Self::encoding_menu(encoding, dirty, cx))
            .child(
                Button::new("editor-new-file")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::FilePlus))
                    .hint(t("editor.new_file"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let dir = this.path().and_then(Path::parent).map(Path::to_path_buf);
                        cx.emit(EditorEvent::NewFileRequested(dir));
                    })),
            )
            .child(
                Button::new("editor-delete-file")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::Trash))
                    .hint(t("editor.delete_file"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(path) = this.path().map(Path::to_path_buf) {
                            cx.emit(EditorEvent::DeleteRequested(path));
                        }
                    })),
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
        let unsaved = self.unsaved_bar(cx);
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
            .children(unsaved)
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
    fn unsaved_changes_are_not_lost_by_closing_or_opening_another_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        cx.update(|cx| {
            freekraken_ui::init(cx);
            init(cx);
        });
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(cx));
        let edit = |editor: &Entity<FileEditor>, cx: &mut gpui::VisualTestContext| {
            editor.update_in(cx, |editor, window, cx| {
                let state = editor.file.as_ref().unwrap().state.clone();
                state.update(cx, |s, cx| s.set_value("cambiado", window, cx));
            });
        };
        editor.update_in(cx, |e, window, cx| e.open(a.clone(), window, cx));
        edit(&editor, cx);

        // Abrir otro: pregunta; cancelar deja todo como estaba.
        editor.update_in(cx, |e, window, cx| e.open(b.clone(), window, cx));
        assert!(editor.read_with(cx, |e, _| e.is_asking()));
        assert_eq!(
            editor.read_with(cx, |e, _| e.path().map(Path::to_path_buf)),
            Some(a.clone())
        );
        editor.update_in(cx, |e, window, cx| {
            e.resolve_unsaved(UnsavedChoice::Cancel, window, cx);
        });
        assert!(!editor.read_with(cx, |e, _| e.is_asking()));
        assert!(editor.read_with(cx, super::FileEditor::is_dirty));

        // Guardar y seguir: se escribe y se abre el otro.
        editor.update_in(cx, |e, window, cx| e.open(b.clone(), window, cx));
        editor.update_in(cx, |e, window, cx| {
            e.resolve_unsaved(UnsavedChoice::Save, window, cx);
        });
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "cambiado");
        assert_eq!(
            editor.read_with(cx, |e, _| e.path().map(Path::to_path_buf)),
            Some(b.clone())
        );

        // Cerrar con cambios: pregunta; descartar no toca el disco.
        edit(&editor, cx);
        editor.update(cx, super::FileEditor::close);
        assert!(editor.read_with(cx, |e, _| e.is_open() && e.is_asking()));
        editor.update_in(cx, |e, window, cx| {
            e.resolve_unsaved(UnsavedChoice::Discard, window, cx);
        });
        assert!(!editor.read_with(cx, |e, _| e.is_open()));
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "b");
    }

    #[gpui::test]
    fn the_encoding_is_chosen_by_hand(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("menu.txt");
        // UTF-8 válido que en realidad se escribió en Windows-1252.
        std::fs::write(&path, b"ni\xc3\xb1o").unwrap();
        cx.update(|cx| {
            freekraken_ui::init(cx);
            init(cx);
        });
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(cx));
        editor.update_in(cx, |editor, window, cx| {
            editor.open(path.clone(), window, cx);
        });
        assert_eq!(
            editor.read_with(cx, super::FileEditor::text).unwrap(),
            "niño"
        );

        editor.update_in(cx, |editor, window, cx| {
            editor.reopen_with(encoding_rs::WINDOWS_1252, window, cx);
        });
        assert_eq!(
            editor.read_with(cx, super::FileEditor::text).unwrap(),
            "niÃ±o"
        );
        assert_eq!(
            editor.read_with(cx, |e, _| e.encoding()).unwrap().encoding,
            encoding_rs::WINDOWS_1252
        );
        assert!(!editor.read_with(cx, super::FileEditor::is_dirty));

        // Guardar en UTF-16 con BOM reescribe el archivo en esa codificación.
        let utf16 = EncodingChoice {
            encoding: encoding_rs::UTF_16LE,
            bom: true,
        };
        editor.update(cx, |e, cx| e.save_with(utf16, cx)).unwrap();
        let mut expected = vec![0xFF, 0xFE];
        for unit in "niÃ±o".encode_utf16() {
            expected.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(std::fs::read(&path).unwrap(), expected);

        // Un carácter que no cabe en la codificación impide guardar.
        editor.update_in(cx, |editor, window, cx| {
            let state = editor.file.as_ref().unwrap().state.clone();
            state.update(cx, |s, cx| s.set_value("✓", window, cx));
        });
        let latin = EncodingChoice {
            encoding: encoding_rs::WINDOWS_1252,
            bom: false,
        };
        assert!(editor.update(cx, |e, cx| e.save_with(latin, cx)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), expected);
        assert_eq!(editor.read_with(cx, |e, _| e.encoding()), Some(utf16));

        // Con cambios sin guardar no se reabre (se perderían).
        editor.update_in(cx, |editor, window, cx| {
            editor.reopen_with(encoding_rs::UTF_8, window, cx);
        });
        assert_eq!(editor.read_with(cx, super::FileEditor::text).unwrap(), "✓");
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
