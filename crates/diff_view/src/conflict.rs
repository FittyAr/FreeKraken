//! Herramienta de conflictos (CONF-02): arriba, cada bloque en conflicto
//! con la parte actual a la izquierda y la entrante a la derecha (y los
//! demás lados al lado, en los conflictos de Jujutsu con más de dos), para
//! elegir por bloque o línea a línea; abajo, el resultado en un editor que
//! se puede retocar a mano antes de guardar y marcarlo resuelto.
//!
//! Los conflictos que no son de texto (binario, submódulo, un lado que borró
//! el archivo) muestran sus versiones y se resuelven eligiendo una entera.
//!
//! Una propuesta de resolución (de la IA, por ejemplo) se muestra dentro de
//! cada bloque, con su explicación y su confianza, y se acepta o rechaza
//! bloque a bloque o para todo el archivo.

use std::collections::HashMap;

use std::path::PathBuf;
use std::sync::Arc;

use freekraken_git::{
    ConflictDoc, ConflictHunk, ConflictInfo, ConflictKind, ConflictPick, ConflictStage, HunkChoice,
    has_conflict_markers,
};
use freekraken_i18n::{t, t_with};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, ElementId, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::search::{self, Match};
use crate::{
    CloseDiff, CloseSearch, NextConflict, NextFile, PreviousConflict, PreviousFile, SEARCH_CONTEXT,
    SaveConflict, SearchDiff, message, neighbor,
};

/// Lado de un bloque en el que está una línea.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Ours,
    Theirs,
    Base,
    /// Un lado a partir del tercero (índice desde cero entre los extra).
    Extra(usize),
}

impl Side {
    /// El lado número `ix` (0 el actual, 1 el entrante, 2 en adelante los
    /// demás).
    fn nth(ix: usize) -> Self {
        match ix {
            0 => Side::Ours,
            1 => Side::Theirs,
            n => Side::Extra(n - 2),
        }
    }
}

/// Una línea de los bloques en conflicto: bloque, lado y número de línea.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinePos {
    pub hunk: usize,
    pub side: Side,
    pub line: usize,
}

/// Coincidencias de `query` en las líneas de los bloques (actual, entrante
/// y base, en ese orden dentro de cada bloque).
pub(crate) fn find_in_conflicts(doc: &ConflictDoc, query: &str) -> Vec<Match<LinePos>> {
    let lines = doc.conflicts().enumerate().flat_map(|(hunk, h)| {
        side_lines(hunk, Side::Ours, &h.ours)
            .chain(side_lines(hunk, Side::Theirs, &h.theirs))
            .chain(
                h.extra
                    .iter()
                    .enumerate()
                    .flat_map(move |(n, lines)| side_lines(hunk, Side::Extra(n), lines)),
            )
            .chain(side_lines(
                hunk,
                Side::Base,
                h.base.as_deref().unwrap_or_default(),
            ))
    });
    search::find(lines, query)
}

fn side_lines(hunk: usize, side: Side, lines: &[String]) -> impl Iterator<Item = (LinePos, &str)> {
    lines
        .iter()
        .enumerate()
        .map(move |(line, text)| (LinePos { hunk, side, line }, text.as_str()))
}

/// Búsqueda abierta en los bloques.
struct ConflictSearch {
    input: Entity<InputState>,
    matches: Vec<Match<LinePos>>,
    current: Option<usize>,
    _subscription: Subscription,
}

/// Cómo se resalta una línea: coincide con la búsqueda, o es la actual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Match,
    Current,
}

/// Lado que se toma entero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Ours,
    Theirs,
}

/// Eventos para el workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictEvent {
    Closed,
    /// Abrir otro archivo en conflicto.
    Open(PathBuf),
    /// Resolver tomando un lado entero.
    TakeSide {
        path: PathBuf,
        side: ConflictChoice,
    },
    /// Guardar el resultado del editor.
    Save {
        path: PathBuf,
        content: String,
    },
    /// Marcar resuelto con el contenido actual del archivo.
    MarkResolved(PathBuf),
    /// Abrir la herramienta de merge externa.
    External(PathBuf),
    /// Abrir una versión de un archivo binario con el programa del sistema.
    OpenVersion {
        path: PathBuf,
        side: ConflictChoice,
    },
}

/// Confianza de una propuesta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionConfidence {
    High,
    Medium,
    Low,
}

impl SuggestionConfidence {
    fn key(self) -> &'static str {
        match self {
            Self::High => "conflict.confidence_high",
            Self::Medium => "conflict.confidence_medium",
            Self::Low => "conflict.confidence_low",
        }
    }
}

/// Propuesta para un bloque en conflicto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSuggestion {
    /// Texto que sustituye al bloque entero.
    pub text: String,
    pub explanation: String,
    pub confidence: SuggestionConfidence,
}

/// Qué se hizo con una propuesta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionState {
    Pending,
    Accepted,
    Rejected,
}

/// Lo que se muestra del archivo abierto.
enum Content {
    /// Texto: los bloques (si quedan marcas) y lo elegido en cada uno.
    Text {
        doc: Option<ConflictDoc>,
        choices: Vec<HunkChoice>,
    },
    /// Binario, submódulo o borrado: las versiones de cada lado.
    Versions(ConflictInfo),
}

/// Contexto de teclado de la herramienta.
pub(crate) const CONTEXT: &str = "ConflictView";

