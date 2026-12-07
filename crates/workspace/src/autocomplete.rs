//! Autocompletado de `@`, `#` y `:` sobre una caja de texto de gpui-kit.
//!
//! Envuelve una caja de una línea ([`InputState`]) o de varias
//! ([`TextareaState`]) y muestra debajo una lista de sugerencias mientras se
//! escribe tras un disparador. Las flechas eligen, Enter o Tab aceptan y
//! Escape cierra; esas teclas se interceptan antes que los atajos de la caja
//! solo mientras la lista está abierta y la caja tiene el foco.
//!
//! Lo que se sugiere lo decide quien la crea, con una función que devuelve
//! las personas y referencias del repo en cada momento.

use std::rc::Rc;

use freekraken_complete::{Candidate, CandidateKind, LIMIT, Sources, Trigger, suggest, trigger_at};
use freekraken_ui::IconName;
use gpui::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui::component::{ActiveTheme as _, Icon, Sizable, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement,
    KeystrokeEvent, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, anchored, deferred, div, px,
};

/// Lo que se puede sugerir, calculado al abrir la lista.
pub(crate) type SourcesFn = Rc<dyn Fn(&App) -> Sources>;

/// Caja de texto que se completa.
#[derive(Clone)]
pub(crate) enum Target {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
}

impl Target {
    fn text_and_cursor(&self, cx: &App) -> (String, usize) {
        match self {
            Target::Line(state) => {
                let state = state.read(cx);
                (state.value().to_string(), state.cursor())
            }
            Target::Area(state) => {
                let state = state.read(cx);
                (state.value().to_string(), state.cursor())
            }
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Target::Line(state) => state.read(cx).focus_handle(cx),
            Target::Area(state) => state.read(cx).focus_handle(cx),
        }
    }

    /// Reemplaza `range` por `text` y deja el cursor detrás.
    fn replace(
        &self,
        range: std::ops::Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let text = text.to_owned();
        match self {
            Target::Line(state) => state.update(cx, |state, cx| {
                state.set_selected_range(range, cx);
                state.replace(text, window, cx);
            }),
            Target::Area(state) => state.update(cx, |state, cx| {
                state.set_selected_range(range, cx);
                state.replace(text, window, cx);
            }),
        }
    }
}

/// Caja de texto con autocompletado.
pub(crate) struct Autocomplete {
    target: Target,
    sources: SourcesFn,
    trigger: Option<Trigger>,
    candidates: Vec<Candidate>,
    selected: usize,
    /// Disparador que se cerró con Escape: no se vuelve a abrir hasta
    /// escribir otro.
    dismissed: Option<usize>,
    small: bool,
    _subscriptions: Vec<Subscription>,
}

