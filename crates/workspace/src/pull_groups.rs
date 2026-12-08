//! Grupos de la sección de PRs del panel izquierdo («todos», «míos», «para
//! revisar») y filtros guardados (PR-01). Los filtros se guardan como
//! vistas del Launchpad: sirven en los dos sitios.

use std::rc::Rc;

use freekraken_hosting::PullFilter;
use freekraken_i18n::{t, t_with};
use freekraken_ui::ButtonHint as _;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{Selectable as _, Sizable as _, h_flex};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, Window, div,
};

use crate::Workspace;

/// Qué PRs muestra la sección.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PullGroup {
    #[default]
    All,
    /// Los abiertos por la cuenta del repo.
    Mine,
    /// Los que piden revisión a la cuenta del repo.
    Review,
}

impl PullGroup {
    const ALL: [Self; 3] = [Self::All, Self::Mine, Self::Review];

    fn label_key(self) -> &'static str {
        match self {
            Self::All => "pulls.group_all",
            Self::Mine => "pulls.group_mine",
            Self::Review => "pulls.group_review",
        }
    }

    /// Suma el grupo al filtro escrito; lo escrito manda si ya pide autor o
    /// revisor.
    pub(crate) fn narrow(self, mut filter: PullFilter, me: Option<&str>) -> PullFilter {
        let Some(me) = me.map(str::to_lowercase) else {
            return filter;
        };
        match self {
            Self::All => {}
            Self::Mine => {
                filter.author.get_or_insert(me);
            }
            Self::Review => {
                filter.reviewer.get_or_insert(me);
            }
        }
        filter
    }
}

/// Vista del Launchpad que sirve como filtro de PRs.
const SAVED_SHOW: &str = "pulls";

impl Workspace {
    /// Fila con los grupos y el menú de filtros guardados.
    pub(crate) fn pull_groups_row(&self, filter: &str, cx: &mut Context<Self>) -> AnyElement {
        let current = self.hosting.pull_group;
        let db = self.services.db.clone();
        let filter = filter.trim().to_owned();
        let view = cx.entity();
        h_flex()
            .id("pull-groups")
            .px_3()
            .gap_1()
            .children(PullGroup::ALL.into_iter().map(|group| {
                Button::new(group.label_key())
                    .xsmall()
                    .ghost()
                    .label(t(group.label_key()))
                    .selected(group == current)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hosting.pull_group = group;
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .child(
                Button::new("pull-saved-filters")
                    .xsmall()
                    .ghost()
                    .icon(freekraken_ui::IconName::Funnel)
                    .hint(t("pulls.saved_filters"))
                    .dropdown_menu(move |mut menu, _, _| {
                        let views = freekraken_db::accounts::launchpad_views(&db)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|v| matches!(v.show.as_str(), "all" | SAVED_SHOW))
                            .filter(|v| !v.filter.trim().is_empty());
                        let mut any = false;
                        for saved in views {
                            any = true;
                            let (view, text) = (view.clone(), saved.filter.clone());
                            menu = menu.item(
                                PopupMenuItem::new(format!("{} · {}", saved.name, saved.filter))
                                    .checked(saved.filter.trim() == filter)
                                    .on_click(move |_, window, cx| {
                                        let text = text.clone();
                                        view.update(cx, |this, cx| {
                                            this.set_left_filter(text, window, cx);
                                        });
                                    }),
                            );
                        }
                        if !any {
                            menu =
                                menu.item(PopupMenuItem::new(t("pulls.saved_none")).disabled(true));
                        }
                        let view = view.clone();
                        menu.separator().item(
                            PopupMenuItem::new(t("pulls.save_filter"))
                                .disabled(filter.is_empty())
                                .on_click(move |_, window, cx| {
                                    view.update(cx, |this, cx| this.save_pull_filter(window, cx));
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Escribe `text` en el filtro del panel izquierdo.
    fn set_left_filter(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    /// Pide un nombre y guarda el filtro escrito.
    fn save_pull_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.filter.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.prompt_text(
            t("pulls.save_filter"),
            t("launchpad.view_name"),
            String::new(),
            Rc::new(move |this, name, _, cx| {
                let name = name.trim();
                if name.is_empty() {
                    return;
                }
                match freekraken_db::accounts::save_launchpad_view(
                    &this.services.db,
                    name,
                    SAVED_SHOW,
                    &text,
                ) {
                    Ok(()) => tracing::info!(
                        target: freekraken_telemetry::ACTIVITY_TARGET,
                        "{}",
                        t_with("launchpad.view_saved", &[("name", name)])
                    ),
                    Err(err) => tracing::warn!(%err, "no se pudo guardar el filtro"),
                }
                cx.notify();
            }),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use freekraken_hosting::PullFilter;

    use super::PullGroup;

    #[test]
    fn groups_narrow_the_typed_filter_without_overriding_it() {
        let mine = PullGroup::Mine.narrow(PullFilter::parse("fix", None), Some("Ana"));
        assert_eq!(mine.author.as_deref(), Some("ana"));
        assert_eq!(mine.text, "fix");
        let typed = PullGroup::Mine.narrow(PullFilter::parse("autor:luis", None), Some("ana"));
        assert_eq!(typed.author.as_deref(), Some("luis"));
        let review = PullGroup::Review.narrow(PullFilter::default(), Some("ana"));
        assert_eq!(review.reviewer.as_deref(), Some("ana"));
        // Sin cuenta, los grupos no filtran.
        assert!(
            PullGroup::Mine
                .narrow(PullFilter::default(), None)
                .is_empty()
        );
    }
}
