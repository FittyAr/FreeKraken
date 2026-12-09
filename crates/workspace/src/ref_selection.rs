//! Varias refs elegidas con Ctrl o Mayús en el panel izquierdo (LEFT-07):
//! ramas locales y remotas, tags y stashes, cada sección por su lado, con
//! sus acciones en masa (borrar, publicar tags, descartar stashes).

use std::collections::BTreeSet;
use std::rc::Rc;

use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, RepoSnapshot};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui::{AnyElement, Context, IntoElement as _, ParentElement as _, Styled as _, Window, div};

use crate::Workspace;
use crate::ref_menu::RefMenu;

/// Sección del panel en la que se eligen refs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefSection {
    Local,
    Remote,
    Tag,
    Stash,
}

impl RefSection {
    /// Sección y clave de la ref de un menú, si se puede elegir. La rama
    /// actual no (no se puede borrar). Los stashes se eligen por su commit,
    /// porque su índice cambia al descartar otros.
    pub(crate) fn of(
        menu: &RefMenu,
        target: Option<freekraken_git::Oid>,
    ) -> Option<(Self, String)> {
        match menu {
            RefMenu::Local { name, current, .. } if !current => Some((Self::Local, name.clone())),
            RefMenu::Remote { remote, name } => Some((Self::Remote, format!("{remote}/{name}"))),
            RefMenu::Tag(name) => Some((Self::Tag, name.clone())),
            RefMenu::Stash(_) => Some((Self::Stash, target?.to_string())),
            _ => None,
        }
    }

    /// Claves elegibles de la sección, en el orden del panel.
    fn keys(self, snapshot: &RepoSnapshot) -> Vec<String> {
        let refs = &snapshot.refs;
        match self {
            Self::Local => refs
                .branches
                .iter()
                .filter(|b| !b.is_head)
                .map(|b| b.name.clone())
                .collect(),
            Self::Remote => refs
                .remote_branches
                .iter()
                .filter(|r| r.name != "HEAD")
                .map(|r| format!("{}/{}", r.remote, r.name))
                .collect(),
            Self::Tag => refs.tags.iter().map(|t| t.name.clone()).collect(),
            Self::Stash => refs.stashes.iter().map(|s| s.oid.to_string()).collect(),
        }
    }

    fn count_key(self) -> &'static str {
        match self {
            Self::Local => "left.branches_selected",
            Self::Remote => "left.remotes_selected",
            Self::Tag => "left.tags_selected",
            Self::Stash => "left.stashes_selected",
        }
    }
}

/// Refs elegidas: todas de la misma sección.
#[derive(Debug, Default)]
pub(crate) struct RefSelection {
    pub section: Option<RefSection>,
    pub keys: BTreeSet<String>,
    /// Última elegida sin Mayús, para elegir un tramo.
    pub anchor: Option<String>,
}

impl RefSelection {
    pub(crate) fn contains(&self, section: RefSection, key: &str) -> bool {
        self.section == Some(section) && self.keys.contains(key)
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Añade o quita `key`; con `range`, elige el tramo desde el ancla.
    /// Elegir en otra sección empieza de cero. `keys` son las elegibles
    /// de la sección, en orden.
    fn toggle(&mut self, section: RefSection, key: &str, range: bool, keys: &[String]) {
        if self.section != Some(section) {
            self.clear();
            self.section = Some(section);
        }
        let anchor = self
            .anchor
            .as_ref()
            .and_then(|a| keys.iter().position(|k| k == a));
        let here = keys.iter().position(|k| k == key);
        if range && let (Some(a), Some(h)) = (anchor, here) {
            let (from, to) = if a <= h { (a, h) } else { (h, a) };
            self.keys.extend(keys[from..=to].iter().cloned());
        } else {
            if !self.keys.remove(key) {
                self.keys.insert(key.to_owned());
            }
            self.anchor = Some(key.to_owned());
        }
        self.keys.retain(|k| keys.contains(k));
        if self.keys.is_empty() {
            self.clear();
        }
    }
}

impl Workspace {
    /// Clic con Ctrl o Mayús sobre una ref que se puede elegir.
    pub(crate) fn toggle_ref_selected(
        &mut self,
        section: RefSection,
        key: &str,
        range: bool,
        cx: &mut Context<Self>,
    ) {
        let keys = self
            .active_snapshot(cx)
            .map_or_else(Vec::new, |s| section.keys(&s));
        self.daily.refs.toggle(section, key, range, &keys);
        cx.notify();
    }

    /// Si la ref está elegida.
    pub(crate) fn is_ref_selected(&self, section: RefSection, key: &str) -> bool {
        self.daily.refs.contains(section, key)
    }