/// Herramienta de resolución de conflictos de un archivo.
pub struct ConflictView {
    path: Option<PathBuf>,
    files: Arc<[PathBuf]>,
    content: Content,
    /// El resultado, editable.
    output: Entity<EditorState>,
    /// Texto generado desde la selección que falta pasar al editor (hace
    /// falta la ventana para escribirlo).
    pending: Option<String>,
    /// Lo último que se generó desde la selección: si el editor tiene otra
    /// cosa, se retocó a mano.
    generated: String,
    error: Option<SharedString>,
    /// Búsqueda en los bloques (Ctrl+F); el editor de la salida tiene la
    /// suya propia.
    search: Option<ConflictSearch>,
    blocks_scroll: ScrollHandle,
    /// Bloque al que llevaron ↑ y ↓.
    block: usize,
    /// Propuestas del archivo abierto, una por bloque, y su estado.
    suggestions: Vec<(BlockSuggestion, SuggestionState)>,
    /// Propuestas que llegaron para otro archivo: se muestran al abrirlo
    /// si tiene el mismo número de bloques.
    waiting: HashMap<PathBuf, Vec<BlockSuggestion>>,
    /// Botones que solo tienen sentido con el índice de Git: la herramienta
    /// de merge externa y «Marcar resuelto».
    index_actions: bool,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<ConflictEvent> for ConflictView {}

impl Focusable for ConflictView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ConflictView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let output = cx.new(|cx| EditorState::new(window, cx).searchable(true));
        let subscription = cx.subscribe(&output, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            path: None,
            files: Arc::from([]),
            content: Content::Text {
                doc: None,
                choices: Vec::new(),
            },
            output,
            pending: None,
            generated: String::new(),
            error: None,
            search: None,
            blocks_scroll: ScrollHandle::new(),
            block: 0,
            suggestions: Vec::new(),
            waiting: HashMap::new(),
            index_actions: true,
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    /// Sin la herramienta externa ni «Marcar resuelto» (conflictos que no
    /// están en el índice de Git, como los de jj).
    #[must_use]
    pub fn without_index_actions(mut self) -> Self {
        self.index_actions = false;
        self
    }

    pub fn is_open(&self) -> bool {
        self.path.is_some()
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    /// Tipo del conflicto abierto.
    pub fn kind(&self) -> Option<ConflictKind> {
        self.path.as_ref()?;
        Some(match &self.content {
            Content::Text { .. } => ConflictKind::Text,
            Content::Versions(info) => info.kind,
        })
    }

    /// Muestra `text` (el archivo con marcas de conflicto) de `path`.
    /// `files` son todos los archivos en conflicto, para navegar.
    pub fn open(
        &mut self,
        path: PathBuf,
        text: &str,
        files: Arc<[PathBuf]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let doc = ConflictDoc::parse(text);
        let choices = doc.as_ref().map_or_default(ConflictDoc::undecided);
        let blocks = choices.len();
        self.content = Content::Text { doc, choices };
        self.error = None;
        self.suggestions = self
            .waiting
            .remove(&path)
            .filter(|list| list.len() == blocks && blocks > 0)
            .map_or_default(|list| {
                list.into_iter()
                    .map(|s| (s, SuggestionState::Pending))
                    .collect()
            });
        self.path = Some(path);
        self.block = 0;
        self.files = files;
        self.set_generated(text.to_owned(), cx);
        self.refresh_search(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    // ── Búsqueda ───────────────────────────────────────────────────────────

    /// Abre la búsqueda en los bloques (o la enfoca si ya estaba abierta).
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.content, Content::Text { doc: Some(_), .. }) {
            return;
        }
        if self.search.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t("conflict.search_placeholder"))
            });
            let subscription = cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => {
                        this.refresh_search(cx);
                        this.step_match(0, cx);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.step_match(if *shift { -1 } else { 1 }, cx);
                    }
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            );
            self.search = Some(ConflictSearch {
                input,
                matches: Vec::new(),
                current: None,
                _subscription: subscription,
            });
        }
        if let Some(search) = &self.search {
            let focus = search.input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Cierra la búsqueda y devuelve el foco a la herramienta.
    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Escribe una búsqueda, como si la tecleara el usuario.
    pub fn set_search_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_search(window, cx);
        if let Some(search) = &self.search {
            search.input.update(cx, |input, cx| {
                input.set_value(query.to_owned(), window, cx);
            });
        }
        self.refresh_search(cx);
        self.step_match(0, cx);
    }

    /// Coincidencias y la actual (con el bloque en que está), si hay
    /// búsqueda abierta.
    pub fn search_results(&self) -> Option<(usize, Option<(usize, usize)>)> {
        self.search.as_ref().map(|s| {
            let current = s
                .current
                .and_then(|ix| s.matches.get(ix).map(|m| (ix, m.line.hunk)));
            (s.matches.len(), current)
        })
    }

    /// Salta a la coincidencia siguiente (`1`), anterior (`-1`) o primera.
    pub fn step_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else {
            return;
        };
        search.current = search::step(search.current, search.matches.len(), delta);
        if let Some(m) = search.current.and_then(|ix| search.matches.get(ix)) {
            self.blocks_scroll.scroll_to_item(m.line.hunk);
        }
        cx.notify();
    }

    fn refresh_search(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self
            .search
            .as_ref()
            .map(|s| s.input.read(cx).value().to_string())
        else {
            return;
        };
        let matches = match &self.content {
            Content::Text { doc: Some(doc), .. } => find_in_conflicts(doc, &query),
            _ => Vec::new(),
        };
        if let Some(search) = &mut self.search {
            search.current = search.current.filter(|ix| *ix < matches.len());
            search.matches = matches;
        }
    }

    fn render_search(search: &ConflictSearch, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let total = search.matches.len();
        let count = match (search.current, total) {
            (_, 0) if search.input.read(cx).value().is_empty() => String::new(),
            (_, 0) => t("diff.search_none"),
            (current, _) => t_with(
                "diff.search_count",
                &[
                    ("n", &current.map_or(0, |ix| ix + 1).to_string()),
                    ("total", &total.to_string()),
                ],
            ),
        };
        h_flex()
            .key_context(SEARCH_CONTEXT)
            .on_action(cx.listener(|this, _: &CloseSearch, window, cx| {
                this.close_search(window, cx);
            }))
            .h(px(34.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .child(
                div().w(px(320.)).flex_shrink_1().child(
                    Input::new(&search.input)
                        .small()
                        .prefix(Icon::new(IconName::Search).xsmall()),
                ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(count),
            )
            .child(
                Button::new("conflict-prev-match")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronUp))
                    .hint(t("diff.previous_match"))
                    .disabled(total == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(-1, cx))),
            )
            .child(
                Button::new("conflict-next-match")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronDown))
                    .hint(t("diff.next_match"))
                    .disabled(total == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(1, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("conflict-close-search")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .hint(t("diff.close_search"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
            )
    }

    /// Muestra las versiones de un conflicto que no es de texto.
    pub fn open_versions(
        &mut self,
        path: PathBuf,
        info: ConflictInfo,
        files: Arc<[PathBuf]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.content = Content::Versions(info);
        self.error = None;
        self.suggestions.clear();
        self.path = Some(path);
        self.files = files;
        self.set_generated(String::new(), cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Muestra un error en lugar del archivo.
    pub fn fail(&mut self, path: PathBuf, error: String, cx: &mut Context<Self>) {
        self.path = Some(path);
        self.error = Some(error.into());
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.search = None;
        if self.path.take().is_some() {
            self.content = Content::Text {
                doc: None,
                choices: Vec::new(),
            };
            self.suggestions.clear();
            self.set_generated(String::new(), cx);
            cx.emit(ConflictEvent::Closed);
            cx.notify();
        }
    }

    /// Conflictos del archivo y cuántos tienen ya resolución.
    pub fn counts(&self, _: &App) -> (usize, usize) {
        if self.path.is_none() {
            return (0, 0);
        }
        match &self.content {
            Content::Text { choices, .. } => {
                (choices.iter().filter(|c| c.decided).count(), choices.len())
            }
            Content::Versions(_) => (0, 1),
        }
    }

    /// El resultado tal como está en el editor (o por escribir en él).
    pub fn output_text(&self, cx: &App) -> String {
        self.pending
            .clone()
            .unwrap_or_else(|| self.output.read(cx).value().to_string())
    }

    /// El resultado se retocó a mano después de la última elección.
    pub fn is_edited(&self, cx: &App) -> bool {
        self.pending.is_none() && self.output.read(cx).value().as_ref() != self.generated
    }

    /// El resultado para guardar, si ya no tiene marcas de conflicto.
    pub fn resolved_text(&self, cx: &App) -> Option<String> {
        if self.path.is_none() || !matches!(self.content, Content::Text { .. }) {
            return None;
        }
        let text = self.output_text(cx);
        (!has_conflict_markers(&text)).then_some(text)
    }

    /// Pone `text` como resultado, como si se hubiera escrito a mano (por
    /// ejemplo, una sugerencia).
    pub fn set_output(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.pending = None;
        self.output
            .update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    /// Resuelve todos los bloques del mismo modo (sin guardar).
    pub fn resolve_all(&mut self, pick: ConflictPick, cx: &mut Context<Self>) {
        self.update_choices(cx, |choices| {
            for choice in choices.iter_mut() {
                choice.pick(pick);
            }
        });
    }

    /// Resuelve el bloque `ix` entero.
    pub fn resolve_block(&mut self, ix: usize, pick: ConflictPick, cx: &mut Context<Self>) {
        self.update_choices(cx, |choices| {
            if let Some(choice) = choices.get_mut(ix) {
                choice.pick(pick);
            }
        });
    }

    /// Conserva o quita una línea del bloque `ix` (`theirs` para la
    /// entrante).
    pub fn toggle_line(&mut self, ix: usize, theirs: bool, line: usize, cx: &mut Context<Self>) {
        self.toggle_side_line(ix, usize::from(theirs), line, cx);
    }

    /// Conserva o quita una línea del lado `side` del bloque `ix` (0 el
    /// actual, 1 el entrante, 2 en adelante los demás).
    pub fn toggle_side_line(
        &mut self,
        ix: usize,
        side: usize,
        line: usize,
        cx: &mut Context<Self>,
    ) {
        self.update_choices(cx, |choices| {
            if let Some(choice) = choices.get_mut(ix) {
                choice.toggle_side(side, line);
            }
        });
    }

    /// Resuelve el bloque `ix` con el lado `side` entero.
    pub fn resolve_block_side(&mut self, ix: usize, side: usize, cx: &mut Context<Self>) {
        self.update_choices(cx, |choices| {
            if let Some(choice) = choices.get_mut(ix) {
                choice.pick_side(side);
            }
        });
    }

    /// Pone una propuesta por bloque para `path`. Si `path` es el archivo
    /// abierto y tiene tantos bloques como propuestas, se muestran ya; si
    /// no, se guardan para cuando se abra (o se vuelva a abrir) y se
    /// descartan entonces si los bloques no coinciden. Devuelve si se
    /// muestran.
    pub fn set_suggestions(
        &mut self,
        path: PathBuf,
        suggestions: Vec<BlockSuggestion>,
        cx: &mut Context<Self>,
    ) -> bool {
        let blocks = match &self.content {
            Content::Text { choices, .. } => choices.len(),
            Content::Versions(_) => 0,
        };
        if self.path.as_ref() != Some(&path) || blocks == 0 || suggestions.len() != blocks {
            // Otro archivo, o el abierto cambió: se comprueba al (re)abrirlo.
            self.waiting.insert(path, suggestions);
            return false;
        }
        self.suggestions = suggestions
            .into_iter()
            .map(|s| (s, SuggestionState::Pending))
            .collect();
        cx.notify();
        true
    }

    /// Las propuestas del archivo abierto y su estado.
    pub fn suggestions(&self) -> &[(BlockSuggestion, SuggestionState)] {
        &self.suggestions
    }

    /// Acepta la propuesta del bloque `ix`: el bloque pasa a tener su texto.
    pub fn accept_suggestion(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some((suggestion, state)) = self.suggestions.get_mut(ix) else {
            return;
        };
        *state = SuggestionState::Accepted;
        let text = suggestion.text.clone();
        let Content::Text { doc: Some(doc), .. } = &self.content else {
            return;
        };
        let Some(hunk) = doc.conflicts().nth(ix).cloned() else {
            return;
        };
        self.update_choices(cx, |choices| {
            if let Some(choice) = choices.get_mut(ix) {
                choice.set_custom(&hunk, &text);
            }
        });
    }

    /// Rechaza la propuesta del bloque `ix`. Si estaba aceptada, el bloque
    /// vuelve a quedar sin decidir.
    pub fn reject_suggestion(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some((_, state)) = self.suggestions.get_mut(ix) else {
            return;
        };
        let was_accepted = *state == SuggestionState::Accepted;
        *state = SuggestionState::Rejected;
        if was_accepted {
            self.update_choices(cx, |choices| {
                if let Some(choice) = choices.get_mut(ix)
                    && choice.custom.is_some()
                {
                    *choice = HunkChoice {
                        ours: vec![false; choice.ours.len()],
                        theirs: vec![false; choice.theirs.len()],
                        extra: choice.extra.iter().map(|s| vec![false; s.len()]).collect(),
                        ..HunkChoice::default()
                    };
                }
            });
        }
        cx.notify();
    }

    /// Acepta las propuestas pendientes de todos los bloques.
    pub fn accept_all_suggestions(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.suggestions.len() {
            if self.suggestions[ix].1 == SuggestionState::Pending {
                self.accept_suggestion(ix, cx);
            }
        }
    }

    /// Rechaza las propuestas que quedan pendientes.
    pub fn reject_all_suggestions(&mut self, cx: &mut Context<Self>) {
        for (_, state) in &mut self.suggestions {
            if *state == SuggestionState::Pending {
                *state = SuggestionState::Rejected;
            }
        }
        cx.notify();
    }

    fn update_choices(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut [HunkChoice])) {
        let Content::Text {
            doc: Some(doc),
            choices,
        } = &mut self.content
        else {
            return;
        };
        change(choices);
        let text = doc.render(choices);
        self.set_generated(text, cx);
        cx.notify();
    }

    fn set_generated(&mut self, text: String, cx: &mut Context<Self>) {
        self.generated.clone_from(&text);
        self.pending = Some(text);
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(path) = &self.path else { return };
        if let Some(next) = neighbor(&self.files, path, delta) {
            cx.emit(ConflictEvent::Open(next.clone()));
        }
    }

    /// Va al conflicto anterior o siguiente del archivo.
    fn step_block(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Content::Text { choices, .. } = &self.content else {
            return;
        };
        if let Some(next) = self.block.checked_add_signed(delta)
            && next < choices.len()
        {
            self.block = next;
        }
        self.blocks_scroll.scroll_to_item(self.block);
        cx.notify();
    }

    /// Guarda el resultado y marca el archivo como resuelto, si ya no le
    /// quedan marcas.
    fn save(&self, cx: &mut Context<Self>) {
        if let Some(content) = self.resolved_text(cx) {
            self.emit_with_path(cx, |path| ConflictEvent::Save { path, content });
        }
    }

    fn emit_with_path(&self, cx: &mut Context<Self>, make: impl FnOnce(PathBuf) -> ConflictEvent) {
        if let Some(path) = self.path.clone() {
            cx.emit(make(path));
        }
    }

    fn take_side(&self, side: ConflictChoice, cx: &mut Context<Self>) {
        self.emit_with_path(cx, |path| ConflictEvent::TakeSide { path, side });
    }

    #[allow(clippy::too_many_lines, reason = "render declarativo de la barra")]
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (resolved, total) = self.counts(cx);
        let is_text = matches!(self.content, Content::Text { .. });
        let ready = self.resolved_text(cx).is_some();
        let markers = is_text && !ready;
        let position = self
            .path
            .as_ref()
            .and_then(|p| self.files.iter().position(|f| f == p));
        let at_first = position.is_none_or(|ix| ix == 0);
        let at_last = position.is_none_or(|ix| ix + 1 >= self.files.len());
        let progress = match &self.content {
            Content::Versions(info) => t(kind_key(info.kind)),
            Content::Text { .. } if total == 0 => t("conflict.none_left"),
            Content::Text { .. } => t_with(
                "conflict.progress",
                &[
                    ("resolved", &resolved.to_string()),
                    ("total", &total.to_string()),
                ],
            ),
        };
        h_flex()
            .h(px(36.))
            .px_2()
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .text_sm()
            .child(
                Button::new("conflict-back")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .hint(t("diff.back"))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.danger)
                    .child("C"),
            )
            .child(
                div().min_w_0().truncate().child(
                    self.path
                        .as_ref()
                        .map_or_default(|p| p.display().to_string()),
                ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_xs()
                    .child(progress),
            )
            .child(div().flex_1())
            .when(is_text, |this| {
                this.child(
                    Button::new("conflict-ours")
                        .small()
                        .ghost()
                        .label(t("conflict.take_ours"))
                        .tooltip(t("conflict.take_ours_tip"))
                        .on_click(
                            cx.listener(|this, _, _, cx| this.take_side(ConflictChoice::Ours, cx)),
                        ),
                )
                .child(
                    Button::new("conflict-theirs")
                        .small()
                        .ghost()
                        .label(t("conflict.take_theirs"))
                        .tooltip(t("conflict.take_theirs_tip"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.take_side(ConflictChoice::Theirs, cx);
                        })),
                )
            })
            .when(self.index_actions, |this| {
                this.child(
                    Button::new("conflict-external")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::ExternalLink))
                        .hint(t("conflict.external"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.emit_with_path(cx, ConflictEvent::External);
                        })),
                )
                .child(
                    Button::new("conflict-mark")
                        .small()
                        .ghost()
                        .label(t("conflict.mark_resolved"))
                        .tooltip(t("conflict.mark_resolved_tip"))
                        .disabled(is_text && total > 0)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.emit_with_path(cx, ConflictEvent::MarkResolved);
                        })),
                )
            })
            .when(is_text, |this| {
                this.child(
                    Button::new("conflict-save")
                        .small()
                        .primary()
                        .flex_shrink_0()
                        .label(t("conflict.save"))
                        .when(markers, |b| b.tooltip(t("conflict.save_blocked")))
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                )
            })
            .child(
                Button::new("conflict-prev")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ChevronUp))
                    .hint(t("diff.previous_file"))
                    .disabled(at_first)
                    .on_click(cx.listener(|this, _, _, cx| this.step(-1, cx))),
            )
            .child(
                Button::new("conflict-next")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ChevronDown))
                    .hint(t("diff.next_file"))
                    .disabled(at_last)
                    .on_click(cx.listener(|this, _, _, cx| this.step(1, cx))),
            )
    }

    /// Un bloque: botones de bloque y las líneas de cada lado.
    #[allow(clippy::too_many_lines, reason = "render declarativo del bloque")]
    fn render_hunk(
        ix: usize,
        total: usize,
        hunk: &ConflictHunk,
        choice: &HunkChoice,
        hit: &dyn Fn(LinePos) -> Option<Hit>,
        suggestion: Option<&(BlockSuggestion, SuggestionState)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let current = choice.as_pick();
        let suggestion = suggestion.map(|(s, state)| Self::render_suggestion(ix, s, *state, cx));
        let block =
            |key: &'static str, label: String, pick: ConflictPick, cx: &mut Context<Self>| {
                Button::new(ElementId::NamedInteger(key.into(), ix as u64))
                    .xsmall()
                    .ghost()
                    .label(label)
                    .selected(current == Some(pick))
                    .on_click(cx.listener(move |this, _, _, cx| this.resolve_block(ix, pick, cx)))
            };
        let many = hunk.side_count() > 2;
        let colors = [theme.success, theme.info, theme.warning, theme.primary];
        let side = |side_ix: usize,
                    lines: &[String],
                    picks: &[bool],
                    cx: &mut Context<Self>|
         -> AnyElement {
            let title = match side_ix {
                _ if many => side_label(side_ix),
                0 => t("conflict.ours"),
                _ => t("conflict.theirs"),
            };
            let color = colors[side_ix % colors.len()];
            let id: SharedString = format!("conflict-{side_ix}-{ix}").into();
            v_flex()
                .flex_1()
                .min_w_0()
                .border_l_2()
                .border_color(color)
                .child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(title),
                )
                .when(lines.is_empty(), |this| {
                    this.child(
                        div()
                            .px_2()
                            .text_xs()
                            .italic()
                            .text_color(theme.muted_foreground)
                            .child(t("conflict.side_empty")),
                    )
                })
                .children(lines.iter().enumerate().map(|(line, text)| {
                    let checked = picks.get(line).copied().unwrap_or(false);
                    let found = hit(LinePos {
                        hunk: ix,
                        side: Side::nth(side_ix),
                        line,
                    });
                    h_flex()
                        .id(ElementId::NamedInteger(id.clone(), line as u64))
                        .px_2()
                        .gap_2()
                        .cursor_pointer()
                        .when(checked, |row| row.bg(color.opacity(0.14)))
                        .when_some(found, |row, found| {
                            row.bg(theme.warning.opacity(if found == Hit::Current {
                                0.45
                            } else {
                                0.2
                            }))
                        })
                        .hover(|row| row.bg(theme.list_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_side_line(ix, side_ix, line, cx);
                        }))
                        .child(
                            Checkbox::new(ElementId::NamedInteger(
                                format!("{id}-check").into(),
                                line as u64,
                            ))
                            .checked(checked)
                            .on_click(cx.listener(
                                move |this, _: &bool, _, cx| {
                                    this.toggle_side_line(ix, side_ix, line, cx);
                                },
                            )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(text.trim_end_matches(['\n', '\r']).to_owned()),
                        )
                        .into_any_element()
                }))
                .into_any_element()
        };
        let columns: Vec<AnyElement> = (0..hunk.side_count())
            .map(|n| {
                let picks: &[bool] = match n {
                    0 => &choice.ours,
                    1 => &choice.theirs,
                    n => choice.extra.get(n - 2).map_or(&[], Vec::as_slice),
                };
                side(n, hunk.side(n), picks, cx)
            })
            .collect();
        // Con más de dos lados, un botón por cada lado a partir del tercero.
        let picked_side = choice.picked_side();
        let extra_buttons: Vec<Button> = (2..hunk.side_count())
            .map(|n| {
                Button::new(ElementId::NamedInteger(
                    format!("conflict-pick-side-{n}").into(),
                    ix as u64,
                ))
                .xsmall()
                .ghost()
                .label(side_label(n))
                .selected(picked_side == Some(n))
                .on_click(cx.listener(move |this, _, _, cx| this.resolve_block_side(ix, n, cx)))
            })
            .collect();
        let (ours_label, theirs_label, both_label) = if many {
            (side_label(0), side_label(1), t("conflict.pick_all"))
        } else {
            (
                t("conflict.pick_ours"),
                t("conflict.pick_theirs"),
                t("conflict.pick_both"),
            )
        };
        v_flex()
            .id(("conflict-hunk", ix))
            .m_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(if choice.decided {
                theme.border
            } else {
                theme.danger
            })
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t_with(
                                "conflict.block",
                                &[("n", &(ix + 1).to_string()), ("total", &total.to_string())],
                            )),
                    )
                    .child(block(
                        "conflict.pick_ours",
                        ours_label,
                        ConflictPick::Ours,
                        cx,
                    ))
                    .child(block(
                        "conflict.pick_theirs",
                        theirs_label,
                        ConflictPick::Theirs,
                        cx,
                    ))
                    .children(extra_buttons)
                    .child(block(
                        "conflict.pick_both",
                        both_label,
                        ConflictPick::Both,
                        cx,
                    ))
                    .child(block(
                        "conflict.pick_neither",
                        t("conflict.pick_neither"),
                        ConflictPick::Neither,
                        cx,
                    )),
            )
            .children(suggestion)
            .child(h_flex().items_start().py_1().gap_1().children(columns))
            .when_some(
                hunk.base.as_ref().filter(|b| !b.is_empty()),
                |this, base| {
                    this.child(
                        v_flex()
                            .px_2()
                            .py_1()
                            .border_t_1()
                            .border_color(theme.border)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t("conflict.base"))
                            .children(base.iter().enumerate().map(|(line, text)| {
                                let found = hit(LinePos {
                                    hunk: ix,
                                    side: Side::Base,
                                    line,
                                });
                                div()
                                    .when_some(found, |row, found| {
                                        row.bg(theme.warning.opacity(if found == Hit::Current {
                                            0.45
                                        } else {
                                            0.2
                                        }))
                                    })
                                    .font_family(theme.mono_font_family.clone())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(text.trim_end_matches(['\n', '\r']).to_owned())
                            })),
                    )
                },
            )
            .into_any_element()
    }

    /// Propuesta rechazada: solo una línea, para poder recuperarla.
    fn render_rejected_suggestion(
        ix: usize,
        status: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (border, muted) = (cx.theme().border, cx.theme().muted_foreground);
        h_flex()
            .px_2()
            .py_1()
            .gap_2()
            .border_b_1()
            .border_color(border)
            .text_xs()
            .text_color(muted)
            .child(Icon::new(IconName::Sparkles).xsmall())
            .child(div().flex_1().children(status))
            .child(
                Button::new(("conflict-suggestion-restore", ix))
                    .xsmall()
                    .ghost()
                    .label(t("conflict.suggestion_accept"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.accept_suggestion(ix, cx);
                    })),
            )
            .into_any_element()
    }

    /// La propuesta de un bloque: confianza, explicación, el texto y los
    /// botones de aceptar y rechazar.
    fn render_suggestion(
        ix: usize,
        suggestion: &BlockSuggestion,
        state: SuggestionState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let confidence_color = match suggestion.confidence {
            SuggestionConfidence::High => theme.success,
            SuggestionConfidence::Medium => theme.warning,
            SuggestionConfidence::Low => theme.danger,
        };
        let status = match state {
            SuggestionState::Pending => None,
            SuggestionState::Accepted => Some(t("conflict.suggestion_accepted")),
            SuggestionState::Rejected => Some(t("conflict.suggestion_rejected")),
        };
        if state == SuggestionState::Rejected {
            return Self::render_rejected_suggestion(ix, status, cx);
        }
        let preview = if suggestion.text.is_empty() {
            vec![t("conflict.suggestion_empty")]
        } else {
            suggestion
                .text
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        v_flex()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_l_2()
            .border_color(theme.primary)
            .bg(theme.primary.opacity(0.06))
            .text_xs()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Sparkles)
                            .xsmall()
                            .text_color(theme.primary),
                    )
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t("conflict.suggestion")),
                    )
                    .child(
                        div()
                            .px_1()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(confidence_color)
                            .text_color(confidence_color)
                            .child(t(suggestion.confidence.key())),
                    )
                    .child(div().flex_1())
                    .children(status.map(|s| div().text_color(theme.muted_foreground).child(s)))
                    .when(state == SuggestionState::Pending, |this| {
                        this.child(
                            Button::new(("conflict-suggestion-accept", ix))
                                .xsmall()
                                .primary()
                                .label(t("conflict.suggestion_accept"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.accept_suggestion(ix, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new(("conflict-suggestion-reject", ix))
                            .xsmall()
                            .ghost()
                            .label(t("conflict.suggestion_reject"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reject_suggestion(ix, cx);
                            })),
                    ),
            )
            .when(!suggestion.explanation.is_empty(), |this| {
                this.child(
                    div()
                        .whitespace_normal()
                        .child(suggestion.explanation.clone()),
                )
            })
            .child(
                v_flex()
                    .px_2()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .children(
                        preview
                            .into_iter()
                            .map(|line| div().whitespace_nowrap().overflow_hidden().child(line)),
                    ),
            )
            .into_any_element()
    }

    /// Barra con todas las propuestas pendientes del archivo.
    fn render_suggestions_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self
            .suggestions
            .iter()
            .filter(|(_, state)| *state == SuggestionState::Pending)
            .count();
        if pending == 0 {
            return None;
        }
        let theme = cx.theme().clone();
        Some(
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.primary.opacity(0.06))
                .text_xs()
                .child(
                    Icon::new(IconName::Sparkles)
                        .xsmall()
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .flex_1()
                        .whitespace_normal()
                        .child(freekraken_i18n::t_count(
                            "conflict.suggestions_pending",
                            pending,
                            &[],
                        )),
                )
                .child(
                    Button::new("conflict-suggestions-accept")
                        .xsmall()
                        .primary()
                        .label(t("conflict.suggestions_accept_all"))
                        .on_click(cx.listener(|this, _, _, cx| this.accept_all_suggestions(cx))),
                )
                .child(
                    Button::new("conflict-suggestions-reject")
                        .xsmall()
                        .ghost()
                        .label(t("conflict.suggestions_reject_all"))
                        .on_click(cx.listener(|this, _, _, cx| this.reject_all_suggestions(cx))),
                )
                .into_any_element(),
        )
    }

    fn render_text(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let edited = self.is_edited(cx);
        let blocks: Vec<AnyElement> = match &self.content {
            Content::Text {
                doc: Some(doc),
                choices,
            } => {
                let total = choices.len();
                let hits: Vec<(LinePos, Hit)> = self.search.as_ref().map_or_default(|search| {
                    search
                        .matches
                        .iter()
                        .enumerate()
                        .map(|(ix, m)| {
                            let hit = if search.current == Some(ix) {
                                Hit::Current
                            } else {
                                Hit::Match
                            };
                            (m.line, hit)
                        })
                        .collect()
                });
                let hit = move |pos: LinePos| {
                    let mut found = None;
                    for (line, hit) in &hits {
                        if *line == pos {
                            if *hit == Hit::Current {
                                return Some(Hit::Current);
                            }
                            found = Some(Hit::Match);
                        }
                    }
                    found
                };
                doc.conflicts()
                    .zip(choices)
                    .enumerate()
                    .map(|(ix, (hunk, choice))| {
                        let suggestion = self.suggestions.get(ix);
                        Self::render_hunk(ix, total, hunk, choice, &hit, suggestion, cx)
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        let has_blocks = !blocks.is_empty();
        let suggestions_bar = self.render_suggestions_bar(cx);
        let output = v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_y_1()
                    .border_color(theme.border)
                    .bg(theme.title_bar)
                    .text_xs()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t("conflict.output")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_color(theme.muted_foreground)
                            .child(t("conflict.output_hint")),
                    )
                    .when(edited, |this| {
                        this.child(div().text_color(theme.warning).child(t("conflict.edited")))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&self.output).h_full().bordered(false)),
            );
        v_flex()
            .size_full()
            .when(has_blocks, |this| {
                this.child(
                    v_flex()
                        .id("conflict-blocks")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.blocks_scroll)
                        .children(suggestions_bar)
                        .children(blocks),
                )
            })
            .child(output)
            .into_any_element()
    }

    fn render_versions(info: &ConflictInfo, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let card = |side: ConflictChoice, stage: Option<&ConflictStage>, cx: &mut Context<Self>| {
            let (title, color, id) = match side {
                ConflictChoice::Ours => (t("conflict.ours"), theme.success, "ours"),
                ConflictChoice::Theirs => (t("conflict.theirs"), theme.info, "theirs"),
            };
            let detail = match (info.kind, stage) {
                (_, None) => t("conflict.deleted_side"),
                (ConflictKind::Submodule, Some(stage)) => {
                    let summary = stage
                        .summary
                        .clone()
                        .unwrap_or_else(|| t("conflict.submodule_missing"));
                    format!("{} · {summary}", stage.oid.short(10))
                }
                (_, Some(stage)) => stage.size.map_or_else(
                    || stage.oid.short(10),
                    |size| t_with("conflict.size", &[("size", &format_size(size))]),
                ),
            };
            let keep_key = match (info.kind, stage) {
                (_, None) => "conflict.keep_deleted",
                (ConflictKind::Submodule, _) => "conflict.keep_commit",
                _ => "conflict.keep_version",
            };
            v_flex()
                .flex_1()
                .min_w_0()
                .p_3()
                .gap_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(color)
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                .child(
                    div()
                        .text_sm()
                        .when(info.kind == ConflictKind::Submodule, |d| {
                            d.font_family(theme.mono_font_family.clone())
                        })
                        .child(detail),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .when(
                            info.kind == ConflictKind::Binary && stage.is_some(),
                            |this| {
                                this.child(
                                    Button::new(("conflict-open", side as usize))
                                        .small()
                                        .label(t("conflict.open_version"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.emit_with_path(cx, |path| {
                                                ConflictEvent::OpenVersion { path, side }
                                            });
                                        })),
                                )
                            },
                        )
                        .child(
                            Button::new(SharedString::from(format!("conflict-keep-{id}")))
                                .small()
                                .primary()
                                .label(t(keep_key))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.take_side(side, cx);
                                })),
                        ),
                )
                .into_any_element()
        };
        let ours = card(ConflictChoice::Ours, info.ours.as_ref(), cx);
        let theirs = card(ConflictChoice::Theirs, info.theirs.as_ref(), cx);
        let base = info.base.as_ref().map(|base| match info.kind {
            ConflictKind::Submodule => {
                t_with("conflict.base_commit", &[("sha", &base.oid.short(10))])
            }
            _ => t_with(
                "conflict.base_size",
                &[("size", &base.size.map_or_default(format_size))],
            ),
        });
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(div().text_sm().child(t(match info.kind {
                ConflictKind::Submodule => "conflict.submodule_body",
                ConflictKind::Deleted => "conflict.deleted_body",
                _ => "conflict.binary_body",
            })))
            .child(h_flex().items_start().gap_3().child(ours).child(theirs))
            .children(base.map(|base| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(base)
            }))
            .into_any_element()
    }
}

