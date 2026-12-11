//! Firma de commits y tags (AUTH-08) e identidad de git por cuenta
//! (COMMIT-10). Los dos son configuración de git: valen igual en la
//! terminal.

use std::rc::Rc;

use freekraken_git_cli::{
    AccountIdentity, GitCli, SigningConfig, SigningFormat, SigningKey, SigningScope,
    default_allowed_signers, generate_gpg_key, remote_patterns, secret_keys, trust_ssh_signer,
};
use freekraken_hosting::Account;
use freekraken_i18n::{t, t_with};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Window, div, px,
};

use crate::Workspace;

/// Claves para firmar que hay en el equipo.
fn available_keys(format: SigningFormat, program: Option<&str>) -> Result<Vec<SigningKey>, String> {
    if format == SigningFormat::Ssh {
        return Ok(
            freekraken_hosting::list_ssh_keys(&crate::ssh_keys::ssh_dir())
                .into_iter()
                .map(|key| SigningKey {
                    id: format!("{}.pub", key.path.display()),
                    label: format!("{} {}", key.file_name(), key.comment),
                })
                .collect(),
        );
    }
    secret_keys(format, program).map_err(|err| err.to_string())
}

pub(crate) struct SigningForm {
    git: GitCli,
    scope: SigningScope,
    format: SigningFormat,
    sign_commits: Option<bool>,
    sign_tags: Option<bool>,
    key: Entity<InputState>,
    program: Entity<InputState>,
    allowed_signers: Entity<InputState>,
    keys: Vec<SigningKey>,
    /// Nombre y email de git, para la clave nueva.
    identity: (String, String),
    status: Option<String>,
    busy: bool,
}

