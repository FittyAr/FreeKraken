//! Espacios de trabajo locales: los grupos del gestor de repos con acciones
//! sobre todos sus repos a la vez (abrirlos, fetch o pull).
//!
//! Fetch y pull corren uno tras otro en segundo plano con el `git` de la app
//! (askpass incluido), estén o no abiertos; al terminar se recargan las
//! pestañas afectadas y el resumen va al Activity Log.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use freekraken_i18n::{t, t_with};
use freekraken_telemetry::ACTIVITY_TARGET;
use gpui::{AppContext as _, Context, Window};

use crate::Workspace;

/// Qué hacer con todos los repos de un grupo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Open,
    Fetch,
    Pull,
}

/// Acción en lote en curso.
#[derive(Debug, Clone)]
pub(crate) struct BulkJob {
    pub group: String,
    pub action: BulkAction,
    pub done: usize,
    pub total: usize,
    pub failures: Vec<(String, String)>,
}

/// Resultado de la última acción en lote (para la interfaz y los tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkSummary {
    pub group: String,
    pub action: BulkAction,
    pub succeeded: usize,
    /// Nombre del repo y error.
    pub failed: Vec<(String, String)>,
}

impl Workspace {
    /// Repos (presentes en disco) de un grupo: nombre visible y ruta.
    fn group_repos(&self, group: &str) -> Vec<(String, PathBuf)> {
        self.home
            .repos
            .iter()
            .filter(|r| r.group_name.as_deref() == Some(group) && !r.missing)
            .map(|r| (r.display_name().to_owned(), PathBuf::from(&r.path)))
            .collect()
    }

    /// Hay una acción en lote en curso sobre `group`.
    pub fn bulk_progress(&self, group: &str) -> Option<(BulkAction, usize, usize)> {
        self.bulk
            .as_ref()
            .filter(|job| job.group == group)
            .map(|job| (job.action, job.done, job.total))
    }

    pub fn last_bulk(&self) -> Option<&BulkSummary> {
        self.last_bulk.as_ref()
    }

    /// Ejecuta `action` sobre todos los repos de `group`.
    pub fn run_bulk(
        &mut self,
        group: &str,
        action: BulkAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bulk.is_some() {
            return;
        }
        let repos = self.group_repos(group);
        if repos.is_empty() {
            return;
        }
        if action == BulkAction::Open {
            self.home.open = false;
            self.open_paths(
                repos.into_iter().map(|(_, path)| path).collect(),
                window,
                cx,
            );
            return;
        }
        let label = action_label(action);
        tracing::info!(
            target: ACTIVITY_TARGET,
            "{}",
            t_with(
                "bulk.started",
                &[("action", &label), ("group", group), ("count", &repos.len().to_string())]
            )
        );
        self.bulk = Some(BulkJob {
            group: group.to_owned(),
            action,
            done: 0,
            total: repos.len(),
            failures: Vec::new(),
        });
        let mode = crate::git_actions::pull_mode(self.settings.git.pull);
        let jobs: Vec<_> = repos
            .into_iter()
            .map(|(name, path)| (name, self.base_git(&path), path))
            .collect();
        cx.spawn_in(window, async move |this, cx| {
            let mut touched = Vec::new();
            for (name, git, path) in jobs {
                let result = cx
                    .background_spawn(async move {
                        let cancel = AtomicBool::new(false);
                        let mut quiet = |_| {};
                        match action {
                            BulkAction::Pull => git.pull(mode, &cancel, &mut quiet),
                            _ => git.fetch(None, true, &cancel, &mut quiet),
                        }
                    })
                    .await;
                touched.push(path);
                let alive = this.update(cx, |this, cx| {
                    if let Some(job) = &mut this.bulk {
                        job.done += 1;
                        if let Err(err) = result {
                            let message = err.to_string();
                            tracing::warn!(target: ACTIVITY_TARGET, "{name}: {message}");
                            job.failures.push((name, message));
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_bulk(&touched, window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_bulk(&mut self, touched: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.bulk.take() else { return };
        // Las pestañas abiertas de esos repos ven las ramas nuevas.
        let touched: Vec<_> = touched
            .iter()
            .filter_map(|p| std::fs::canonicalize(p).ok())
            .collect();
        for tab in &self.tabs {
            let path = std::fs::canonicalize(tab.repo.read(cx).path()).ok();
            if path.is_some_and(|p| touched.contains(&p)) {
                tab.repo
                    .update(cx, freekraken_repo_state::Repository::reload);
            }
        }
        let succeeded = job.total - job.failures.len();
        let label = action_label(job.action);
        let summary = t_with(
            "bulk.finished",
            &[
                ("action", &label),
                ("group", &job.group),
                ("ok", &succeeded.to_string()),
                ("failed", &job.failures.len().to_string()),
            ],
        );
        tracing::info!(target: ACTIVITY_TARGET, "{summary}");
        if !job.failures.is_empty() {
            let detail: Vec<String> = job
                .failures
                .iter()
                .map(|(name, err)| format!("{name}: {}", err.lines().next().unwrap_or_default()))
                .collect();
            crate::view::notify_error(window, format!("{summary}\n{}", detail.join("\n")), cx);
        }
        self.last_bulk = Some(BulkSummary {
            group: job.group,
            action: job.action,
            succeeded,
            failed: job.failures,
        });
        cx.notify();
    }
}

fn action_label(action: BulkAction) -> String {
    match action {
        BulkAction::Open => t("bulk.open"),
        BulkAction::Fetch => t("bulk.fetch"),
        BulkAction::Pull => t("bulk.pull"),
    }
}
