//! Uso de un fork (FORK-02): contribuir al repositorio original (`upstream`)
//! o usar el fork como proyecto propio. Se recuerda por repo.

use freekraken_i18n::t;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, div,
};

use crate::Workspace;

/// Clave en los ajustes del repo.
const SETTING: &str = "fork_mode";

/// Qué hacer con un fork que tiene `origin` (el fork) y `upstream` (el
/// original).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ForkMode {
    /// PRs, issues y comprobaciones del original; las ramas se publican en
    /// el fork y los PRs se abren desde él.
    #[default]
    Contribute,
    /// El fork es un proyecto aparte: todo contra `origin`.
    Own,
}

impl ForkMode {
    fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("own") => Self::Own,
            _ => Self::Contribute,
        }
    }

    fn as_setting(self) -> &'static str {
        match self {
            Self::Contribute => "contribute",
            Self::Own => "own",
        }
    }

    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Contribute => "fork.contribute",
            Self::Own => "fork.own",
        }
    }
}

impl Workspace {
    /// Modo elegido para el repo con id `db_id` (contribuir, si no se eligió).
    pub(crate) fn fork_mode(&self, db_id: Option<i32>) -> ForkMode {
        let value = db_id.and_then(|id| {
            freekraken_db::repo_settings::get(&self.services.db, id, SETTING)
                .ok()
                .flatten()
        });
        ForkMode::from_setting(value.as_deref())
    }

    /// Cambia el modo del repo activo y vuelve a cargar sus PRs e issues.
    pub(crate) fn set_fork_mode(&mut self, mode: ForkMode, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let (repo, db_id) = (tab.repo.clone(), tab.db_id);
        if let Some(db_id) = db_id
            && let Err(err) = freekraken_db::repo_settings::set(
                &self.services.db,
                db_id,
                SETTING,
                Some(mode.as_setting()),
            )
        {
            tracing::warn!(%err, "no se pudo guardar el uso del fork");
        }
        self.sync_hosting(&repo, true, cx);
        cx.notify();
    }

    /// Fila con el uso del fork y un menú para cambiarlo. Solo en repos con
    /// `upstream` y `origin` en el mismo proveedor.
    pub(crate) fn fork_choice_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.active_tab()?;
        let hosting = self.active_hosting()?;
        if !hosting.has_fork_pair {
            return None;
        }
        let current = self.fork_mode(tab.db_id);
        let view = cx.entity();
        Some(
            h_flex()
                .id("fork-choice")
                .px_3()
                .gap_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(div().child(t("fork.label")))
                .child(
                    Button::new("fork-choice-menu")
                        .xsmall()
                        .ghost()
                        .label(t(current.label_key()))
                        .dropdown_menu(move |mut menu, _, _| {
                            for mode in [ForkMode::Contribute, ForkMode::Own] {
                                let view = view.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(t(mode.label_key()))
                                        .checked(mode == current)
                                        .on_click(move |_, _, cx| {
                                            view.update(cx, |this, cx| {
                                                this.set_fork_mode(mode, cx);
                                            });
                                        }),
                                );
                            }
                            menu
                        }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::ForkMode;

    #[test]
    fn the_setting_round_trips_and_defaults_to_contributing() {
        assert_eq!(ForkMode::from_setting(None), ForkMode::Contribute);
        assert_eq!(ForkMode::from_setting(Some("raro")), ForkMode::Contribute);
        for mode in [ForkMode::Contribute, ForkMode::Own] {
            assert_eq!(ForkMode::from_setting(Some(mode.as_setting())), mode);
        }
    }
}
