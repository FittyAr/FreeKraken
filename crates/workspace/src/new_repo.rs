//! Diálogo para crear un repositorio nuevo (REPO-08).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_git_cli::{IGNORE_TEMPLATES, IgnoreTemplate, LICENSES, License, RepoSetup};
use freekraken_i18n::{t, t_with};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, Styled as _, Window, div, px,
};

use crate::Workspace;
use crate::repo_tools::{CLONE_PARENT_KEY, home_dir};

/// Lo que LFS suele seguir en un repo nuevo, si no se escribe otra cosa.
const LFS_PATTERNS: &str = "*.psd *.zip *.mp4";

/// Formulario de repo nuevo.
pub(crate) struct NewRepoForm {
    /// Carpeta que se crea dentro de `parent`; vacío, se usa `parent`.
    name: Entity<InputState>,
    parent: Entity<InputState>,
    description: Entity<InputState>,
    branch: Entity<InputState>,
    /// La que se usa si no se escribe ninguna (`init.defaultBranch`).
    default_branch: String,
    holder: Entity<InputState>,
    lfs_patterns: Entity<InputState>,
    ignore: Option<IgnoreTemplate>,
    license: Option<License>,
    readme: bool,
    attributes: bool,
    lfs: bool,
}

/// Lo escrito en los campos de texto del formulario.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewRepoText {
    pub name: String,
    pub parent: String,
    pub description: String,
    pub branch: String,
    pub holder: String,
    pub lfs_patterns: String,
}

/// Carpeta del repo nuevo: `name` dentro de `parent`, o la propia `parent`
/// si no se da un nombre. `None` si falta la carpeta o el nombre no es el de
/// una sola carpeta.
pub(crate) fn repo_dest(parent: &str, name: &str) -> Option<PathBuf> {
    let (parent, name) = (parent.trim(), name.trim());
    if parent.is_empty() || !Path::new(parent).is_absolute() {
        return None;
    }
    if name.is_empty() {
        return Some(PathBuf::from(parent));
    }
    let valid = !name.contains(['/', '\\']) && !matches!(name, "." | ".." | ".git");
    valid.then(|| Path::new(parent).join(name))
}

impl NewRepoForm {
    fn new(
        parent: &Path,
        branch: String,
        holder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let branch_input = cx.new(|cx| {
            let hint = t_with("init.branch", &[("name", &branch)]);
            InputState::new(window, cx).placeholder(hint)
        });
        let mut field = |key: &str, value: String, cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t(key))
                    .default_value(value)
            })
        };
        Self {
            name: field("init.name", String::new(), cx),
            parent: field("init.parent", parent.display().to_string(), cx),
            description: field("init.description", String::new(), cx),
            branch: branch_input,
            default_branch: branch,
            holder: field("init.holder", holder, cx),
            lfs_patterns: field("init.lfs_patterns", LFS_PATTERNS.into(), cx),
            ignore: None,
            license: None,
            readme: true,
            attributes: false,
            lfs: false,
        }
    }

    fn text(&self, cx: &gpui::App) -> NewRepoText {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        NewRepoText {
            name: text(&self.name),
            parent: text(&self.parent),
            description: text(&self.description),
            branch: text(&self.branch),
            holder: text(&self.holder),
            lfs_patterns: text(&self.lfs_patterns),
        }
    }

    fn setup(&self, cx: &gpui::App) -> Option<RepoSetup> {
        let text = self.text(cx);
        let path = repo_dest(&text.parent, &text.name)?;
        let branch = text.branch.trim();
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some(RepoSetup {
            name,
            path,
            branch: Some(if branch.is_empty() {
                self.default_branch.clone()
            } else {
                branch.to_owned()
            }),
            description: text.description,
            readme: self.readme,
            ignore: self.ignore,
            license: self.license,
            holder: text.holder.trim().to_owned(),
            year: i32::from(
                jiff::Timestamp::now()
                    .to_zoned_datetime(jiff::tz::TimeZone::system())
                    .year(),
            ),
            attributes: self.attributes,
            lfs: if self.lfs {
                text.lfs_patterns
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect()
            } else {
                Vec::new()
            },
        })
    }
}

/// Botón que despliega `choices` y deja elegir una o ninguna.
fn choice_button(
    id: &'static str,
    title: &str,
    current: Option<&'static str>,
    choices: Vec<&'static str>,
    form: &Entity<NewRepoForm>,
    set: fn(&mut NewRepoForm, Option<usize>),
) -> impl IntoElement + use<> {
    let none = t("init.none");
    let label: SharedString = format!(
        "{title}: {}",
        current.map_or_else(|| none.clone(), str::to_owned)
    )
    .into();
    let form = form.clone();
    Button::new(id)
        .outline()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu(move |menu, _, _| {
            let options = std::iter::once((none.clone(), None)).chain(
                choices
                    .iter()
                    .enumerate()
                    .map(|(ix, name)| ((*name).to_owned(), Some(ix))),
            );
            options.fold(menu, |menu, (name, ix)| {
                let form = form.clone();
                let checked = ix.map(|ix| choices[ix]) == current;
                menu.item(
                    PopupMenuItem::new(name)
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            form.update(cx, |form, cx| {
                                set(form, ix);
                                cx.notify();
                            });
                        }),
                )
            })
        })
}