/// Clave del nombre de cada tipo de conflicto.
/// Nombre del lado número `ix` (desde cero) de un conflicto de más de dos.
fn side_label(ix: usize) -> String {
    t_with("conflict.side", &[("n", &(ix + 1).to_string())])
}

fn kind_key(kind: ConflictKind) -> &'static str {
    match kind {
        ConflictKind::Text => "conflict.kind_text",
        ConflictKind::Binary => "conflict.kind_binary",
        ConflictKind::Submodule => "conflict.kind_submodule",
        ConflictKind::Deleted => "conflict.kind_deleted",
    }
}

/// Tamaño legible en bytes, KB o MB.
#[allow(clippy::cast_precision_loss, reason = "solo para mostrar")]
fn format_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

impl Render for ConflictView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(text) = self.pending.take() {
            self.output
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
        let body = match (&self.error, &self.content) {
            (Some(err), _) => message(err.clone(), cx),
            (None, Content::Versions(info)) => Self::render_versions(&info.clone(), cx),
            (None, Content::Text { .. }) => self.render_text(cx),
        };
        let hint = match &self.content {
            Content::Text { doc: Some(_), .. } => Some(t("conflict.hint")),
            Content::Text { doc: None, .. } => Some(t("conflict.hint_no_markers")),
            Content::Versions(_) => None,
        };
        v_flex()
            .id("conflict-view")
            .key_context(
                if self.focus_handle.is_focused(window) {
                    format!("{} {CONTEXT} {}", crate::CONTEXT, crate::CONFLICT_CONTEXT)
                } else {
                    format!("{} {CONTEXT}", crate::CONTEXT)
                }
                .as_str(),
            )
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &PreviousConflict, _, cx| this.step_block(-1, cx)))
            .on_action(cx.listener(|this, _: &NextConflict, _, cx| this.step_block(1, cx)))
            .on_action(cx.listener(|this, _: &SaveConflict, _, cx| this.save(cx)))
            .on_action(cx.listener(|this, _: &crate::OpenExternalDiff, _, cx| {
                if this.index_actions {
                    this.emit_with_path(cx, ConflictEvent::External);
                }
            }))
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &CloseDiff, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &PreviousFile, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &NextFile, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &SearchDiff, window, cx| {
                this.open_search(window, cx);
            }))
            .child(self.render_toolbar(cx))
            .children(self.search.as_ref().map(|s| Self::render_search(s, cx)))
            .children(hint.map(|hint| {
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(hint)
            }))
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_lines_in_every_side_of_every_block() {
        let text = "inicio\n<<<<<<< HEAD\nnombre = uno\n||||||| base\nnombre = cero\n=======\nNombre = dos\notra\n>>>>>>> tema\nmedio nombre\n<<<<<<< HEAD\nnada\n=======\nnombre final\n>>>>>>> tema\n";
        let doc = ConflictDoc::parse(text).unwrap();
        let found: Vec<LinePos> = find_in_conflicts(&doc, "NOMBRE")
            .into_iter()
            .map(|m| m.line)
            .collect();
        let pos = |hunk, side, line| LinePos { hunk, side, line };
        // Las líneas comunes («medio nombre») no cuentan: no son conflicto.
        assert_eq!(
            found,
            [
                pos(0, Side::Ours, 0),
                pos(0, Side::Theirs, 0),
                pos(0, Side::Base, 0),
                pos(1, Side::Theirs, 0),
            ]
        );
        assert!(find_in_conflicts(&doc, "").is_empty());
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!(format_size(12), "12 B");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_size(3 * 1_048_576), "3.0 MB");
    }
}
