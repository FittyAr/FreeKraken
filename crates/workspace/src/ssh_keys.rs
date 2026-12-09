//! Diálogo de claves SSH (AUTH-04): las claves públicas de `~/.ssh`, copiar
//! una, subirla a una cuenta conectada y generar una ed25519 nueva.

use std::path::PathBuf;

use freekraken_hosting::{Account, SshKey, generate_ssh_key, list_ssh_keys};
use freekraken_i18n::{t, t_with};
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, WeakEntity, Window, div, px,
};

use crate::Workspace;

/// Carpeta de las claves del usuario.
pub(crate) fn ssh_dir() -> PathBuf {
    directories::UserDirs::new()
        .map_or_else(|| PathBuf::from("."), |d| d.home_dir().to_path_buf())
        .join(".ssh")
}

/// Título con el que se sube una clave: el comentario o el nombre del
/// archivo, con el nombre de la app para reconocerla en el proveedor.
fn key_title(key: &SshKey) -> String {
    let name = if key.comment.is_empty() {
        key.file_name()
    } else {
        key.comment.clone()
    };
    format!("{name} (FreeKraken)")
}

pub(crate) struct SshKeysForm {
    workspace: WeakEntity<Workspace>,
    dir: PathBuf,
    keys: Vec<SshKey>,
    name: Entity<InputState>,
    comment: Entity<InputState>,
    status: Option<String>,
    busy: bool,
}

impl SshKeysForm {
    fn new(
        workspace: WeakEntity<Workspace>,
        email: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let dir = ssh_dir();
        let keys = list_ssh_keys(&dir);
        let default_name = if keys.iter().any(|k| k.file_name() == "id_ed25519") {
            String::new()
        } else {
            "id_ed25519".to_owned()
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("ssh.name"))
                .default_value(default_name)
        });
        let comment = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("ssh.comment"))
                .default_value(email.unwrap_or_default())
        });
        Self {
            workspace,
            dir,
            keys,
            name,
            comment,
            status: None,
            busy: false,
        }
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        let comment = self.comment.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.busy = true;
        let dir = self.dir.clone();
        let task = cx.background_spawn(async move { generate_ssh_key(&dir, &name, &comment) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(key) => {
                        tracing::info!(
                            target: ACTIVITY_TARGET,
                            "{}",
                            t_with("ssh.generated", &[("name", &key.file_name())])
                        );
                        this.status = Some(t_with("ssh.generated", &[("name", &key.file_name())]));
                        this.keys = list_ssh_keys(&this.dir);
                        this.name
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Err(err) => this.status = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn upload(
        &mut self,
        key: SshKey,
        account: Account,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self
            .workspace
            .upgrade()
            .map(|ws| ws.read(cx).host_for(&account))
        else {
            return;
        };
        self.busy = true;
        let title = key_title(&key);
        let task = cx.background_spawn(async move { host?.add_ssh_key(&title, &key.public) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                let place = format!("{} · {}", account.username, account.kind.name());
                this.status = Some(match result {
                    Ok(()) => {
                        let text = t_with("ssh.uploaded", &[("account", &place)]);
                        tracing::info!(target: ACTIVITY_TARGET, "{text}");
                        text
                    }
                    Err(freekraken_hosting::HostError::Unsupported) => t_with(
                        "ssh.upload_unsupported",
                        &[("provider", account.kind.name())],
                    ),
                    Err(err) => t_with("ssh.upload_failed", &[("error", &err.to_string())]),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for SshKeysForm {
    #[allow(clippy::too_many_lines, reason = "render declarativo del diálogo")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let accounts: Vec<Account> = self.workspace.upgrade().map_or_default(|ws| {
            let hosting = &ws.read(cx).hosting;
            hosting
                .accounts
                .iter()
                .filter(|(id, _)| !hosting.signed_out.contains(id))
                .map(|(_, a)| a.clone())
                .collect()
        });
        let busy = self.busy;
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t_with(
                        "ssh.folder",
                        &[("path", &self.dir.display().to_string())],
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .when(self.keys.is_empty(), |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(t("ssh.none")),
                        )
                    })
                    .children(self.keys.iter().enumerate().map(|(ix, key)| {
                        let public = key.public.clone();
                        let upload_key = key.clone();
                        let accounts = accounts.clone();
                        let view = cx.entity();
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(Icon::new(IconName::KeyRound).xsmall())
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().child(key.file_name()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(theme.muted_foreground)
                                            .child(format!("{} {}", key.kind, key.comment)),
                                    ),
                            )
                            .child(
                                Button::new(("ssh-copy", ix))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::Copy))
                                    .hint(t("ssh.copy"))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            public.clone(),
                                        ));
                                    }),
                            )
                            .child(
                                Button::new(("ssh-upload", ix))
                                    .xsmall()
                                    .label(t("ssh.upload"))
                                    .disabled(busy || accounts.is_empty())
                                    .dropdown_menu(move |mut menu, _, _| {
                                        for account in &accounts {
                                            let (view, key, account) =
                                                (view.clone(), upload_key.clone(), account.clone());
                                            menu = menu.item(
                                                PopupMenuItem::new(format!(
                                                    "{} · {}",
                                                    account.username,
                                                    account.kind.name()
                                                ))
                                                .on_click(move |_, window, cx| {
                                                    let (key, account) =
                                                        (key.clone(), account.clone());
                                                    view.update(cx, |this, cx| {
                                                        this.upload(key, account, window, cx);
                                                    });
                                                }),
                                            );
                                        }
                                        menu
                                    }),
                            )
                    })),
            )
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t("ssh.new")),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(180.)).child(Input::new(&self.name)))
                    .child(div().flex_1().child(Input::new(&self.comment)))
                    .child(
                        Button::new("ssh-generate")
                            .primary()
                            .label(t("ssh.generate"))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.generate(window, cx))),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(t("ssh.passphrase_hint")),
            )
            .when_some(self.status.clone(), |this, status| {
                this.child(
                    div()
                        .text_sm()
                        .whitespace_normal()
                        .child(SharedString::from(status)),
                )
            })
    }
}

impl Workspace {
    /// Diálogo de claves SSH.
    pub fn open_ssh_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let email = self.active_tab().and_then(|tab| {
            tab.repo
                .read(cx)
                .git()
                .config_get("user.email")
                .filter(|e| !e.is_empty())
        });
        let workspace = cx.entity().downgrade();
        let form = cx.new(|cx| SshKeysForm::new(workspace, email, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(t("ssh.title")).w(px(620.)).child(form.clone())
        });
    }
}