impl Autocomplete {
    pub(crate) fn new(
        target: Target,
        sources: SourcesFn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let on_input = |this: &mut Self, event: &InputEvent, cx: &mut Context<Self>| match event {
            InputEvent::Change => this.refresh(cx),
            InputEvent::Blur => this.close(cx),
            _ => {}
        };
        let changes = match &target {
            Target::Line(state) => cx.subscribe_in(state, window, move |this, _, event, _, cx| {
                on_input(this, event, cx);
            }),
            Target::Area(state) => cx.subscribe_in(state, window, move |this, _, event, _, cx| {
                on_input(this, event, cx);
            }),
        };
        let weak = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event: &KeystrokeEvent, window, cx| {
            if let Some(this) = weak.upgrade() {
                this.update(cx, |this, cx| this.on_keystroke(event, window, cx));
            }
        });
        Self {
            target,
            sources,
            trigger: None,
            candidates: Vec::new(),
            selected: 0,
            dismissed: None,
            small: false,
            _subscriptions: vec![changes, keys],
        }
    }

    /// Caja pequeña (como `Input::small`).
    pub(crate) fn small(mut self) -> Self {
        self.small = true;
        self
    }

    pub(crate) fn is_open(&self) -> bool {
        !self.candidates.is_empty()
    }

    /// Sugerencias que se muestran.
    #[cfg_attr(not(test), allow(dead_code, reason = "lo usan los tests"))]
    pub(crate) fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    /// Vuelve a calcular el disparador y las sugerencias.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = self.target.text_and_cursor(cx);
        let trigger = trigger_at(&text, cursor);
        if trigger.as_ref().map(|t| t.start) != self.dismissed {
            self.dismissed = None;
        }
        let candidates = match &trigger {
            Some(t) if self.dismissed.is_none() => suggest(t, &(self.sources)(cx), LIMIT),
            _ => Vec::new(),
        };
        if candidates != self.candidates || trigger != self.trigger {
            self.selected = 0;
        }
        self.trigger = trigger;
        self.candidates = candidates;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.is_open() {
            self.candidates.clear();
            cx.notify();
        }
    }

    fn on_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_open() || !self.target.focus_handle(cx).is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.shift {
            return;
        }
        let count = self.candidates.len();
        match keystroke.key.as_str() {
            "down" => self.selected = (self.selected + 1) % count,
            "up" => self.selected = (self.selected + count - 1) % count,
            "enter" | "tab" => self.accept(self.selected, window, cx),
            "escape" => {
                self.dismissed = self.trigger.as_ref().map(|t| t.start);
                self.close(cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Escribe la sugerencia `ix` en lugar de lo que se estaba completando.
    fn accept(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(trigger), Some(candidate)) = (self.trigger.take(), self.candidates.get(ix))
        else {
            return;
        };
        let (text, _) = self.target.text_and_cursor(cx);
        // Si ya hay un espacio detrás, no se añade otro.
        let insert = if text[trigger.end..].starts_with(char::is_whitespace) {
            candidate.insert.trim_end().to_owned()
        } else {
            candidate.insert.clone()
        };
        self.candidates.clear();
        self.target
            .replace(trigger.start..trigger.end, &insert, window, cx);
        self.target.focus_handle(cx).focus(window, cx);
        cx.notify();
    }
}

impl Render for Autocomplete {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let input = match &self.target {
            Target::Line(state) => Input::new(state)
                .when(self.small, Sizable::small)
                .into_any_element(),
            Target::Area(state) => Textarea::new(state).into_any_element(),
        };
        let list = (!self.candidates.is_empty()).then(|| {
            let rows = self.candidates.iter().enumerate().map(|(ix, c)| {
                let icon = match c.kind {
                    CandidateKind::Person => Some(IconName::User),
                    CandidateKind::Issue => Some(IconName::CircleAlert),
                    CandidateKind::Pull => Some(IconName::GitMerge),
                    CandidateKind::Emoji => None,
                };
                h_flex()
                    .id(("completion", ix))
                    .px_2()
                    .py_0p5()
                    .gap_2()
                    .rounded_sm()
                    .text_sm()
                    .cursor_pointer()
                    .when(ix == self.selected, |s| {
                        s.bg(theme.accent).text_color(theme.accent_foreground)
                    })
                    .hover(|s| s.bg(theme.list_hover))
                    .when_some(icon, |s, icon| s.child(Icon::new(icon).xsmall()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(SharedString::from(c.label.clone())),
                    )
                    .when_some(c.detail.clone(), |s, detail| {
                        s.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(detail),
                        )
                    })
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                        // Que la caja no pierda el foco antes del clic.
                        window.prevent_default();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.accept(ix, window, cx);
                    }))
            });
            deferred(
                anchored().snap_to_window_with_margin(px(8.)).child(
                    v_flex()
                        .id("completions")
                        .occlude()
                        .mt_1()
                        .p_1()
                        .w(px(320.))
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .border_1()
                        .border_color(theme.border)
                        .rounded_md()
                        .shadow_md()
                        .children(rows),
                ),
            )
            .with_priority(1)
        });
        v_flex().w_full().child(input).children(list)
    }
}