impl SigningForm {
    fn new(git: GitCli, scope: SigningScope, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = git.signing_config(scope);
        // En el repo, sin valor propio, vale lo global.
        let format = config
            .format
            .or_else(|| git.signing_config(SigningScope::Global).format)
            .unwrap_or_default();
        let mut input = |value: Option<String>, placeholder: String| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value.unwrap_or_default())
            })
        };
        let key = input(config.key, t("signing.key_placeholder"));
        let program = input(config.program, format.default_program().to_owned());
        let allowed_signers = input(config.allowed_signers, t("signing.allowed_placeholder"));
        let identity = (
            git.config_get("user.name").unwrap_or_default(),
            git.config_get("user.email").unwrap_or_default(),
        );
        let mut form = Self {
            git,
            scope,
            format,
            sign_commits: config.sign_commits,
            sign_tags: config.sign_tags,
            key,
            program,
            allowed_signers,
            keys: Vec::new(),
            identity,
            status: None,
            busy: false,
        };
        form.load_keys(cx);
        form
    }

    fn text(input: &Entity<InputState>, cx: &App) -> Option<String> {
        let value = input.read(cx).value().trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    fn load_keys(&mut self, cx: &mut Context<Self>) {
        let format = self.format;
        let program = Self::text(&self.program, cx);
        let task = cx.background_spawn(async move { available_keys(format, program.as_deref()) });
        cx.spawn(async move |this, cx| {
            let keys = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.format != format {
                    return;
                }
                match keys {
                    Ok(keys) => this.keys = keys,
                    Err(err) => {
                        this.keys.clear();
                        this.status = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_format(&mut self, format: SigningFormat, window: &mut Window, cx: &mut Context<Self>) {
        if self.format == format {
            return;
        }
        self.format = format;
        self.status = None;
        self.keys.clear();
        // La clave y el programa de un formato no sirven en otro.
        self.key
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.program.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_placeholder(format.default_program(), window, cx);
        });
        self.load_keys(cx);
        cx.notify();
    }

    fn generate(&mut self, cx: &mut Context<Self>) {
        let (name, email) = self.identity.clone();
        if name.is_empty() || email.is_empty() {
            self.status = Some(t("signing.need_identity"));
            cx.notify();
            return;
        }
        self.busy = true;
        self.status = Some(t("signing.generating"));
        let program = Self::text(&self.program, cx);
        let task =
            cx.background_spawn(async move { generate_gpg_key(program.as_deref(), &name, &email) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.status = Some(match result {
                    Ok(()) => t("signing.generated"),
                    Err(err) => err.to_string(),
                });
                this.load_keys(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Confía en la propia clave SSH: sin esto, git no puede decir si las
    /// firmas propias son válidas.
    fn trust_own_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let email = self.identity.1.clone();
        let Some(key) = Self::text(&self.key, cx).filter(|_| !email.is_empty()) else {
            self.status = Some(t("signing.need_key"));
            cx.notify();
            return;
        };
        let file = Self::text(&self.allowed_signers, cx).map_or_else(
            || {
                let home = crate::ssh_keys::ssh_dir();
                default_allowed_signers(home.parent().unwrap_or(&home))
            },
            std::path::PathBuf::from,
        );
        let result = std::fs::read_to_string(&key)
            .and_then(|public| trust_ssh_signer(&file, &email, &public));
        self.status = Some(match result {
            Ok(_) => {
                let path = file.display().to_string();
                self.allowed_signers
                    .update(cx, |input, cx| input.set_value(path.clone(), window, cx));
                t_with("signing.trusted", &[("path", &path)])
            }
            Err(err) => err.to_string(),
        });
        cx.notify();
    }

    fn config(&self, cx: &App) -> SigningConfig {
        let key = Self::text(&self.key, cx);
        let program = Self::text(&self.program, cx);
        // Sin nada que firme, no hace falta fijar el formato.
        let touched = key.is_some()
            || program.is_some()
            || self.sign_commits.is_some()
            || self.sign_tags.is_some();
        SigningConfig {
            format: touched.then_some(self.format),
            key,
            sign_commits: self.sign_commits,
            sign_tags: self.sign_tags,
            program,
            allowed_signers: Self::text(&self.allowed_signers, cx),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.git.set_signing_config(self.scope, &self.config(cx)) {
            Ok(()) => {
                crate::view::notify_info(window, t("signing.saved"), cx);
                window.close_dialog(cx);
            }
            Err(err) => {
                self.status = Some(err.to_string());
                cx.notify();
            }
        }
    }

    /// Elige entre «sin valor» (lo global o lo de git), sí y no.
    fn choice(
        &self,
        id: &'static str,
        value: Option<bool>,
        set: fn(&mut Self, Option<bool>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let unset = match self.scope {
            SigningScope::Global => "signing.default",
            SigningScope::Local => "signing.inherit",
        };
        let label = move |value: Option<bool>| {
            t(match value {
                None => unset,
                Some(true) => "signing.yes",
                Some(false) => "signing.no",
            })
        };
        let view = cx.entity();
        Button::new(id)
            .small()
            .outline()
            .label(label(value))
            .dropdown_menu(move |menu, _, _| {
                [None, Some(true), Some(false)]
                    .into_iter()
                    .fold(menu, |menu, option| {
                        let view = view.clone();
                        menu.item(
                            PopupMenuItem::new(label(option))
                                .checked(option == value)
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |this, cx| {
                                        set(this, option);
                                        cx.notify();
                                    });
                                }),
                        )
                    })
            })
    }
}

impl Render for SigningForm {
    #[allow(clippy::too_many_lines, reason = "render declarativo del diálogo")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let label = |key: &str| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t(key))
        };
        let view = cx.entity();
        let keys = self.keys.clone();
        let ssh = self.format == SigningFormat::Ssh;
        v_flex()
            .gap_3()
            .text_sm()
            .child(
                h_flex()
                    .gap_1()
                    .children(SigningFormat::ALL.into_iter().map(|format| {
                        let name = match format {
                            SigningFormat::OpenPgp => "GPG",
                            SigningFormat::Ssh => "SSH",
                            SigningFormat::X509 => "X.509",
                        };
                        Button::new(format.key())
                            .small()
                            .label(name)
                            .selected(format == self.format)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_format(format, window, cx);
                            }))
                    })),
            )
            .child(
                v_flex().gap_1().child(label("signing.key")).child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.key).small()))
                        .child(
                            Button::new("signing-keys")
                                .small()
                                .outline()
                                .label(t("signing.choose"))
                                .disabled(keys.is_empty())
                                .dropdown_menu(move |menu, _, _| {
                                    keys.iter().fold(menu, |menu, key| {
                                        let (view, id) = (view.clone(), key.id.clone());
                                        let end: String = {
                                            let skip = key.id.chars().count().saturating_sub(16);
                                            key.id.chars().skip(skip).collect()
                                        };
                                        let text = if key.label.trim().is_empty() {
                                            key.id.clone()
                                        } else {
                                            format!("{} · …{end}", key.label.trim())
                                        };
                                        menu.item(PopupMenuItem::new(text).on_click(
                                            move |_, window, cx| {
                                                let id = id.clone();
                                                view.update(cx, |this, cx| {
                                                    this.key.update(cx, |input, cx| {
                                                        input.set_value(id, window, cx);
                                                    });
                                                });
                                            },
                                        ))
                                    })
                                }),
                        )
                        .when(self.format == SigningFormat::OpenPgp, |row| {
                            row.child(
                                Button::new("signing-generate")
                                    .small()
                                    .outline()
                                    .label(t("signing.generate"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.generate(cx))),
                            )
                        }),
                ),
            )
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(label("signing.commits"))
                            .child(self.choice(
                                "signing-commits",
                                self.sign_commits,
                                |this, v| this.sign_commits = v,
                                cx,
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(label("signing.tags"))
                            .child(self.choice(
                                "signing-tags",
                                self.sign_tags,
                                |this, v| this.sign_tags = v,
                                cx,
                            )),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("signing.program"))
                    .child(Input::new(&self.program).small()),
            )
            .when(ssh, |this| {
                this.child(
                    v_flex().gap_1().child(label("signing.allowed")).child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .child(Input::new(&self.allowed_signers).small()),
                            )
                            .child(
                                Button::new("signing-trust")
                                    .small()
                                    .outline()
                                    .label(t("signing.trust_own"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.trust_own_key(window, cx);
                                    })),
                            ),
                    ),
                )
            })
            .when_some(self.status.clone(), |this, status| {
                this.child(div().whitespace_normal().child(status))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("signing-cancel")
                            .label(t("wip.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("signing-save")
                            .primary()
                            .label(t("repo_settings.save"))
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

impl Workspace {
    /// Diálogo de la firma: la de todos los repos o la del activo.
    pub(crate) fn open_signing(
        &mut self,
        scope: SigningScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let git = match scope {
            SigningScope::Global => self.base_git_cli(),
            SigningScope::Local => self.git_for_config(cx),
        };
        let form = cx.new(|cx| SigningForm::new(git, scope, window, cx));
        let title = t(match scope {
            SigningScope::Global => "signing.title",
            SigningScope::Local => "signing.title_repo",
        });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(580.)).child(form.clone())
        });
    }

    /// Archivo de git con la identidad de `account`.
    fn identity_file(&self, account: &Account) -> std::path::PathBuf {
        self.services
            .paths
            .config_dir
            .join("identidades")
            .join(format!(
                "{}-{}.gitconfig",
                file_part(&account.host),
                file_part(&account.username)
            ))
    }

    /// Quita la identidad de una cuenta, si tiene.
    pub(crate) fn forget_account_identity(&self, account: &Account) {
        let file = self.identity_file(account);
        if file.exists()
            && let Err(err) = self.base_git_cli().set_account_identity(&file, &[], None)
        {
            tracing::warn!(%err, "no se pudo quitar la identidad de la cuenta");
        }
    }

    /// Nombre y email con los que se commitea en los repos de una cuenta.
    /// Vacíos: se quita y vuelve a valer la global.
    pub(crate) fn prompt_account_identity(
        &mut self,
        account: &Account,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.base_git_cli();
        let file = self.identity_file(account);
        let current = git.account_identity(&file).unwrap_or_default();
        // Con dos cuentas en el mismo servidor, cada una vale solo para los
        // repos de su dueño.
        let shared = self
            .hosting
            .accounts
            .iter()
            .filter(|(_, a)| a.host == account.host)
            .count()
            > 1;
        let patterns = remote_patterns(&account.host, shared.then_some(account.username.as_str()));
        let place = if shared {
            format!("{}/{}", account.host, account.username)
        } else {
            account.host.clone()
        };
        self.prompt_fields(
            t_with("accounts.identity_title", &[("place", &place)]),
            vec![
                (t("accounts.identity_name"), current.name),
                (t("accounts.identity_email"), current.email),
            ],
            Rc::new(move |_, values, window, cx| {
                let mut values = values.into_iter().map(|v| v.trim().to_owned());
                let identity = AccountIdentity {
                    name: values.next().unwrap_or_default(),
                    email: values.next().unwrap_or_default(),
                };
                let identity =
                    (!identity.name.is_empty() || !identity.email.is_empty()).then_some(identity);
                match git.set_account_identity(&file, &patterns, identity.as_ref()) {
                    Ok(()) => crate::view::notify_info(
                        window,
                        t(if identity.is_some() {
                            "accounts.identity_saved"
                        } else {
                            "accounts.identity_removed"
                        }),
                        cx,
                    ),
                    Err(err) => crate::view::notify_error(window, err.to_string(), cx),
                }
            }),
            window,
            cx,
        );
    }
}

/// Texto que vale como parte del nombre de un archivo.
fn file_part(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}
