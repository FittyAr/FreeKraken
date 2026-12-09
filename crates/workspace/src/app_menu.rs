//! Menú de la app (TAB-07): se abre desde el nombre de la barra de título
//! en Windows y Linux, y es el menú nativo en macOS.
//!
//! Los textos y las teclas son los de la lista de atajos (`keymap`).

use freekraken_i18n::t;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenu};
use gpui::component::{Icon, Sizable as _};
use gpui::{Context, IntoElement};

/// Separador dentro de un menú.
const SEPARATOR: &str = "";

struct MenuSpec {
    title: &'static str,
    /// Solo con un repo abierto.
    needs_repo: bool,
    /// Nombres de acción, o [`SEPARATOR`].
    actions: &'static [&'static str],
}

const MENUS: &[MenuSpec] = &[
    MenuSpec {
        title: "app.menu_file",
        needs_repo: false,
        actions: &[
            "freekraken::OpenRepository",
            "freekraken::CloneRepository",
            "freekraken::InitRepository",
            "freekraken::SwitchRepository",
            SEPARATOR,
            "freekraken::NewTab",
            "freekraken::CloseTab",
            "freekraken::ShowHome",
        ],
    },
    MenuSpec {
        title: "app.menu_view",
        needs_repo: false,
        actions: &[
            "freekraken::ToggleCommandPalette",
            "freekraken::QuickOpen",
            SEPARATOR,
            "freekraken::ToggleLeftPanel",
            "freekraken::ToggleRightPanel",
            "freekraken::ToggleActivityLog",
            "freekraken::ToggleTerminal",
            SEPARATOR,
            "freekraken::ZoomIn",
            "freekraken::ZoomOut",
            "freekraken::ZoomReset",
            "freekraken::ToggleFullscreen",
            "freekraken::ToggleTheme",
        ],
    },
    MenuSpec {
        title: "app.menu_repo",
        needs_repo: true,
        actions: &[
            "freekraken::Fetch",
            "freekraken::Pull",
            "freekraken::Push",
            "freekraken::Refresh",
            SEPARATOR,
            "freekraken::Undo",
            "freekraken::Redo",
            SEPARATOR,
            "freekraken::StashChanges",
            "freekraken::PopStash",
            SEPARATOR,
            "freekraken::OpenInEditor",
            "freekraken::OpenInTerminal",
            "freekraken::RevealRepository",
            "freekraken::RepoSettings",
        ],
    },
    MenuSpec {
        title: "app.menu_branch",
        needs_repo: true,
        actions: &[
            "freekraken::NewBranch",
            "freekraken::SwitchBranch",
            SEPARATOR,
            "freekraken::MergeBranch",
            "freekraken::RebaseBranch",
            "freekraken::CompareBranch",
            "freekraken::UpdateFromDefault",
            SEPARATOR,
            "freekraken::CreatePullRequest",
        ],
    },
];

/// Las que van sueltas, tras los submenús (en macOS, en el menú de la app).
const APP_ACTIONS: &[&str] = &[
    "freekraken::OpenPreferences",
    "freekraken::SwitchProfile",
    "freekraken::ShowShortcuts",
    "freekraken::ShowAbout",
    SEPARATOR,
    "freekraken::Quit",
];

/// Botón con el nombre de la app que despliega el menú.
pub(crate) fn menu_button(has_repo: bool) -> impl IntoElement {
    Button::new("app-menu")
        .ghost()
        .small()
        .icon(Icon::new(IconName::FolderGit2))
        .label(t("app.name"))
        .dropdown_menu(move |menu, window, cx| {
            let menu = MENUS.iter().fold(menu, |menu, spec| {
                menu.submenu(t(spec.title), window, cx, move |menu, _, cx| {
                    add_actions(menu, spec.actions, has_repo || !spec.needs_repo, cx)
                })
            });
            add_actions(menu.separator(), APP_ACTIONS, true, cx)
        })
}

fn add_actions(
    menu: PopupMenu,
    actions: &[&str],
    enabled: bool,
    cx: &Context<PopupMenu>,
) -> PopupMenu {
    actions.iter().fold(menu, |menu, name| {
        if *name == SEPARATOR {
            return menu.separator();
        }
        match (
            crate::keymap::action_text(name),
            cx.build_action(name, None),
        ) {
            (Some(text), Ok(action)) => menu.menu_with_enable(t(text), action, enabled),
            _ => menu,
        }
    })
}

/// Pone el menú nativo de macOS. Se repite al cambiar los atajos, que se ven
/// en él.
#[cfg(target_os = "macos")]
pub(crate) fn install_native(cx: &gpui::App) {
    use gpui::{Menu, MenuItem};

    let items = |actions: &[&str]| -> Vec<MenuItem> {
        actions
            .iter()
            .filter_map(|name| {
                if *name == SEPARATOR {
                    return Some(MenuItem::separator());
                }
                Some(MenuItem::Action {
                    name: t(crate::keymap::action_text(name)?).into(),
                    action: cx.build_action(name, None).ok()?,
                    os_action: None,
                    checked: false,
                    disabled: false,
                })
            })
            .collect()
    };
    let app = Menu::new(t("app.name")).items(items(APP_ACTIONS));
    cx.set_menus(
        std::iter::once(app).chain(
            MENUS
                .iter()
                .map(|spec| Menu::new(t(spec.title)).items(items(spec.actions))),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cada entrada existe y tiene texto: si no, el menú la omitiría.
    #[gpui::test]
    fn every_entry_is_a_known_action(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            freekraken_ui::init(cx);
            crate::init(cx);
            let names = MENUS
                .iter()
                .flat_map(|spec| spec.actions)
                .chain(APP_ACTIONS);
            for name in names.filter(|name| **name != SEPARATOR) {
                assert!(crate::keymap::action_text(name).is_some(), "{name}");
                assert!(cx.build_action(name, None).is_ok(), "{name}");
            }
            for spec in MENUS {
                assert_ne!(t(spec.title), spec.title);
            }
        });
    }
}
