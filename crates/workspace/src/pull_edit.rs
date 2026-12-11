//! Edición de un pull request (PR-03): título, descripción, rama destino,
//! revisores, asignados, etiquetas y borrador. Solo se manda lo que cambió.

use freekraken_hosting::{ProviderKind, PullRequest, PullUpdate};
use freekraken_i18n::t;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState, Textarea, TextareaState};
use gpui::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Window, div, px,
};

use crate::Workspace;
use crate::pulls::split_list;

pub(crate) struct PullEditForm {
    kind: ProviderKind,
    original: PullRequest,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    target: Entity<InputState>,
    reviewers: Entity<InputState>,
    assignees: Entity<InputState>,
    labels: Entity<InputState>,
    draft: bool,
}

impl PullEditForm {
    fn new(
        kind: ProviderKind,
        original: &PullRequest,
        pr: &PullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input =
            |value: String| cx.new(|cx| InputState::new(window, cx).default_value(value));
        let title = input(pr.title.clone());
        let target = input(pr.target_branch.clone());
        let reviewers = input(pr.reviewers.join(", "));
        let assignees = input(pr.assignees.join(", "));
        let labels = input(pr.labels.join(", "));
        let body = cx.new(|cx| TextareaState::new(window, cx).auto_grow(6, 16));
        let text = pr.body.clone();
        body.update(cx, |input, cx| input.set_value(text, window, cx));
        let handle = gpui::Focusable::focus_handle(title.read(cx), cx);
        window.focus(&handle, cx);
        Self {
            kind,
            original: original.clone(),
            title,
            body,
            target,
            reviewers,
            assignees,
            labels,
            draft: pr.draft,
        }
    }

    /// El PR como quedaría; `None` si falta el título o la rama destino.
    fn build(&self, cx: &App) -> Option<PullRequest> {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let (title, target) = (text(&self.title), text(&self.target));
        if title.is_empty() || target.is_empty() {
            return None;
        }
        Some(PullRequest {
            title,
            body: self.body.read(cx).value().trim().to_owned(),
            target_branch: target,
            reviewers: split_list(&text(&self.reviewers)),
            assignees: split_list(&text(&self.assignees)),
            labels: split_list(&text(&self.labels)),
            draft: self.draft,
            ..self.original.clone()
        })
    }
}

/// Lo que cambia de `old` a `new`. Lo que no se tocó no se manda: pisaría
/// lo que otra persona haya cambiado entre tanto en la web.
pub(crate) fn changes(old: &PullRequest, new: &PullRequest) -> PullUpdate {
    fn changed<T: PartialEq + Clone>(old: &T, new: &T) -> Option<T> {
        (old != new).then(|| new.clone())
    }
    // El formulario recorta los extremos, y la web guarda saltos CRLF.
    let plain = |text: &str| text.replace("\r\n", "\n").trim().to_owned();
    PullUpdate {
        title: changed(&plain(&old.title), &plain(&new.title)),
        body: changed(&plain(&old.body), &plain(&new.body)),
        open: None,
        target_branch: changed(&old.target_branch, &new.target_branch),
        draft: changed(&old.draft, &new.draft),
        reviewers: changed(&old.reviewers, &new.reviewers),
        assignees: changed(&old.assignees, &new.assignees),
        labels: changed(&old.labels, &new.labels),
    }
}

impl Render for PullEditForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let field = |key: &str, input: &Entity<InputState>| {
            v_flex()
                .flex_1()
                .gap_1()
                .child(div().text_xs().text_color(muted).child(t(key)))
                .child(Input::new(input))
        };
        v_flex()
            .gap_2()
            .child(Input::new(&self.title))
            .child(Textarea::new(&self.body))
            .child(field("pulls.target", &self.target))
            .child(
                h_flex()
                    .gap_2()
                    .child(field("pulls.reviewers", &self.reviewers))
                    .when(self.kind.pulls_have_assignees(), |this| {
                        this.child(field("pulls.assignees", &self.assignees))
                    }),
            )
            .when(self.kind.pulls_have_labels(), |this| {
                this.child(field("pulls.labels", &self.labels))
            })
            .child(
                Checkbox::new("pull-edit-draft")
                    .label(t("pulls.draft_state"))
                    .checked(self.draft)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.draft = *checked;
                        cx.notify();
                    })),
            )
    }
}

impl Workspace {
    /// Formulario para editar `pr`. `prefill` devuelve lo escrito si el
    /// proveedor rechazó el envío.
    pub(crate) fn open_pull_edit(
        &mut self,
        pr: &PullRequest,
        prefill: Option<&PullRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let Some(kind) = self.active_hosting().map(|h| h.repo.kind) else {
            return;
        };
        let form = cx.new(|cx| PullEditForm::new(kind, pr, prefill.unwrap_or(pr), window, cx));
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let submit = {
                let (this, form) = (this.clone(), form.clone());
                Button::new("pull-edit-submit")
                    .primary()
                    .label(t("issues.save"))
                    .on_click(move |_, window, cx| {
                        let form = form.read(cx);
                        let Some(new) = form.build(cx) else {
                            return;
                        };
                        let old = form.original.clone();
                        window.close_dialog(cx);
                        let _ = this.update(cx, |this, cx| {
                            this.save_pull(old, new, window, cx);
                        });
                    })
            };
            dialog
                .title(t("pulls.edit_title"))
                .w(px(640.))
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("pull-edit-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(submit),
                )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_hosting::PrState;

    #[test]
    fn only_the_changes_are_sent() {
        let old = PullRequest {
            number: 1,
            title: "t".into(),
            body: "b\r\nc\n".into(),
            state: PrState::Open,
            draft: true,
            author: "ana".into(),
            source_branch: "x".into(),
            target_branch: "main".into(),
            from_fork: false,
            source_clone_url: None,
            web_url: String::new(),
            updated: 0,
            labels: vec!["ui".into()],
            reviewers: vec!["eva".into()],
            assignees: Vec::new(),
            author_avatar: None,
        };
        let new = PullRequest {
            draft: false,
            reviewers: Vec::new(),
            // Como lo devuelve el formulario.
            body: "b\nc".into(),
            ..old.clone()
        };
        let update = changes(&old, &new);
        assert_eq!((update.title, update.body), (None, None));
        assert_eq!(update.draft, Some(false));
        assert_eq!(update.reviewers, Some(Vec::new()));
        assert_eq!(
            (update.target_branch, update.assignees, update.labels),
            (None, None, None)
        );
    }
}
