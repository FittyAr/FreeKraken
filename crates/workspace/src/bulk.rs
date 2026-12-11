//! Espacios de trabajo locales: los grupos del gestor de repos con acciones
//! sobre todos sus repos a la vez (abrirlos, fetch, pull, clonar varios en
//! el grupo, localizar los que se movieron y quitarlos del gestor), además de
//! renombrar y eliminar el grupo.
//!
//! Fetch y pull corren uno tras otro en segundo plano con el `git` de la app
//! (askpass incluido), estén o no abiertos; al terminar se recargan las
//! pestañas afectadas y el resumen va al Activity Log.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use freekraken_db::repositories;
use freekraken_i18n::{t, t_with};
use freekraken_telemetry::ACTIVITY_TARGET;
use gpui::{AppContext as _, Context, PathPromptOptions, Window};

use crate::Workspace;

/// Qué hacer con todos los repos de un grupo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Open,
    Fetch,
    Pull,
    Clone,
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
            .filter(|r| r.in_group(group) && !r.missing)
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
        // Clonar necesita las URLs: va por `run_bulk_clone`.
        if self.bulk.is_some() || action == BulkAction::Clone {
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
            freekraken_i18n::t_count("bulk.started", repos.len(), &[("action", &label), ("group", group)])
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

    /// Pide un nombre nuevo para el grupo.
    pub(crate) fn prompt_rename_group(
        &mut self,
        group: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_text(
            t("bulk.rename_title"),
            t("home.group_placeholder"),
            group.clone(),
            Rc::new(move |this, value, _, cx| {
                let (old, new) = (group.clone(), value.trim().to_owned());
                this.update_repo(move |db| repositories::rename_group(db, &old, &new), cx);
            }),
            window,
            cx,
        );
    }

    /// Confirma y borra el grupo (sus repos siguen en el gestor).
    pub(crate) fn confirm_delete_group(
        &mut self,
        group: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm(
            t("bulk.delete_group_title"),
            t_with("bulk.delete_group_body", &[("group", &group)]),
            t("bulk.delete_group_ok"),
            true,
            Rc::new(
                move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                    let group = group.clone();
                    this.update_repo(move |db| repositories::delete_group(db, &group), cx);
                },
            ),
            window,
            cx,
        );
    }

    /// Confirma y quita del gestor todos los repos del grupo (no los borra
    /// del disco).
    pub(crate) fn confirm_remove_group_repos(
        &mut self,
        group: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self
            .home
            .repos
            .iter()
            .filter(|r| r.in_group(&group))
            .count();
        self.confirm(
            t("bulk.remove_title"),
            freekraken_i18n::t_count("bulk.remove_body", count, &[("group", &group)]),
            t("bulk.remove_ok"),
            true,
            Rc::new(
                move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                    let group = group.clone();
                    this.update_repo(
                        move |db| repositories::remove_group_repos(db, &group).map(|_| ()),
                        cx,
                    );
                },
            ),
            window,
            cx,
        );
    }

    /// Pide una carpeta y busca en ella (y en sus subcarpetas directas) los
    /// repos del grupo que ya no están donde estaban, por el nombre de su
    /// carpeta.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "misma firma que las demás acciones del menú del grupo"
    )]
    pub(crate) fn locate_group(
        &mut self,
        group: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let missing: Vec<(i32, PathBuf)> = self
            .home
            .repos
            .iter()
            .filter(|r| r.in_group(&group) && r.missing)
            .map(|r| (r.id, PathBuf::from(&r.path)))
            .collect();
        if missing.is_empty() {
            crate::view::notify_info(window, t("bulk.locate_none_missing"), cx);
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("bulk.locate_prompt").into()),
        });
        let db = self.services.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = freekraken_ui::picked(paths, cx).await else {
                return;
            };
            let Some(root) = paths.into_iter().next() else {
                return;
            };
            let total = missing.len();
            let found = cx
                .background_spawn(async move {
                    let mut found = 0;
                    for (id, old) in missing {
                        let Some(name) = old.file_name() else {
                            continue;
                        };
                        if let Some(path) = locate_in(&root, name) {
                            let path = crate::tabs::normalize(&path);
                            match repositories::set_path(&db, id, &path) {
                                Ok(()) => found += 1,
                                Err(err) => tracing::warn!(%err, "no se pudo mover el repo"),
                            }
                        }
                    }
                    found
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let message = t_with(
                    "bulk.locate_done",
                    &[("found", &found.to_string()), ("total", &total.to_string())],
                );
                tracing::info!(target: ACTIVITY_TARGET, "{message}");
                crate::view::notify_info(window, message, cx);
                this.reload_repos(cx);
            });
        })
        .detach();
    }

    /// Pide las URLs y la carpeta, y clona los repos uno tras otro dentro
    /// del grupo.
    pub(crate) fn prompt_bulk_clone(
        &mut self,
        group: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_text(
            t_with("bulk.clone_title", &[("group", &group)]),
            t("bulk.clone_placeholder"),
            String::new(),
            Rc::new(move |_, value, window, cx| {
                let urls = parse_urls(&value);
                if urls.is_empty() {
                    return;
                }
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(t("bulk.clone_prompt").into()),
                });
                let group = group.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let Some(paths) = freekraken_ui::picked(paths, cx).await else {
                        return;
                    };
                    let Some(parent) = paths.into_iter().next() else {
                        return;
                    };
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.run_bulk_clone(group, urls, parent, window, cx);
                    });
                })
                .detach();
            }),
            window,
            cx,
        );
    }

    /// Clona `urls` en `parent`, los añade al gestor y al grupo.
    pub fn run_bulk_clone(
        &mut self,
        group: String,
        urls: Vec<String>,
        parent: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bulk.is_some() || urls.is_empty() {
            return;
        }
        let label = action_label(BulkAction::Clone);
        tracing::info!(
            target: ACTIVITY_TARGET,
            "{}",
            freekraken_i18n::t_count("bulk.started", urls.len(), &[("action", &label), ("group", &group)])
        );
        self.bulk = Some(BulkJob {
            group: group.clone(),
            action: BulkAction::Clone,
            done: 0,
            total: urls.len(),
            failures: Vec::new(),
        });
        let base = self.base_git(&parent);
        let db = self.services.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            for input in urls {
                let name =
                    crate::repo_tools::repo_name_from_url(&input).unwrap_or_else(|| input.clone());
                let dest = parent.join(&name);
                let (base, db, group) = (base.clone(), db.clone(), group.clone());
                let pac_origin = crate::repo_tools::clone_url(&input)
                    .ok()
                    .and_then(|url| this.read_with(cx, |this, _| this.pac_origin_for(&url)).ok())
                    .flatten();
                let result = cx
                    .background_spawn(async move {
                        // Las mismas reglas que el diálogo de clonado:
                        // `dueño/repo` y nada que git tome por una opción.
                        let url = crate::repo_tools::clone_url(&input)?;
                        let options = freekraken_git_cli::CloneOptions {
                            url,
                            dest: dest.clone(),
                            ..Default::default()
                        };
                        let cancel = AtomicBool::new(false);
                        // El proxy del PAC para este servidor, como al clonar uno.
                        let (base, _) = crate::git_env::with_pac_proxy(base, pac_origin);
                        freekraken_git_cli::clone(&options, &base, &cancel, &mut |_| {})
                            .map_err(|e| e.to_string())?;
                        let dest = crate::tabs::normalize(&dest);
                        let repo = repositories::touch(&db, &dest).map_err(|e| e.to_string())?;
                        repositories::add_to_group(&db, repo.id, &group).map_err(|e| e.to_string())
                    })
                    .await;
                let alive = this.update(cx, |this, cx| {
                    if let Some(job) = &mut this.bulk {
                        job.done += 1;
                        if let Err(message) = result {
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
                this.finish_bulk(&[], window, cx);
                this.reload_repos(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_bulk(&mut self, touched: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.bulk.take() else { return };
        // Las pestañas abiertas de esos repos ven las ramas nuevas.
        let touched: Vec<_> = touched.iter().map(|p| crate::tabs::normalize(p)).collect();
        for tab in &self.tabs {
            let path = crate::tabs::normalize(tab.repo.read(cx).path());
            if touched.contains(&path) {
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
        BulkAction::Clone => t("bulk.clone"),
    }
}

/// Busca el repo `name` en `root` o en una de sus subcarpetas directas.
pub(crate) fn locate_in(root: &Path, name: &std::ffi::OsStr) -> Option<PathBuf> {
    let direct = root.join(name);
    if crate::home::looks_like_repo(&direct) {
        return Some(direct);
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path().join(name))
        .filter(|p| crate::home::looks_like_repo(p))
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

/// URLs de una lista escrita a mano (separadas por espacios, comas o
/// saltos de línea), sin repetir.
pub(crate) fn parse_urls(text: &str) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for url in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let url = url.trim();
        if !url.is_empty() && !urls.iter().any(|u| u == url) {
            urls.push(url.to_owned());
        }
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn moved_repos_are_found_by_folder_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/.git")).unwrap();
        std::fs::create_dir_all(dir.path().join("grupo/b/.git")).unwrap();
        std::fs::create_dir_all(dir.path().join("c")).unwrap();
        let find = |name: &str| locate_in(dir.path(), std::ffi::OsStr::new(name));
        assert_eq!(find("a"), Some(dir.path().join("a")));
        assert_eq!(find("b"), Some(dir.path().join("grupo/b")));
        assert_eq!(find("c"), None);
        assert_eq!(find("d"), None);
    }

    #[test]
    fn url_lists_are_split_and_deduplicated() {
        assert_eq!(
            parse_urls("https://x/a.git, git@x:b.git\nhttps://x/a.git  ;"),
            ["https://x/a.git", "git@x:b.git"]
        );
    }
}