/// Personas y referencias de un repo para el autocompletado: colaboradores,
/// autores y revisores conocidos, y los PRs e issues cargados.
pub(crate) fn hosting_sources(hosting: &crate::hosting::RepoHosting) -> Sources {
    let mut sources = Sources::default();
    for user in &hosting.people {
        sources.add_person(&user.login, user.name.as_deref());
    }
    if let Some(prs) = hosting.prs.ready() {
        for pr in prs {
            sources.add_reference(pr.number, &pr.title, true);
            sources.add_person(&pr.author, None);
            for reviewer in &pr.reviewers {
                sources.add_person(reviewer, None);
            }
        }
    }
    if let Some(issues) = hosting.issues.ready() {
        for issue in issues {
            sources.add_reference(issue.number, &issue.title, false);
            sources.add_person(&issue.author, None);
        }
    }
    sources
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};

    use super::*;

    struct Host {
        complete: Entity<Autocomplete>,
        state: Entity<TextareaState>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.complete.clone())
        }
    }

    fn sources() -> SourcesFn {
        Rc::new(|_| {
            let mut s = Sources::default();
            s.add_person("ana", Some("Ana"));
            s.add_person("bruno", None);
            s.add_reference(12, "Arreglar el login", false);
            s
        })
    }

    fn open(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| {
            freekraken_ui::init(cx);
            crate::init(cx);
        });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let state = cx.new(|cx| TextareaState::new(window, cx));
            let target = Target::Area(state.clone());
            let complete = cx.new(|cx| Autocomplete::new(target, sources(), window, cx));
            Host { complete, state }
        });
        host.update_in(cx, |host, window, cx| {
            host.state.update(cx, |s, cx| s.focus(window, cx));
        });
        cx.run_until_parked();
        (host, cx)
    }

    fn value(host: &Entity<Host>, cx: &mut VisualTestContext) -> String {
        host.read_with(cx, |h, cx| h.state.read(cx).value().to_string())
    }

    #[gpui::test]
    fn typing_a_trigger_suggests_and_enter_accepts(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        cx.simulate_input("Hola @");
        let complete = host.read_with(cx, |h, _| h.complete.clone());
        complete.read_with(cx, |c, _| {
            assert!(c.is_open());
            assert_eq!(c.candidates().len(), 2);
        });
        cx.simulate_input("br");
        complete.read_with(cx, |c, _| assert_eq!(c.candidates()[0].label, "@bruno"));
        cx.simulate_keystrokes("enter");
        assert_eq!(value(&host, cx), "Hola @bruno ");
        complete.read_with(cx, |c, _| assert!(!c.is_open()));
    }

    #[gpui::test]
    fn arrows_choose_and_escape_closes_until_the_next_trigger(cx: &mut TestAppContext) {
        let (host, cx) = open(cx);
        let complete = host.read_with(cx, |h, _| h.complete.clone());
        cx.simulate_input("@");
        cx.simulate_keystrokes("down down tab");
        // Dos opciones: bajar dos veces vuelve a la primera.
        assert_eq!(value(&host, cx), "@ana ");

        cx.simulate_input("#");
        complete.read_with(cx, |c, _| assert!(c.is_open()));
        cx.simulate_keystrokes("escape");
        complete.read_with(cx, |c, _| assert!(!c.is_open()));
        cx.simulate_input("1");
        complete.read_with(cx, |c, _| assert!(!c.is_open()));
        // Sin la lista, Enter vuelve a ser un salto de línea.
        cx.simulate_keystrokes("enter");
        assert_eq!(value(&host, cx), "@ana #1\n");

        cx.simulate_input("listo :tada");
        cx.simulate_keystrokes("enter");
        assert_eq!(value(&host, cx), "@ana #1\nlisto 🎉 ");
    }
}
