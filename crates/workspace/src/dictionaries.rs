//! Descarga de diccionarios del corrector desde la app (COMMIT-04).
//!
//! La app no incluye diccionarios Hunspell. Este diálogo ofrece los de la
//! tabla de `freekraken_spell::download` (repositorio de diccionarios de
//! `LibreOffice`, fijado en un commit y con SHA-256): se elige uno, se ve
//! su licencia antes de descargar y se baja en segundo plano a la carpeta
//! `dictionaries` del perfil; al terminar, el corrector se recarga. Se abre
//! desde Preferencias › Git y desde el aviso de la caja de commit cuando
//! falta el diccionario de un idioma del corrector.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_i18n::{t, t_with};
use freekraken_spell::download::{self, DownloadError, Offered};
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::setting::SettingField;
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Task, WeakEntity, Window, div, px,
};

use crate::Workspace;

/// Nombre del diccionario para mostrar: el idioma y su código.
fn display_name(dict: &Offered) -> String {
    format!(
        "{} ({})",
        t(&format!("dictionaries.lang.{}", dict.id)),
        dict.id
    )
}

/// Megabytes con un decimal.
fn megabytes(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss, reason = "solo se muestra con un decimal")]
    let mb = bytes as f64 / 1_000_000.0;
    format!("{mb:.1} MB")
}

/// Mensaje para el usuario de un fallo de descarga.
fn error_message(err: &DownloadError) -> String {
    match err {
        DownloadError::Offline(_) => t("dictionaries.error_offline"),
        DownloadError::Status(code) => {
            t_with("dictionaries.error_status", &[("code", &code.to_string())])
        }
        DownloadError::Integrity(file) => t_with("dictionaries.error_integrity", &[("file", file)]),
        DownloadError::Cancelled => t("dictionaries.cancelled"),
        DownloadError::Io(io) => t_with("dictionaries.error_io", &[("error", &io.to_string())]),
        DownloadError::Other(other) => t_with("dictionaries.error_other", &[("error", other)]),
    }
}

/// Descarga en curso.
struct Job {
    cancel: Arc<AtomicBool>,
    done: u64,
    total: u64,
    _task: Task<()>,
}

/// Diálogo de descarga.
pub(crate) struct DictionaryDownload {
    workspace: WeakEntity<Workspace>,
    dir: PathBuf,
    selected: &'static Offered,
    job: Option<Job>,
    /// Resultado de la última descarga: (correcta, mensaje).
    status: Option<(bool, String)>,
}

