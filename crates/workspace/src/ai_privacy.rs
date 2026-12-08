//! Privacidad del asistente de IA (AI-07): vista previa de lo que se envía
//! (con los secretos ya tapados) y registro de uso local.

use std::cell::RefCell;
use std::rc::Rc;

use freekraken_ai::Config;
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::Repository;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Entity, InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};

use crate::Workspace;
use crate::ai::{AiAction, Prepared};

/// Caracteres de la petición que se muestran en la vista previa (el resto
/// se envía igual; se avisa de cuántos faltan).
const PREVIEW_CHARS: usize = 20_000;

/// Días que resume el registro de uso.
const USAGE_DAYS: i64 = 30;

/// Petición en espera de que el usuario la confirme.
struct Pending {
    action: AiAction,
    repo: Entity<Repository>,
    config: Config,
    key: Option<String>,
    prepared: Prepared,
}

/// Texto de la vista previa: las instrucciones y el contenido, recortado a
/// [`PREVIEW_CHARS`], y cuántos caracteres quedan fuera.
pub(crate) fn preview_text(request: &freekraken_ai::Request) -> (String, usize) {
    let full = format!(
        "── system ──\n{}\n\n── user ──\n{}",
        request.system, request.user
    );
    let total = full.chars().count();
    if total <= PREVIEW_CHARS {
        (full, 0)
    } else {
        (
            full.chars().take(PREVIEW_CHARS).collect(),
            total - PREVIEW_CHARS,
        )
    }
}

/// Tamaño legible (KB con un decimal).
fn kilobytes(bytes: i64) -> String {
    #[allow(clippy::cast_precision_loss, reason = "solo para mostrar")]
    let kb = bytes as f64 / 1024.0;
    format!("{kb:.1}")
}

impl Workspace {
    /// Muestra lo que se va a enviar y espera la confirmación.
    #[allow(clippy::too_many_arguments, reason = "estado de una petición")]
    pub(crate) fn preview_ai(
        &mut self,
        action: AiAction,
        repo: Entity<Repository>,
        config: Config,
        key: Option<String>,
        prepared: Prepared,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let (text, hidden) = preview_text(&prepared.request);
        let summary = t_with(
            "ai.preview_summary",
            &[
                ("provider", &crate::ai::destination(&self.settings.ai)),
                ("model", &config.model),
                (
                    "size",
                    &kilobytes(i64::try_from(prepared.request.size()).unwrap_or(i64::MAX)),
                ),
            ],
        );
        let redacted = t_count("ai.preview_redacted", prepared.redacted_count(), &[]);
        let pending = Rc::new(RefCell::new(Some(Pending {
            action,
            repo,
            config,
            key,
            prepared,
        })));
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let theme = cx.theme();
            let send = {
                let (this, pending) = (this.clone(), pending.clone());
                Button::new("ai-preview-send")
                    .primary()
                    .label(t("ai.preview_send"))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let Some(p) = pending.borrow_mut().take() else {
                            return;
                        };
                        let _ = this.update(cx, |this, cx| {
                            this.send_ai(p.action, p.repo, p.config, p.key, p.prepared, window, cx);
                        });
                    })
            };
            dialog
                .title(t("ai.preview_title"))
                .w(px(720.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().whitespace_normal().child(summary.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(redacted.clone()),
                        )
                        .child(
                            div()
                                .id("ai-preview-text")
                                .max_h(px(420.))
                                .overflow_y_scroll()
                                .p_2()
                                .rounded(theme.radius)
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.secondary)
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .whitespace_normal()
                                .child(text.clone()),
                        )
                        .when(hidden > 0, |this| {
                            this.child(div().text_xs().child(t_count(
                                "ai.preview_more",
                                hidden,
                                &[],
                            )))
                        }),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("ai-preview-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(send),
                )
        });
    }

    /// Registro de uso de la IA: totales de los últimos días y las últimas
    /// peticiones, sin contenido.
    #[allow(clippy::too_many_lines, reason = "el diálogo se monta de una vez")]
    pub(crate) fn show_ai_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let db = self.services.db.clone();
        let since = freekraken_db::now_ms() - USAGE_DAYS * 86_400_000;
        let totals = freekraken_db::ai_usage::totals_since(&db, since).unwrap_or_default();
        let latest = freekraken_db::ai_usage::latest(&db, 20).unwrap_or_default();
        let summary = t_with(
            "ai.usage_summary",
            &[
                ("days", &USAGE_DAYS.to_string()),
                ("requests", &totals.requests.to_string()),
                ("failed", &totals.failed.to_string()),
                ("sent", &kilobytes(totals.sent_bytes)),
                ("received", &kilobytes(totals.received_bytes)),
                ("redacted", &totals.redacted.to_string()),
            ],
        );
        let rows: Vec<String> = latest
            .iter()
            .map(|u| {
                let when = jiff::Timestamp::from_millisecond(u.at_ms).map_or_default(|ts| {
                    ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                        .strftime("%Y-%m-%d %H:%M")
                        .to_string()
                });
                let status = if u.ok { "✓" } else { "✗" };
                format!(
                    "{when}  {status}  {}  {} / {}  ↑{} KB ↓{} KB",
                    t(&format!("ai.feature_{}", u.feature)),
                    u.provider,
                    u.model,
                    kilobytes(u.sent_bytes),
                    kilobytes(u.received_bytes),
                )
            })
            .collect();
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let theme = cx.theme();
            let clear = {
                let this = this.clone();
                Button::new("ai-usage-clear")
                    .label(t("ai.usage_clear"))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = this.update(cx, |this, _| {
                            if let Err(err) = freekraken_db::ai_usage::clear(&this.services.db) {
                                tracing::warn!(%err, "no se pudo borrar el registro de uso");
                            }
                        });
                    })
            };
            let list = if rows.is_empty() {
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t("ai.usage_empty"))
            } else {
                div()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .children(rows.iter().map(|row| div().child(row.clone())))
            };
            dialog
                .title(t("ai.usage_title"))
                .w(px(640.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().whitespace_normal().child(summary.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .whitespace_normal()
                                .child(t("ai.usage_hint")),
                        )
                        .child(
                            div()
                                .id("ai-usage-list")
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .child(list),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(clear)
                        .child(div().flex_1())
                        .child(
                            Button::new("ai-usage-close")
                                .label(t("ai.close"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        ),
                )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_previews_are_cut_and_say_how_much_is_left() {
        let short = freekraken_ai::Request {
            system: "s".into(),
            user: "u".into(),
        };
        let (text, hidden) = preview_text(&short);
        assert!(text.contains("── user ──\nu"));
        assert_eq!(hidden, 0);
        let long = freekraken_ai::Request {
            system: String::new(),
            user: "x".repeat(PREVIEW_CHARS + 50),
        };
        let (text, hidden) = preview_text(&long);
        assert_eq!(text.chars().count(), PREVIEW_CHARS);
        assert!(hidden > 50);
    }
}
