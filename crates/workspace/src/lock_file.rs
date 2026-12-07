//! Error por un archivo de bloqueo que quedó de otro git (ERR-01): se
//! explica qué pasó y se ofrece borrarlo y repetir la operación.

use std::path::PathBuf;

use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, Repository};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{WindowExt as _, h_flex, v_flex};
use gpui::{
    Context, Entity, InteractiveElement as _, ParentElement as _, Styled as _, Window, div,
};

use crate::Workspace;

impl Workspace {
    /// `op` falló porque existe `lock`: diálogo para borrarlo y reintentar.
    #[allow(clippy::unused_self, reason = "se llama como acción del Workspace")]
    pub(crate) fn offer_remove_lock(
        &mut self,
        lock: PathBuf,
        op: Operation,
        repo: Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        window.open_dialog(cx, move |dialog, _, _| {
            let (lock, op, repo) = (lock.clone(), op.clone(), repo.clone());
            let shown = lock.display().to_string();
            dialog
                .title(t("lock.title"))
                .w(gpui::px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t_with("lock.body", &[("path", &shown)]))
                        .child(t("lock.hint")),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("lock-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            div().debug_selector(|| "lock-remove".into()).child(
                                Button::new("lock-remove")
                                    .danger()
                                    .label(t("lock.remove"))
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        match std::fs::remove_file(&lock) {
                                            Ok(()) => {
                                                let op = op.clone();
                                                repo.update(cx, |repo, cx| repo.run(op, cx));
                                            }
                                            Err(err) => crate::view::notify_error(
                                                window,
                                                t_with(
                                                    "lock.remove_failed",
                                                    &[("error", &err.to_string())],
                                                ),
                                                cx,
                                            ),
                                        }
                                    }),
                            ),
                        ),
                )
        });
    }
}