impl Render for NewRepoForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.text(cx);
        let dest = repo_dest(&text.parent, &text.name);
        let form = cx.entity();
        let (note, color) = match &dest {
            Some(dest) => (
                t_with("init.dest", &[("path", &dest.display().to_string())]),
                cx.theme().muted_foreground,
            ),
            None => (t("init.invalid_dest"), cx.theme().danger),
        };
        let names_holder = self.license.is_some_and(|l| l.names_holder());
        v_flex()
            .gap_2()
            .child(Input::new(&self.name))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.parent)))
                    .child(
                        Button::new("new-repo-browse")
                            .outline()
                            .label(t("init.browse"))
                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                    ),
            )
            .child(div().text_xs().text_color(color).child(note))
            .child(Input::new(&self.description))
            .child(Input::new(&self.branch))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(choice_button(
                        "new-repo-ignore",
                        ".gitignore",
                        self.ignore.map(|i| i.name),
                        IGNORE_TEMPLATES.iter().map(|i| i.name).collect(),
                        &form,
                        |form, ix| form.ignore = ix.map(|ix| IGNORE_TEMPLATES[ix]),
                    ))
                    .child(choice_button(
                        "new-repo-license",
                        &t("init.license"),
                        self.license.map(|l| l.id),
                        LICENSES.iter().map(|l| l.id).collect(),
                        &form,
                        |form, ix| form.license = ix.map(|ix| LICENSES[ix]),
                    )),
            )
            .when(names_holder, |this| this.child(Input::new(&self.holder)))
            .child(
                Checkbox::new("new-repo-readme")
                    .label(t("init.readme"))
                    .checked(self.readme)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.readme = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("new-repo-attributes")
                    .label(t("init.attributes"))
                    .checked(self.attributes)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.attributes = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("new-repo-lfs")
                    .label(t("init.lfs"))
                    .checked(self.lfs)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.lfs = *checked;
                        cx.notify();
                    })),
            )
            .when(self.lfs, |this| {
                this.child(div().pl_6().child(Input::new(&self.lfs_patterns)))
            })
    }
}

impl NewRepoForm {
    /// Elige la carpeta con el diálogo del sistema.
    #[allow(clippy::unused_self, reason = "método del formulario")]
    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("init.prompt").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = freekraken_ui::picked(paths, cx).await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.parent.update(cx, |input, cx| {
                    input.set_value(path.display().to_string(), window, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }
}

impl Workspace {
    /// Diálogo para crear un repo con sus archivos iniciales. Al aceptar se
    /// comprueba la carpeta: la raíz no se permite, dentro de un repo se
    /// ofrece abrirlo y la carpeta personal o con contenido se confirma.
    pub fn init_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let parent = freekraken_db::app_state::get::<PathBuf>(&self.services.db, CLONE_PARENT_KEY)
            .ok()
            .flatten()
            .filter(|p| p.is_dir())
            .unwrap_or_else(home_dir);
        let git = self.base_git(&home_dir());
        cx.spawn_in(window, async move |this, cx| {
            let (branch, holder) = cx
                .background_spawn(async move {
                    (
                        git.global_config_get("init.defaultBranch")
                            .unwrap_or_else(|| "main".into()),
                        git.global_config_get("user.name").unwrap_or_default(),
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let form = cx.new(|cx| NewRepoForm::new(&parent, branch, holder, window, cx));
                this.show_new_repo(&form, window, cx);
            });
        })
        .detach();
    }

    fn show_new_repo(
        &mut self,
        form: &Entity<NewRepoForm>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // El destino que se muestra sigue a lo que se escribe.
        let inputs = {
            let form = form.read(cx);
            [form.name.clone(), form.parent.clone()]
        };
        self.prompt_subscriptions = inputs
            .iter()
            .map(|input| {
                let form = form.clone();
                cx.subscribe(
                    input,
                    move |_, _, _: &gpui::component::input::InputEvent, cx| {
                        form.update(cx, |_, cx| cx.notify());
                    },
                )
            })
            .collect();
        let focus = gpui::Focusable::focus_handle(inputs[0].read(cx), cx);
        let this = cx.entity().downgrade();
        let submit = {
            let form = form.clone();
            Rc::new(move |window: &mut Window, cx: &mut gpui::App| {
                let Some(setup) = form.read(cx).setup(cx) else {
                    return false;
                };
                let _ = this.update(cx, |this, cx| this.start_new_repo(setup, window, cx));
                true
            })
        };
        let form = form.clone();
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                window.focus(&focus, cx);
            }
            let on_ok = submit.clone();
            let submit = submit.clone();
            dialog
                .title(t("init.title"))
                .w(px(560.))
                .on_ok(move |_, window, cx| on_ok(window, cx))
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("new-repo-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("new-repo-create")
                                .primary()
                                .label(t("init.create"))
                                .on_click(move |_, window, cx| {
                                    // Primero se cierra este diálogo: el
                                    // siguiente puede ser una confirmación.
                                    let form_closed = submit(window, cx);
                                    if form_closed {
                                        window.close_dialog(cx);
                                    }
                                }),
                        ),
                )
        });
    }

    fn start_new_repo(&mut self, setup: RepoSetup, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = setup.path.parent()
            && let Err(err) =
                freekraken_db::app_state::put(&self.services.db, CLONE_PARENT_KEY, &parent)
        {
            tracing::debug!(%err, "no se pudo recordar la carpeta");
        }
        self.check_and_create(setup, window, cx);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::repo_dest;

    #[test]
    fn destinations_need_one_folder_name() {
        let tmp = std::env::temp_dir();
        let parent = tmp.to_str().unwrap();
        assert_eq!(repo_dest(parent, " app "), Some(tmp.join("app")));
        assert_eq!(repo_dest(parent, ""), Some(tmp.clone()));
        for name in ["a/b", "..", ".git", "a\\b"] {
            assert_eq!(repo_dest(parent, name), None, "{name}");
        }
        assert_eq!(repo_dest("", "app"), None);
        assert_eq!(repo_dest("relativa", "app"), None);
    }
}