impl DictionaryDownload {
    fn select(&mut self, dict: &'static Offered, cx: &mut Context<Self>) {
        if self.job.is_none() {
            self.selected = dict;
            self.status = None;
            cx.notify();
        }
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.job.is_some() {
            return;
        }
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let base = download::default_base_url();
        let plan = workspace.read(cx).proxy_plan(&base);
        let dict = self.selected;
        let dir = self.dir.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<(u64, u64)>();
        tracing::info!(
            target: ACTIVITY_TARGET,
            "{}",
            t_with("dictionaries.started", &[("name", &display_name(dict))])
        );
        let task = cx.background_spawn({
            let cancel = cancel.clone();
            async move {
                let proxy = plan.resolve();
                let mut last_percent = u64::MAX;
                download::download(
                    dict,
                    &base,
                    &dir,
                    proxy.as_deref(),
                    &cancel,
                    &mut |done, total| {
                        // Un aviso por punto porcentual, no por bloque leído.
                        let percent = done * 100 / total.max(1);
                        if percent != last_percent {
                            last_percent = percent;
                            let _ = tx.unbounded_send((done, total));
                        }
                    },
                )
            }
        });
        let job_task = cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            while let Some((done, total)) = rx.next().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(job) = &mut this.job {
                        job.done = done;
                        job.total = total;
                        cx.notify();
                    }
                });
            }
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.job = None;
                match result {
                    Ok(_) => {
                        let message =
                            t_with("dictionaries.installed", &[("name", &display_name(dict))]);
                        tracing::info!(target: ACTIVITY_TARGET, "{message}");
                        this.status = Some((true, message));
                        let _ = this.workspace.update(cx, |ws, cx| ws.dictionary_installed(dict, cx));
                    }
                    Err(err) => {
                        tracing::warn!(target: ACTIVITY_TARGET, %err, "no se pudo descargar el diccionario");
                        this.status = Some((false, error_message(&err)));
                    }
                }
                cx.notify();
            });
        });
        self.status = None;
        self.job = Some(Job {
            cancel,
            done: 0,
            total: dict.size(),
            _task: job_task,
        });
        cx.notify();
    }

    fn cancel(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Render for DictionaryDownload {
    #[allow(clippy::too_many_lines, reason = "render declarativo del diálogo")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let dict = self.selected;
        let installed = dict.installed_in(&self.dir);
        let busy = self.job.is_some();
        let view = cx.entity();
        let selected_id = dict.id;
        let picker = Button::new("dict-pick")
            .outline()
            .small()
            .label(display_name(dict))
            .dropdown_caret(true)
            .disabled(busy)
            .dropdown_menu(move |menu, _, _| {
                download::OFFERED.iter().fold(menu, |menu, offered| {
                    let view = view.clone();
                    menu.item(
                        PopupMenuItem::new(format!(
                            "{} · {}",
                            display_name(offered),
                            megabytes(offered.size())
                        ))
                        .checked(offered.id == selected_id)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| this.select(offered, cx));
                        }),
                    )
                })
            });
        let license_url = dict.license_url();
        let license = v_flex()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .text_sm()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(t("dictionaries.license")),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .child(dict.license),
                    ),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(t(
                if dict.permissive {
                    "dictionaries.license_permissive"
                } else {
                    "dictionaries.license_copyleft"
                },
            )))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("dictionaries.license_not_ours")),
            )
            .child(
                h_flex().child(
                    Button::new("dict-license")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ExternalLink))
                        .label(t("dictionaries.license_open"))
                        .on_click(move |_, _, cx| cx.open_url(&license_url)),
                ),
            );
        let progress = self.job.as_ref().map(|job| {
            #[allow(clippy::cast_precision_loss, reason = "porcentaje de una barra")]
            let percent = (job.done as f32 / job.total.max(1) as f32 * 100.0).min(100.0);
            h_flex()
                .gap_2()
                .text_xs()
                .child(
                    gpui::component::progress::Progress::new("dict-progress")
                        .flex_1()
                        .value(percent),
                )
                .child(format!(
                    "{} / {}",
                    megabytes(job.done),
                    megabytes(job.total)
                ))
        });
        let status = self.status.clone().map(|(ok, message)| {
            div()
                .text_sm()
                .text_color(if ok { theme.success } else { theme.danger })
                .child(message)
        });
        v_flex()
            .debug_selector(|| "dictionary-download".into())
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t_with(
                        "dictionaries.intro",
                        &[("path", &self.dir.display().to_string())],
                    )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(picker)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(megabytes(dict.size())),
                    )
                    .when(installed, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.success)
                                .child(t("dictionaries.installed_mark")),
                        )
                    }),
            )
            .child(license)
            .children(progress)
            .children(status)
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .when(busy, |this| {
                        this.child(
                            Button::new("dict-cancel")
                                .ghost()
                                .small()
                                .label(t("dictionaries.cancel"))
                                .on_click(cx.listener(|this, _, _, _| this.cancel())),
                        )
                    })
                    .child(
                        Button::new("dict-download")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Download))
                            .label(t(if installed {
                                "dictionaries.download_again"
                            } else {
                                "dictionaries.download"
                            }))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    ),
            )
    }
}

