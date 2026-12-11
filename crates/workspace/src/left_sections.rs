//! Secciones del panel izquierdo que se pueden ocultar, maximizar y
//! redimensionar (LEFT-06).
//!
//! Cada sección empieza con su cabecera; [`PanelRows`] recuerda dónde
//! empieza cada una para envolver sus filas en un bloque con alto propio.
//! Las secciones ocultas y los altos se guardan en `app_state`.

use std::collections::{BTreeMap, BTreeSet};

use freekraken_db::Database;
use freekraken_i18n::t;
use freekraken_ui::IconName;
use gpui::component::menu::PopupMenu;
use gpui::component::{ActiveTheme as _, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use serde::{Deserialize, Serialize};

use crate::Workspace;

const LAYOUT_KEY: &str = "left.sections";
/// Alto mínimo de una sección con alto fijo.
const MIN_HEIGHT: f32 = 48.0;
/// Alto estimado de una fila, para empezar a redimensionar una sección
/// que aún no tiene alto propio.
const ROW_ESTIMATE: f32 = 24.0;

/// Todas las secciones que puede mostrar el panel, con su clave de texto.
pub(crate) const SECTIONS: [(&str, &str); 11] = [
    ("local", "left.local"),
    ("remote", "left.remote"),
    ("pulls", "left.pulls"),
    ("issues", "left.issues"),
    ("tracker", "left.tracker"),
    ("worktrees", "left.worktrees"),
    ("agents", "left.agents"),
    ("gitflow", "left.gitflow"),
    ("tags", "left.tags"),
    ("stashes", "left.stashes"),
    ("submodules", "left.submodules"),
];

/// Secciones ocultas y altos fijos, guardados entre sesiones.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SectionLayout {
    pub hidden: BTreeSet<String>,
    pub heights: BTreeMap<String, f32>,
}