    /// Barra de la sección con refs elegidas: sus acciones y limpiar.
    #[allow(clippy::too_many_lines, reason = "render declarativo de la barra")]
    pub(crate) fn render_ref_selection(
        &self,
        section: RefSection,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.daily.refs.section != Some(section) {
            return None;
        }
        let count = self.daily.refs.keys.len();
        if count == 0 {
            return None;
        }
        let theme = cx.theme().clone();
        let action = |id: &'static str, icon: IconName, label: String, danger: bool| {
            let button = Button::new(id).xsmall().icon(Icon::new(icon)).label(label);
            if danger {
                button.danger()
            } else {
                button.ghost()
            }
        };
        let mut bar = h_flex()
            .gap_1()
            .px_2()
            .py_0p5()
            .text_xs()
            .bg(theme.list_active)
            .child(div().flex_1().child(t_with(
                section.count_key(),
                &[("count", &count.to_string())],
            )));
        match section {
            RefSection::Local => {
                bar = bar.child(
                    action(
                        "left-delete-branches",
                        IconName::Trash,
                        t("left.delete_branches"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.delete_selected_branches(window, cx);
                    })),
                );
            }
            RefSection::Remote => {
                bar = bar.child(
                    action(
                        "left-delete-remotes",
                        IconName::Trash,
                        t("left.delete_remote_branches"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.delete_selected_remote_branches(window, cx);
                    })),
                );
            }
            RefSection::Tag => {
                if self.default_remote(cx).is_some() {
                    bar = bar.child(
                        action(
                            "left-push-tags",
                            IconName::ArrowUp,
                            t("left.push_tags"),
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.push_selected_tags(cx);
                        })),
                    );
                }
                bar = bar.child(
                    action(
                        "left-delete-tags",
                        IconName::Trash,
                        t("left.delete_tags"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.delete_selected_tags(window, cx);
                    })),
                );
            }
            RefSection::Stash => {
                bar = bar.child(
                    action(
                        "left-drop-stashes",
                        IconName::Trash,
                        t("left.drop_stashes"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.drop_selected_stashes(window, cx);
                    })),
                );
            }
        }
        Some(
            bar.child(
                Button::new("left-clear-selection")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::X))
                    .hint(t("wip.clear_selection"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.daily.refs.clear();
                        cx.notify();
                    })),
            )
            .into_any_element(),
        )
    }

    /// Remoto al que se publican los tags: `origin` o el primero.
    fn default_remote(&self, cx: &gpui::App) -> Option<String> {
        let snapshot = self.active_snapshot(cx)?;
        snapshot
            .refs
            .remotes
            .iter()
            .find(|r| r.name == "origin")
            .or_else(|| snapshot.refs.remotes.first())
            .map(|r| r.name.clone())
    }

    /// Claves elegidas de `section` (vacío si la selección es de otra).
    fn selected_keys(&self, section: RefSection) -> Vec<String> {
        if self.daily.refs.section == Some(section) {
            self.daily.refs.keys.iter().cloned().collect()
        } else {
            Vec::new()
        }
    }

    /// Borra las ramas locales elegidas tras confirmar; las que no están
    /// en la rama actual se fuerzan solo si el aviso lo dice.
    fn delete_selected_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.active_snapshot(cx) else {
            return;
        };
        let chosen = self.selected_keys(RefSection::Local);
        let branches: Vec<(String, bool)> = snapshot
            .refs
            .branches
            .iter()
            .filter(|b| !b.is_head && chosen.contains(&b.name))
            .map(|b| {
                // Si no se sabe (commit sin cargar), no se fuerza: Git
                // rechaza el borrado si se perderían commits.
                let merged = snapshot.head_contains(b.target) != Some(false);
                (b.name.clone(), merged)
            })
            .collect();
        if branches.is_empty() {
            return;
        }
        let unmerged = branches.iter().filter(|(_, merged)| !merged).count();
        let list = branches
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut body = t_with("left.delete_branches_body", &[("branches", &list)]);
        if unmerged > 0 {
            body.push_str("\n\n");
            body.push_str(&t_with(
                "left.delete_branches_unmerged",
                &[("count", &unmerged.to_string())],
            ));
        }
        let names: Vec<&str> = branches.iter().map(|(name, _)| name.as_str()).collect();
        let body = self.with_pull_notice(body, &names, false);
        self.confirm(
            t("left.delete_branches"),
            body,
            t("left.delete_branches"),
            true,
            Rc::new(move |this, _, cx| {
                for (name, merged) in &branches {
                    this.run_operation(
                        Operation::DeleteBranch {
                            name: name.clone(),
                            force: !merged,
                        },
                        cx,
                    );
                }
                this.daily.refs.clear();
                cx.notify();
            }),
            window,
            cx,
        );
    }

    /// Borra en su remoto las ramas remotas elegidas, tras confirmar.
    fn delete_selected_remote_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.active_snapshot(cx) else {
            return;
        };
        let chosen = self.selected_keys(RefSection::Remote);
        let branches: Vec<(String, String)> = snapshot
            .refs
            .remote_branches
            .iter()
            .filter(|r| chosen.contains(&format!("{}/{}", r.remote, r.name)))
            .map(|r| (r.remote.clone(), r.name.clone()))
            .collect();
        if branches.is_empty() {
            return;
        }
        let list = branches
            .iter()
            .map(|(remote, name)| format!("{remote}/{name}"))
            .collect::<Vec<_>>()
            .join(", ");
        let names: Vec<&str> = branches.iter().map(|(_, name)| name.as_str()).collect();
        let body = t_with("left.delete_remote_branches_body", &[("branches", &list)]);
        let body = self.with_pull_notice(body, &names, true);
        self.confirm(
            t("left.delete_remote_branches"),
            body,
            t("left.delete_remote_branches"),
            true,
            Rc::new(move |this, _, cx| {
                for (remote, name) in &branches {
                    this.run_operation(
                        Operation::DeleteRemoteBranch {
                            remote: remote.clone(),
                            name: name.clone(),
                        },
                        cx,
                    );
                }
                this.daily.refs.clear();
                cx.notify();
            }),
            window,
            cx,
        );
    }

    /// Borra los tags locales elegidos, tras confirmar.
    fn delete_selected_tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tags = self.selected_keys(RefSection::Tag);
        if tags.is_empty() {
            return;
        }
        self.confirm(
            t("left.delete_tags"),
            t_with("left.delete_tags_body", &[("tags", &tags.join(", "))]),
            t("left.delete_tags"),
            true,
            Rc::new(move |this, _, cx| {
                for tag in &tags {
                    this.run_operation(Operation::DeleteTag(tag.clone()), cx);
                }
                this.daily.refs.clear();
                cx.notify();
            }),
            window,
            cx,
        );
    }

    /// Publica los tags elegidos en el remoto por defecto.
    fn push_selected_tags(&mut self, cx: &mut Context<Self>) {
        let Some(remote) = self.default_remote(cx) else {
            return;
        };
        for tag in self.selected_keys(RefSection::Tag) {
            self.run_operation(
                Operation::PushTag {
                    remote: remote.clone(),
                    name: tag,
                    delete: false,
                },
                cx,
            );
        }
        self.daily.refs.clear();
        cx.notify();
    }

    /// Descarta los stashes elegidos tras confirmar, del índice más alto al
    /// más bajo para que los demás no cambien de número entre medias.
    fn drop_selected_stashes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.active_snapshot(cx) else {
            return;
        };
        let chosen = self.selected_keys(RefSection::Stash);
        let mut stashes: Vec<usize> = snapshot
            .refs
            .stashes
            .iter()
            .filter(|s| chosen.contains(&s.oid.to_string()))
            .map(|s| s.index)
            .collect();
        if stashes.is_empty() {
            return;
        }
        stashes.sort_unstable_by(|a, b| b.cmp(a));
        let list = stashes
            .iter()
            .rev()
            .map(|index| format!("stash@{{{index}}}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.confirm(
            t("left.drop_stashes"),
            t_with("left.drop_stashes_body", &[("stashes", &list)]),
            t("left.drop_stashes"),
            true,
            Rc::new(move |this, _, cx| {
                for index in &stashes {
                    this.run_operation(Operation::StashDrop(*index), cx);
                }
                this.daily.refs.clear();
                cx.notify();
            }),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn selection_stays_in_one_section() {
        let tags = keys(&["v1", "v2", "v3", "v4"]);
        let mut sel = RefSelection::default();
        sel.toggle(RefSection::Tag, "v1", false, &tags);
        sel.toggle(RefSection::Tag, "v3", true, &tags);
        assert_eq!(sel.keys, keys(&["v1", "v2", "v3"]).into_iter().collect());
        assert!(sel.contains(RefSection::Tag, "v2"));
        assert!(!sel.contains(RefSection::Stash, "v2"));
        sel.toggle(RefSection::Tag, "v2", false, &tags);
        assert_eq!(sel.keys, keys(&["v1", "v3"]).into_iter().collect());

        // Otra sección empieza de cero.
        let remotes = keys(&["origin/a", "origin/b"]);
        sel.toggle(RefSection::Remote, "origin/b", false, &remotes);
        assert_eq!(sel.section, Some(RefSection::Remote));
        assert_eq!(sel.keys, keys(&["origin/b"]).into_iter().collect());

        // Quitar la última vacía la selección.
        sel.toggle(RefSection::Remote, "origin/b", false, &remotes);
        assert_eq!(sel.section, None);
        // Lo que ya no existe se olvida.
        sel.toggle(RefSection::Remote, "origin/zz", false, &remotes);
        assert!(sel.keys.is_empty());
    }
}
