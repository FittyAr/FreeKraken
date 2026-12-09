//! Diálogo para añadir un remoto (SYNC-07): por URL o eligiendo un fork del
//! repo en su proveedor (LEFT-04).

use std::rc::Rc;

use freekraken_hosting::{HostError, RemoteRepo};
use freekraken_i18n::t;
use freekraken_repo_state::Operation;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::Workspace;
use crate::hosting::Remote;

/// Forks que se muestran a la vez; el resto se alcanza filtrando.
const SHOWN: usize = 50;

pub(crate) struct AddRemoteForm {
    name: Entity<InputState>,
    url: Entity<InputState>,
    filter: Entity<InputState>,
    /// Los remotos del repo usan SSH: de un fork se toma esa URL.
    ssh: bool,
    pub(crate) forks: Remote<Vec<RemoteRepo>>,
    _filter_changed: Subscription,
}

/// Si la URL de un remoto va por SSH (`git@host:…` o `ssh://…`).
fn is_ssh(url: &str) -> bool {
    url.starts_with("ssh://") || (!url.contains("://") && url.contains('@') && url.contains(':'))
}

/// Nombre de remoto para un fork: su dueño (el último grupo, en GitLab).
fn remote_name(fork: &RemoteRepo) -> String {
    fork.owner()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

impl AddRemoteForm {
    pub(crate) fn new(ssh: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |key: &str| cx.new(|cx| InputState::new(window, cx).placeholder(t(key)));
        let name = field("sync.remote_name");
        let url = field("sync.remote_url");
        let filter = field("sync.remote_fork_filter");
        let filter_changed = cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify());
        Self {
            name,
            url,
            filter,
            ssh,
            forks: Remote::Idle,
            _filter_changed: filter_changed,
        }
    }

    /// Nombre y URL escritos, si están los dos.
    fn values(&self, cx: &gpui::App) -> Option<(String, String)> {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let (name, url) = (text(&self.name), text(&self.url));
        (!name.is_empty() && !url.is_empty()).then_some((name, url))
    }

    fn pick(&mut self, fork: &RemoteRepo, window: &mut Window, cx: &mut Context<Self>) {
        let url = fork
            .ssh_url
            .clone()
            .filter(|_| self.ssh)
            .unwrap_or_else(|| fork.clone_url.clone());
        let name = remote_name(fork);
        self.url
            .update(cx, |input, cx| input.set_value(url, window, cx));
        self.name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        cx.notify();
    }

    fn render_forks(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = cx.theme().clone();
        let note = |text: String| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element()
        };
        let forks = match &self.forks {
            Remote::Idle => return None,
            Remote::Loading => return Some(note(t("sync.remote_forks_loading"))),
            Remote::Failed(err) => return Some(note(err.clone())),
            Remote::Ready(forks) if forks.is_empty() => {
                return Some(note(t("sync.remote_forks_none")));
            }
            Remote::Ready(forks) => forks,
        };
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let rows = forks
            .iter()
            .filter(|f| query.is_empty() || f.full_name.to_lowercase().contains(&query))
            .take(SHOWN)
            .enumerate()
            .map(|(ix, fork)| {
                let picked = fork.clone();
                h_flex()
                    .id(("remote-fork", ix))
                    .px_2()
                    .py_0p5()
                    .text_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .child(div().flex_1().truncate().child(fork.full_name.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick(&picked, window, cx);
                    }))
            })
            .collect::<Vec<_>>();
        Some(
            v_flex()
                .gap_1()
                .child(note(t("sync.remote_forks")))
                .child(Input::new(&self.filter))
                .child(
                    v_flex()
                        .id("remote-forks")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius)
                        .children(rows),
                )
                .into_any_element(),
        )
    }
}

impl Render for AddRemoteForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let forks = self.render_forks(cx);
        v_flex()
            .gap_2()
            .child(Input::new(&self.name))
            .child(Input::new(&self.url))
            .when_some(forks, gpui::ParentElement::child)
    }
}

impl Workspace {
    /// Diálogo para añadir un remoto por URL o desde la lista de forks.
    pub(crate) fn prompt_add_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let ssh = tab.repo.read(cx).snapshot().is_some_and(|s| {
            s.refs
                .remotes
                .iter()
                .filter_map(|r| r.url.as_deref())
                .any(is_ssh)
        });
        let form = cx.new(|cx| AddRemoteForm::new(ssh, window, cx));
        self.load_forks(&form, cx);
        let focus = gpui::Focusable::focus_handle(form.read(cx).name.read(cx), cx);
        let this = cx.entity().downgrade();
        let submit = {
            let form = form.clone();
            Rc::new(move |window: &mut Window, cx: &mut gpui::App| {
                let Some((name, url)) = form.read(cx).values(cx) else {
                    crate::view::notify_error(window, t("sync.invalid_remote"), cx);
                    return false;
                };
                let _ = this.update(cx, |this, cx| {
                    this.run_operation(Operation::AddRemote { name, url }, cx);
                });
                true
            })
        };
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                window.focus(&focus, cx);
            }
            let on_ok = submit.clone();
            let submit = submit.clone();
            dialog
                .title(t("sync.remote_add_title"))
                .w(px(480.))
                .on_ok(move |_, window, cx| on_ok(window, cx))
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("remote-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("remote-ok")
                                .primary()
                                .label(t("sync.remote_add"))
                                .on_click(move |_, window, cx| {
                                    if submit(window, cx) {
                                        window.close_dialog(cx);
                                    }
                                }),
                        ),
                )
        });
    }

    /// Pide los forks del repo activo. Sin cuenta o si el proveedor no los
    /// lista, el diálogo se queda solo con la URL.
    fn load_forks(&self, form: &Entity<AddRemoteForm>, cx: &mut Context<Self>) {
        let Some((host, repo)) = self.active_hosting().and_then(|hosting| {
            let host = self.host_for(hosting.account.as_ref()?).ok()?;
            Some((host, hosting.repo.clone()))
        }) else {
            return;
        };
        form.update(cx, |form, _| form.forks = Remote::Loading);
        let task = cx.background_spawn(async move { host.forks(&repo) });
        let form = form.downgrade();
        cx.spawn(async move |_, cx| {
            let forks = match task.await {
                Ok(forks) => Remote::Ready(forks),
                Err(HostError::Unsupported) => Remote::Idle,
                Err(err) => Remote::Failed(err.to_string()),
            };
            let _ = form.update(cx, |form, cx| {
                form.forks = forks;
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::is_ssh;

    #[test]
    fn recognizes_ssh_remotes() {
        assert!(is_ssh("git@git.test:ana/app.git"));
        assert!(is_ssh("ssh://git@git.test/ana/app"));
        assert!(!is_ssh("https://ana@git.test/ana/app.git"));
        assert!(!is_ssh("/home/ana/app"));
    }
}
