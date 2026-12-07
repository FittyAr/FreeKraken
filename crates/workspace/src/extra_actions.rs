//! Acciones de la Fase 5 (perfiles e IA) registradas en la vista raíz.

use gpui::{Context, Div, InteractiveElement as _, Stateful};

use crate::Workspace;
use crate::actions::{
    AiResolveConflict, AiStashChanges, ComposeCommits, ExplainBranch, ExplainRange,
    ExplainWorkingChanges, RunGc, SwitchProfile,
};

/// Añade los manejadores de las acciones a la raíz del workspace.
pub(crate) fn register(el: Stateful<Div>, cx: &mut Context<Workspace>) -> Stateful<Div> {
    el.on_action(cx.listener(|this, _: &SwitchProfile, window, cx| {
        this.open_profile_picker(window, cx);
    }))
    .on_action(cx.listener(|this, _: &ExplainRange, window, cx| {
        this.explain_compared_range(window, cx);
    }))
    .on_action(cx.listener(|this, _: &AiStashChanges, window, cx| {
        this.ai_stash(window, cx);
    }))
    .on_action(cx.listener(|this, _: &ComposeCommits, window, cx| {
        this.ai_compose(window, cx);
    }))
    .on_action(cx.listener(|this, _: &AiResolveConflict, window, cx| {
        this.ai_resolve_conflict(window, cx);
    }))
    .on_action(cx.listener(|this, _: &ExplainWorkingChanges, window, cx| {
        this.run_ai(crate::ai::AiAction::ExplainWorkingChanges, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ExplainBranch, window, cx| {
        this.run_ai(crate::ai::AiAction::ExplainBranch, window, cx);
    }))
    .on_action(cx.listener(|this, _: &RunGc, _, cx| this.run_gc(cx)))
}