impl Workspace {
    /// Diálogo para descargar diccionarios, con `preselect` elegido (o el
    /// del primer idioma que falta, o el de la interfaz).
    pub(crate) fn open_dictionary_download(
        &mut self,
        preselect: Option<&'static Offered>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let selected = preselect
            .or_else(|| {
                self.daily
                    .spell
                    .missing
                    .iter()
                    .find_map(|l| download::suggested_for(l))
            })
            .or_else(|| download::suggested_for(&freekraken_i18n::locale()))
            .or_else(|| download::OFFERED.first());
        let Some(selected) = selected else {
            return;
        };
        let workspace = cx.entity().downgrade();
        let form = cx.new(|_| DictionaryDownload {
            workspace,
            dir: self.services.paths.dictionaries_dir(),
            selected,
            job: None,
            status: None,
        });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("dictionaries.title"))
                .w(px(560.))
                .on_close({
                    let form = form.clone();
                    move |_, _, cx| form.update(cx, |form, _| form.cancel())
                })
                .child(form.clone())
        });
    }

    /// Tras descargar `dict`: si los idiomas del corrector no lo usarían, se
    /// añade a ellos; y el corrector se recarga.
    pub(crate) fn dictionary_installed(&mut self, dict: &'static Offered, cx: &mut Context<Self>) {
        let wanted = crate::spelling::languages(&self.settings.git);
        let file = freekraken_spell::DictionaryFile {
            language: dict.id.to_owned(),
            aff: PathBuf::new(),
            dic: PathBuf::new(),
        };
        let used = !freekraken_spell::pick(std::slice::from_ref(&file), &wanted).is_empty();
        self.daily.spell.notice_dismissed = false;
        if used {
            self.reload_speller(cx);
        } else {
            // Cambiar las preferencias ya recarga el corrector.
            self.update_settings(cx, move |s| {
                if s.git.spell_languages.is_empty() {
                    s.git.spell_languages = wanted;
                }
                s.git.spell_languages.push(dict.id.to_owned());
                s.git.spell_check = true;
            });
        }
        cx.notify();
    }

    /// Aviso bajo la caja de commit cuando el corrector está activado y
    /// falta el diccionario de alguno de sus idiomas que se puede
    /// descargar.
    pub(crate) fn render_dictionary_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let spell = &self.daily.spell;
        if !self.settings.git.spell_check || spell.notice_dismissed {
            return None;
        }
        let (language, suggestion) = spell
            .missing
            .iter()
            .find_map(|l| download::suggested_for(l).map(|d| (l.clone(), d)))?;
        let theme = cx.theme();
        Some(
            h_flex()
                .debug_selector(|| "wip-dictionary-notice".into())
                .gap_1()
                .flex_wrap()
                .text_xs()
                .child(
                    // Ancho completo para que el texto parta en líneas en
                    // lugar de cortarse en un panel estrecho.
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_color(theme.warning)
                        .child(t_with("dictionaries.notice", &[("language", &language)])),
                )
                .child(
                    Button::new("wip-dictionary-download")
                        .xsmall()
                        .ghost()
                        .icon(Icon::new(IconName::Download))
                        .label(t("dictionaries.notice_download"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_dictionary_download(Some(suggestion), window, cx);
                        })),
                )
                .child(
                    Button::new("wip-dictionary-dismiss")
                        .xsmall()
                        .ghost()
                        .icon(Icon::new(IconName::X))
                        .hint(t("dictionaries.notice_dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.daily.spell.notice_dismissed = true;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

/// Campo de Preferencias › Git: los diccionarios cargados y el botón para
/// descargar más.
pub(crate) fn dictionaries_field(ws: &Entity<Workspace>) -> SettingField<SharedString> {
    let ws = ws.clone();
    SettingField::render(move |_, _, cx| {
        let loaded = ws.read(cx).loaded_dictionaries();
        let text = if loaded.is_empty() {
            t("dictionaries.none_loaded")
        } else {
            t_with("dictionaries.loaded", &[("languages", &loaded.join(", "))])
        };
        let ws = ws.clone();
        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(text),
            )
            .child(
                Button::new("prefs-dictionaries")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::Download))
                    .label(t("dictionaries.open"))
                    .on_click(move |_, window, cx| {
                        ws.update(cx, |ws, cx| ws.open_dictionary_download(None, window, cx));
                    }),
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn every_offered_dictionary_has_a_name_and_errors_read_well() {
        for dict in download::OFFERED {
            let key = format!("dictionaries.lang.{}", dict.id);
            assert_ne!(t(&key), key, "falta el nombre de {}", dict.id);
        }
        assert_eq!(megabytes(1_550_000), "1.6 MB");
        assert!(error_message(&DownloadError::Status(404)).contains("404"));
        assert!(error_message(&DownloadError::Integrity("es_ES.dic".into())).contains("es_ES.dic"));
    }
}