impl SectionLayout {
    pub(crate) fn load(db: &Database) -> Self {
        freekraken_db::app_state::get(db, LAYOUT_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn save(&self, db: &Database) {
        if let Err(err) = freekraken_db::app_state::put(db, LAYOUT_KEY, self) {
            tracing::warn!(%err, "no se pudo guardar el diseño del panel izquierdo");
        }
    }

    /// Fija el alto de una sección, con un mínimo.
    pub(crate) fn set_height(&mut self, id: &str, height: f32) {
        self.heights
            .insert(id.to_owned(), height.max(MIN_HEIGHT).round());
    }
}

/// Filas del panel agrupadas por sección.
#[derive(Default)]
pub(crate) struct PanelRows {
    sections: Vec<(&'static str, Vec<AnyElement>)>,
}

impl PanelRows {
    /// Empieza una sección con su cabecera.
    pub(crate) fn header(&mut self, id: &'static str, header: AnyElement) {
        self.sections.push((id, vec![header]));
    }

    /// Añade una fila a la sección en curso.
    pub(crate) fn push(&mut self, row: AnyElement) {
        if let Some((_, rows)) = self.sections.last_mut() {
            rows.push(row);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }
}

/// Lo que se arrastra al cambiar el alto de una sección.
#[derive(Clone)]
pub(crate) struct ResizeSection(pub &'static str);

impl Render for ResizeSection {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

impl Workspace {
    /// La sección se pinta (no está oculta, ni hay otra maximizada).
    pub(crate) fn section_visible(&self, id: &str) -> bool {
        match &self.maximized_section {
            Some(max) => max == id,
            None => !self.left_sections.hidden.contains(id),
        }
    }

    pub(crate) fn set_section_hidden(&mut self, id: &str, hidden: bool, cx: &mut Context<Self>) {
        if hidden {
            self.left_sections.hidden.insert(id.to_owned());
            if self.maximized_section.as_deref() == Some(id) {
                self.maximized_section = None;
            }
        } else {
            self.left_sections.hidden.remove(id);
        }
        self.left_sections.save(&self.services.db);
        cx.notify();
    }

    /// Maximiza la sección (ocupa todo el panel) o la restaura.
    pub(crate) fn toggle_maximize_section(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.maximized_section.as_deref() == Some(id) {
            self.maximized_section = None;
        } else {
            self.maximized_section = Some(id.to_owned());
            // Una sección maximizada se ve desplegada.
            self.collapsed.remove(&format!("section:{id}"));
        }
        cx.notify();
    }

    /// Fin de un cambio de alto: se guarda.
    fn finish_section_resize(&mut self, cx: &mut Context<Self>) {
        if self.section_resize.take().is_some() {
            self.left_sections.save(&self.services.db);
            cx.notify();
        }
    }

    /// Quita el alto fijo de la sección: vuelve a ocupar lo que necesite.
    pub(crate) fn reset_section_height(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.left_sections.heights.remove(id).is_some() {
            self.left_sections.save(&self.services.db);
            cx.notify();
        }
    }

    /// Restaura todas las secciones: visibles, sin maximizar y sin alto fijo.
    pub(crate) fn reset_sections(&mut self, cx: &mut Context<Self>) {
        self.left_sections = SectionLayout::default();
        self.maximized_section = None;
        self.left_sections.save(&self.services.db);
        cx.notify();
    }

    /// Entradas del menú contextual de una cabecera de sección.
    pub(crate) fn section_menu(
        menu: PopupMenu,
        id: &'static str,
        view: &Entity<Self>,
        cx: &gpui::App,
    ) -> PopupMenu {
        let this = view.read(cx);
        let maximized = this.maximized_section.as_deref() == Some(id);
        let has_height = this.left_sections.heights.contains_key(id);
        let hidden = this.left_sections.hidden.clone();
        let mut menu = menu
            .item({
                let view = view.clone();
                gpui::component::menu::PopupMenuItem::new(t(if maximized {
                    "left.section_restore"
                } else {
                    "left.section_maximize"
                }))
                .icon(if maximized {
                    IconName::Minimize2
                } else {
                    IconName::Maximize2
                })
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.toggle_maximize_section(id, cx));
                })
            })
            .item({
                let view = view.clone();
                gpui::component::menu::PopupMenuItem::new(t("left.section_auto_height"))
                    .disabled(!has_height)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| this.reset_section_height(id, cx));
                    })
            })
            .item({
                let view = view.clone();
                gpui::component::menu::PopupMenuItem::new(t("left.section_hide")).on_click(
                    move |_, _, cx| {
                        view.update(cx, |this, cx| this.set_section_hidden(id, true, cx));
                    },
                )
            })
            .separator()
            .label(t("left.sections"));
        for (section, key) in SECTIONS {
            let view = view.clone();
            let shown = !hidden.contains(section);
            menu = menu.item(
                gpui::component::menu::PopupMenuItem::new(t(key))
                    .checked(shown)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            this.set_section_hidden(section, shown, cx);
                        });
                    }),
            );
        }
        let view = view.clone();
        menu.separator().item(
            gpui::component::menu::PopupMenuItem::new(t("left.sections_reset"))
                .on_click(move |_, _, cx| view.update(cx, Workspace::reset_sections)),
        )
    }

    /// Envuelve cada sección en un bloque: con alto fijo y su propio
    /// desplazamiento si se redimensionó, o a todo el panel si está
    /// maximizada. Debajo de cada sección desplegada va el asa para
    /// cambiar su alto.
    pub(crate) fn render_sections(&self, rows: PanelRows, cx: &mut Context<Self>) -> AnyElement {
        let maximized = self.maximized_section.clone();
        let border = cx.theme().border;
        let mut rows = rows;
        rows.sections.retain(|(id, _)| self.section_visible(id));
        if rows.is_empty() && !self.left_sections.hidden.is_empty() {
            return Self::render_all_hidden(cx);
        }
        let blocks = rows.sections.into_iter().map(|(id, mut rows)| {
            let header = rows.remove(0);
            let expanded = !self.collapsed.contains(&format!("section:{id}"));
            let is_max = maximized.as_deref() == Some(id);
            let height = self.left_sections.heights.get(id).copied();
            let count = rows.len();
            let body = v_flex()
                .id(SharedString::from(format!("left-section-body-{id}")))
                .children(rows)
                .when(is_max, |this| this.flex_1().min_h_0().overflow_y_scroll())
                .when_some(height.filter(|_| !is_max && expanded), |this, h| {
                    this.h(px(h)).flex_shrink_0().overflow_y_scroll()
                });
            let handle = (expanded && !is_max && count > 0).then(|| {
                div()
                    .id(SharedString::from(format!("left-section-resize-{id}")))
                    .debug_selector(move || format!("left-section-resize-{id}"))
                    .h(px(5.))
                    .flex_shrink_0()
                    .cursor_row_resize()
                    .hover(move |s| s.bg(border))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, _| {
                            #[allow(clippy::cast_precision_loss, reason = "pocas filas")]
                            let start = height.unwrap_or(count as f32 * ROW_ESTIMATE);
                            this.section_resize = Some((id, event.position.y, start));
                        }),
                    )
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        if event.click_count() >= 2 {
                            this.reset_section_height(id, cx);
                        }
                    }))
                    .on_drag(ResizeSection(id), |dragged, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| dragged.clone())
                    })
            });
            v_flex()
                .when(is_max, |this| this.flex_1().min_h_0())
                .child(header)
                .child(body)
                .children(handle)
        });
        v_flex()
            .id("left-panel-rows")
            .flex_1()
            .min_h_0()
            .when(
                maximized.is_none(),
                gpui::StatefulInteractiveElement::overflow_y_scroll,
            )
            .pb_2()
            .children(blocks)
            .on_drag_move::<ResizeSection>(cx.listener(
                |this, event: &gpui::DragMoveEvent<ResizeSection>, _, cx| {
                    let Some((id, origin, start)) = this.section_resize else {
                        return;
                    };
                    if event.drag(cx).0 != id {
                        return;
                    }
                    let delta: f32 = (event.event.position.y - origin).into();
                    this.left_sections.set_height(id, start + delta);
                    cx.notify();
                },
            ))
            .on_drop(cx.listener(|this, _: &ResizeSection, _, cx| {
                this.finish_section_resize(cx);
            }))
            // El ratón puede soltarse fuera del panel (sobre el grafo).
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_section_resize(cx)),
            )
            .into_any_element()
    }

    /// Aviso cuando el usuario ocultó todas las secciones que había.
    fn render_all_hidden(cx: &mut Context<Self>) -> AnyElement {
        use gpui::component::Sizable as _;
        use gpui::component::button::{Button, ButtonVariants as _};
        v_flex()
            .flex_1()
            .gap_2()
            .px_3()
            .pt_4()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(t("left.all_hidden"))
            .child(
                Button::new("left-sections-reset")
                    .ghost()
                    .small()
                    .label(t("left.sections_reset"))
                    .on_click(cx.listener(|this, _, _, cx| this.reset_sections(cx))),
            )
            .into_any_element()
    }

    /// Botón de la cabecera para restaurar la sección maximizada.
    pub(crate) fn restore_button(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use freekraken_ui::ButtonHint as _;
        use gpui::component::Sizable as _;
        use gpui::component::button::{Button, ButtonVariants as _};
        (self.maximized_section.as_deref() == Some(id)).then(|| {
            Button::new(SharedString::from(format!("left-section-restore-{id}")))
                .ghost()
                .xsmall()
                .icon(gpui::component::Icon::new(IconName::Minimize2))
                .hint(t("left.section_restore"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_maximize_section(id, cx);
                }))
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heights_have_a_minimum_and_round() {
        let mut layout = SectionLayout::default();
        layout.set_height("tags", 10.0);
        layout.set_height("local", 123.6);
        assert_eq!(layout.heights["tags"], MIN_HEIGHT);
        assert_eq!(layout.heights["local"], 124.0);
        let json = serde_json::to_string(&layout).expect("serializa");
        let back: SectionLayout = serde_json::from_str(&json).expect("deserializa");
        assert_eq!(back, layout);
    }
}
